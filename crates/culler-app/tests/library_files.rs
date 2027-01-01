//! File work and ratings in one history. Nothing here may use the Trash, which
//! is that of the user: that is in `src/library/files/tests.rs`, with a stand-in.

#[path = "support/drive.rs"]
#[allow(dead_code)]
mod drive;
mod support;

use culler_app::files::{How, Order, Outcome, Prepared};
use culler_app::library::UndoHint;
use culler_core::Correction;
use culler_core::files::OnClash;
#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
use drive::Drive;
use support::*;

const BUSY: &str = "Files are still being moved.";

impl Fixture {
    fn journal(&self) -> PathBuf {
        self.config.path().join("file-work.jsonl")
    }

    fn working(&self) -> LibraryConfig {
        LibraryConfig {
            journal: Some(self.journal()),
            ..self.config()
        }
    }

    /// The names of the photos and sidecars.
    fn names(&self) -> Vec<String> {
        names(self.folder.path())
    }
}

fn names(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap();
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.path().is_file())
        .map(|entry| entry.file_name().into_string().unwrap())
        // What macOS itself puts on a drive.
        .filter(|name| !name.starts_with("._"))
        .collect();
    names.sort();
    names
}

fn moving(to: &Path) -> Order {
    Order::Transfer {
        to: to.to_owned(),
        how: How::Move,
    }
}

fn renaming(ids: &[PhotoId], names: &[&str]) -> Order {
    let names = names.iter().map(|name| (*name).to_owned());
    Order::Rename(ids.iter().copied().zip(names).collect())
}

#[track_caller]
fn prepare(app: &mut App, ids: &[PhotoId], order: Order) -> Prepared {
    app.library
        .prepare_files(ids, order, OnClash::Skip)
        .unwrap();
    app.until("the plan", Library::take_prepared)
}

#[track_caller]
fn start(app: &mut App, ids: &[PhotoId], order: Order) {
    let prepared = prepare(app, ids, order);
    assert_eq!(prepared.problem, None);
    app.library.run_files(prepared.plan);
    assert!(app.library.file_progress().is_some());
}

#[track_caller]
fn run(app: &mut App, ids: &[PhotoId], order: Order) -> Outcome {
    start(app, ids, order);
    let outcome = app.until("the end", Library::take_outcome);
    assert_eq!(app.library.file_progress(), None);
    outcome
}

#[track_caller]
fn undo(app: &mut App) {
    app.library.undo();
    finish(app);
}

#[track_caller]
fn redo(app: &mut App) {
    app.library.redo();
    finish(app);
}

#[track_caller]
fn finish(app: &mut App) {
    app.until("the end", |library| {
        library.file_progress().is_none().then_some(())
    });
}

fn listed(app: &App) -> Vec<String> {
    let photos = app.library.photos().iter();
    photos
        .map(|photo| name(&photo.primary).to_owned())
        .collect()
}

fn name(path: &Path) -> &str {
    path.file_name().unwrap().to_str().unwrap()
}

#[track_caller]
fn saved(app: &mut App) {
    app.until("the saves", |library| {
        (library.pending_saves() == 0).then_some(())
    });
}

#[test]
fn ratings_and_a_move_are_undone_in_reverse_order() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let other = Fixture::new();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.loaded(2);
    app.library.mark(&ids[..1], rate(2));
    app.library.mark(&ids[..1], rate(3));
    let outcome = run(&mut app, &ids[..1], moving(other.folder.path()));
    assert_eq!(outcome.failed, []);
    assert_eq!(listed(&app), ["b.jpg"]);
    // The last rating went along.
    assert_eq!(other.names(), ["a.jpg", "a.xmp"]);
    assert_eq!(rating_in(&other.path("a.xmp")), Some(Rating::Stars(3)));
    app.library.mark(&ids[1..], rate(5));

    assert_eq!(app.library.next_undo(), Some(UndoHint::Marks));
    assert_eq!(app.library.undo(), ids[1..]);
    app.until_rating(ids[1], Some(0));
    let Some(UndoHint::Files { text, is_elsewhere }) = app.library.next_undo() else {
        panic!("{:?}", app.library.next_undo());
    };
    assert!(text.starts_with("Moving 1 photo from “"), "{text}");
    assert!(!is_elsewhere);
    undo(&mut app);
    // With the id that it had.
    assert_eq!(app.listed(2), ids);
    assert_eq!(other.names(), Vec::<String>::new());
    assert!(
        app.library
            .notice()
            .unwrap()
            .starts_with("Undone: moving 1 photo")
    );
    app.until_rating(ids[0], Some(3));
    assert_eq!(app.library.undo(), ids[..1]);
    app.until_on_disk(&fixture.path("a.xmp"), 2);
    app.library.undo();
    assert_eq!(app.library.next_undo(), None);

    // And all of it again.
    app.library.redo();
    app.library.redo();
    redo(&mut app);
    assert_eq!(listed(&app), ["b.jpg"]);
    assert_eq!(rating_in(&other.path("a.xmp")), Some(Rating::Stars(3)));
    assert_eq!(app.library.redo(), ids[1..]);
    assert_eq!(app.library.next_redo(), None);
}

#[test]
fn ratings_are_forgotten_with_the_folder_and_moves_are_not() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let (other, third) = (Fixture::new(), Fixture::with(&["c.jpg"]));
    let mut app = fixture.open_with(fixture.working());
    let ids = app.loaded(2);
    app.library.mark(&ids, rate(1));
    run(&mut app, &ids[..1], moving(other.folder.path()));
    app.library.mark(&ids[1..], rate(5));
    saved(&mut app);
    app.library.open(third.folder.path().to_owned(), false);
    app.loaded(1);
    let hint = app.library.next_undo();
    assert!(
        matches!(&hint, Some(UndoHint::Files { is_elsewhere: true, text })
            if text.contains(name(other.folder.path()))),
        "{hint:?}"
    );
    undo(&mut app);
    assert_eq!(fixture.names(), ["a.jpg", "a.xmp", "b.jpg", "b.xmp"]);
    assert_eq!(app.library.next_undo(), None);
    assert_eq!(listed(&app), ["c.jpg"]);
}

#[test]
fn a_rating_after_an_undone_move_clears_its_redo() {
    let fixture = Fixture::with(&["a.jpg"]);
    let other = Fixture::new();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.loaded(1);
    run(&mut app, &ids, moving(other.folder.path()));
    undo(&mut app);
    assert!(matches!(
        app.library.next_redo(),
        Some(UndoHint::Files { .. })
    ));
    assert_eq!(app.listed(1), ids);
    app.library.mark(&ids, rate(4));
    assert_eq!(app.library.next_redo(), None);
    app.library.undo();
    assert_eq!(app.library.next_undo(), None);
    assert_eq!(app.library.next_redo(), Some(UndoHint::Marks));
}

#[test]
fn a_rating_given_in_the_target_folder_survives_the_undo() {
    let fixture = Fixture::with(&["a.jpg"]);
    let other = Fixture::new();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.loaded(1);
    run(&mut app, &ids, moving(other.folder.path()));
    app.library.open(other.folder.path().to_owned(), false);
    let there = app.loaded(1);
    app.library.mark(&there, rate(4));
    saved(&mut app);
    app.library.open(fixture.folder.path().to_owned(), false);
    undo(&mut app);
    assert_eq!(fixture.names(), ["a.jpg", "a.xmp"]);
    assert_eq!(other.names(), Vec::<String>::new());
    let back = app.loaded(1);
    app.until_rating(back[0], Some(4));
}

/// The rating is not even saved when the undo begins.
#[test]
fn a_rating_goes_along_with_the_undo_from_the_target_folder() {
    let fixture = Fixture::with(&["a.jpg"]);
    let other = Fixture::new();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.loaded(1);
    run(&mut app, &ids, moving(other.folder.path()));
    app.library.open(other.folder.path().to_owned(), false);
    let there = app.loaded(1);
    app.library.undo();
    app.library.mark(&there, rate(4));
    finish(&mut app);
    saved(&mut app);
    assert_eq!(app.library.photos().len(), 0);
    assert_eq!(other.names(), Vec::<String>::new());
    assert_eq!(fixture.names(), ["a.jpg", "a.xmp"]);
    assert_eq!(rating_in(&fixture.path("a.xmp")), Some(Rating::Stars(4)));
}

#[test]
fn nothing_is_undone_and_nothing_else_starts_while_work_runs() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let other = Fixture::new();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.loaded(2);
    app.library.mark(&ids[1..], rate(3));
    // It waits for the next `poll`.
    start(&mut app, &ids[..1], moving(other.folder.path()));
    assert_eq!(app.library.undo(), []);
    assert_eq!(app.library.notice(), Some(BUSY));
    app.library.dismiss_notice();
    app.library.redo();
    assert_eq!(app.library.notice(), Some(BUSY));
    assert_eq!(app.rating(ids[1]), Some(Rating::Stars(3)));
    let second = app
        .library
        .prepare_files(&ids[1..], renaming(&ids[1..], &["n"]), OnClash::Skip);
    assert_eq!(second, Err(BUSY.to_owned()));
    app.until("the end", Library::take_outcome);
    undo(&mut app);
    assert_eq!(app.listed(2), ids);
}

#[test]
fn what_changed_stays_when_a_move_is_undone_and_only_the_rest_is_redone() {
    let all: Vec<String> = (0..10).map(|n| format!("p{n}.jpg")).collect();
    let all: Vec<&str> = all.iter().map(String::as_str).collect();
    let fixture = Fixture::with(&all);
    let other = Fixture::new();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.loaded(10);
    run(&mut app, &ids, moving(other.folder.path()));
    for changed in ["p3.jpg", "p7.jpg"] {
        other.write(changed, "of another app");
    }
    undo(&mut app);
    assert_eq!(app.listed(8).len(), 8);
    assert_eq!(other.names(), ["p3.jpg", "p7.jpg"]);
    let notice = app.library.notice().unwrap();
    assert!(notice.starts_with("Undone for 8 of 10 photos"), "{notice}");
    let [error] = app.library.errors() else {
        panic!("{:?}", app.library.errors());
    };
    assert!(error.contains("p3.jpg, p7.jpg"), "{error}");
    assert!(error.starts_with("2 photos were not put back"), "{error}");
    // The two are not in the way of what was done before.
    assert_eq!(app.library.next_undo(), None);
    let hint = app.library.next_redo();
    assert!(
        matches!(&hint, Some(UndoHint::Files { text, .. }) if text.contains("8 photos")),
        "{hint:?}"
    );
    redo(&mut app);
    assert_eq!(other.names().len(), 10);
    assert_eq!(app.library.photos().len(), 0);
}

#[test]
fn a_rename_is_undone_and_redone_with_the_same_names() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg", "c.jpg"]);
    let mut app = fixture.open_with(fixture.working());
    let ids = app.loaded(3);
    app.library.mark(&ids[..1], rate(1));
    app.library.mark(&ids[1..2], rate(2));
    // The first two swap their names.
    let outcome = run(&mut app, &ids, renaming(&ids, &["b", "a", "new"]));
    assert_eq!(outcome.failed, []);
    let is_renamed = |app: &App, fixture: &Fixture| {
        assert_eq!(
            fixture.names(),
            ["a.jpg", "a.xmp", "b.jpg", "b.xmp", "new.jpg"]
        );
        assert_eq!(rating_in(&fixture.path("b.xmp")), Some(Rating::Stars(1)));
        assert_eq!(rating_in(&fixture.path("a.xmp")), Some(Rating::Stars(2)));
        let now: Vec<_> = app.library.photos().iter().map(|photo| photo.id).collect();
        assert_eq!(now, [ids[1], ids[0], ids[2]]);
    };
    is_renamed(&app, &fixture);
    undo(&mut app);
    assert_eq!(
        fixture.names(),
        ["a.jpg", "a.xmp", "b.jpg", "b.xmp", "c.jpg"]
    );
    assert_eq!(rating_in(&fixture.path("a.xmp")), Some(Rating::Stars(1)));
    assert_eq!(app.listed(3), ids);
    redo(&mut app);
    is_renamed(&app, &fixture);
    undo(&mut app);
    assert_eq!(app.listed(3), ids);
    app.library.undo();
    app.library.undo();
    saved(&mut app);
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(0)));
}

/// The ratings are given before the folder is read again.
#[test]
fn a_damaged_shared_sidecar_refuses_ratings_after_a_rename_too() {
    let fixture = Fixture::with(&["a.gif", "a.png"]);
    fixture.write("a.xmp", "<x:xmpmeta");
    let mut app = fixture.open_with(fixture.working());
    let ids = app.loaded(2);
    let outcome = run(&mut app, &ids, renaming(&ids, &["b", "b"]));
    assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
    app.library.mark(&ids, rate(4));
    app.until("the refusals", |library| {
        (library.errors().len() == 2).then_some(())
    });
    for error in app.library.errors() {
        let said = "The change to “b.xmp” was not saved: the file is damaged.";
        assert!(error.contains(said), "{error}");
    }
    assert!(fixture.path("b.xmp").exists());
    assert!(!fixture.path("b.gif.xmp").exists() && !fixture.path("b.png.xmp").exists());
}

#[test]
fn a_plan_shows_clashes_and_the_last_question_counts() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let other = Fixture::with(&["a.jpg"]);
    let mut app = fixture.open_with(fixture.working());
    let ids = app.loaded(2);
    let order = moving(other.folder.path());
    let library = &mut app.library;
    library
        .prepare_files(&ids, order.clone(), OnClash::Skip)
        .unwrap();
    library.prepare_files(&ids, order, OnClash::Suffix).unwrap();
    let prepared = app.until("the plan", Library::take_prepared);
    assert_eq!(prepared.clashes, 1);
    assert_eq!(prepared.plan.units.len(), 2);
    app.library.run_files(prepared.plan);
    let progress = app.library.file_progress().unwrap();
    assert_eq!(progress.photos, (0, 2));
    assert_eq!(progress.to.as_deref(), Some(other.folder.path()));
    assert!(progress.can_stop && !progress.is_stopping);
    let outcome = app.until("the end", Library::take_outcome);
    assert_eq!(outcome.done.len(), 2);
    assert_eq!(other.names().len(), 3);
    assert!(app.library.errors().is_empty());
}

#[test]
fn a_photo_that_cannot_be_moved_is_named() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let other = Fixture::new();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.loaded(2);
    let prepared = prepare(&mut app, &ids, moving(other.folder.path()));
    other.write("a.jpg", "came just now");
    app.library.run_files(prepared.plan);
    let outcome = app.until("the end", Library::take_outcome);
    assert_eq!(outcome.done.len(), 1);
    let [error] = app.library.errors() else {
        panic!("{:?}", app.library.errors());
    };
    assert!(error.starts_with("“a.jpg” was not moved: "), "{error}");
    assert_eq!(listed(&app), ["a.jpg"]);
    // Its rating is saved again.
    app.library.mark(&ids[..1], rate(2));
    app.until_on_disk(&fixture.path("a.xmp"), 2);
}

/// Small enough for hundreds of them.
fn many(fixture: &Fixture, count: usize) {
    let image = jpeg(&RgbImage::from_pixel(8, 8, Rgb(RED)), None);
    for n in 0..count {
        fixture.write(&format!("p{n:03}.jpg"), &image);
    }
}

/// Polls until so many photos have been moved, and not once more.
#[track_caller]
fn until_done(app: &mut App, count: usize) {
    app.until("the first photos", |library| {
        let progress = library.file_progress()?;
        assert!(progress.photos.0 <= count, "{progress:?}");
        (progress.photos.0 == count).then_some(())
    });
}

#[test]
fn ratings_are_safe_when_other_folders_are_opened_during_the_work() {
    const COUNT: usize = 520;
    let fixture = Fixture::new();
    many(&fixture, COUNT);
    let other = Fixture::with(&["x.jpg", "y.jpg"]);
    let target = Fixture::new();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.listed(COUNT);
    start(&mut app, &ids, moving(target.folder.path()));
    // The first of three lots.
    until_done(&mut app, 256);
    app.library.open(other.folder.path().to_owned(), false);
    let others = app.listed(2);
    app.library.mark(&others[..1], rate(5));
    // Back again, where the last lots are still to go or have just gone.
    app.library.open(fixture.folder.path().to_owned(), false);
    let last = app.until("the photos", |library| {
        let is_over = library.file_progress().is_none();
        let last = library.photos().last().map(|photo| photo.id);
        (is_over || last.is_some()).then_some(last)
    });
    if let Some(last) = last {
        app.library.mark(&[last], rate(4));
    }
    let outcome = app.until("the end", Library::take_outcome);
    assert_eq!(outcome.failed, []);
    assert_eq!(outcome.done.len(), COUNT);
    saved(&mut app);
    app.until("the empty folder", |library| {
        (library.is_listed() && library.photos().is_empty()).then_some(())
    });
    assert_eq!(rating_in(&other.path("x.xmp")), Some(Rating::Stars(5)));
    assert_eq!(fixture.names(), Vec::<String>::new());
    let sidecars = target.names().into_iter().filter(|n| n.ends_with(".xmp"));
    let sidecars: Vec<_> = sidecars.collect();
    assert_eq!(sidecars.len(), usize::from(last.is_some()), "{sidecars:?}");
    assert!(
        app.library.errors().is_empty(),
        "{:?}",
        app.library.errors()
    );
}

#[test]
fn a_rating_in_the_folder_left_and_opened_again_goes_with_its_photo() {
    const COUNT: usize = 520;
    let fixture = Fixture::new();
    many(&fixture, COUNT);
    let target = Fixture::new();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.listed(COUNT);
    start(&mut app, &ids, moving(target.folder.path()));
    until_done(&mut app, 256);
    // Before the next poll, so the thread has not been told to go on.
    app.library.open(fixture.folder.path().to_owned(), false);
    let mut is_rated = false;
    let outcome = app.until("the end", |library| {
        if !is_rated && let Some(photo) = library.photos().last() {
            let id = photo.id;
            library.mark(&[id], rate(4));
            is_rated = true;
        }
        library.take_outcome()
    });
    assert!(outcome.failed.is_empty() && is_rated, "{outcome:?}");
    saved(&mut app);
    assert_eq!(fixture.names(), Vec::<String>::new());
    assert_eq!(
        rating_in(&target.path("p519.xmp")),
        Some(Rating::Stars(4)),
        "{:?}",
        app.library.errors()
    );
}

#[test]
fn stopping_leaves_whole_photos_and_the_rest_can_be_undone() {
    const COUNT: usize = 520;
    let fixture = Fixture::new();
    many(&fixture, COUNT);
    let target = Fixture::new();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.listed(COUNT);
    app.library.mark(&ids[..1], rate(1));
    start(&mut app, &ids, moving(target.folder.path()));
    until_done(&mut app, 256);
    app.library.stop_files();
    assert!(app.library.file_progress().unwrap().is_stopping);
    let outcome = app.until("the end", Library::take_outcome);
    assert!(outcome.is_stopped);
    let count = outcome.done.len();
    assert!(count < COUNT);
    assert_eq!(app.library.photos().len(), COUNT - count);
    assert!(app.library.errors().is_empty());
    let notice = app.library.notice().unwrap().to_owned();
    assert_eq!(notice, format!("Stopped. {count} of 520 photos moved."));

    // Undo is stopped as well, and goes on where it was.
    app.library.undo();
    app.until("the start", |library| {
        (library.file_progress()?.photos.0 == 0).then_some(())
    });
    app.library.stop_files();
    finish(&mut app);
    let left = COUNT - app.library.photos().len();
    assert!(left > 0);
    let hint = app.library.next_undo();
    assert!(
        matches!(&hint, Some(UndoHint::Files { text, .. }) if text.contains(&format!("{left} photo"))),
        "{hint:?}, {left}"
    );
    undo(&mut app);
    assert_eq!(app.listed(COUNT), ids);
    app.library.undo();
    assert_eq!(app.library.next_undo(), None);
}

#[test]
fn with_subfolders_a_photo_moved_between_two_stays_listed() {
    let fixture = Fixture::new();
    for folder in ["one", "two"] {
        fs::create_dir(fixture.path(folder)).unwrap();
    }
    fixture.photo("one/a.jpg", RED);
    fixture.photo("two/b.jpg", RED);
    let mut app = App::new(fixture.working());
    app.library.open(fixture.folder.path().to_owned(), true);
    let ids = app.loaded(2);
    let outcome = run(&mut app, &ids[..1], moving(&fixture.path("two")));
    assert_eq!(outcome.failed, []);
    assert_eq!(app.listed(2), ids);
    assert_eq!(app.photo(ids[0]).primary, fixture.path("two/a.jpg"));
    assert_eq!(app.library.progress(), (2, 2));
    let hint = app.library.next_undo();
    assert!(
        matches!(
            hint,
            Some(UndoHint::Files {
                is_elsewhere: false,
                ..
            })
        ),
        "{hint:?}"
    );
}

#[test]
fn a_rating_that_cannot_be_saved_keeps_its_message_and_the_photo_goes() {
    let fixture = Fixture::with(&["a.jpg"]);
    let other = Fixture::new();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.loaded(1);
    // Refused, after some seconds in which another app may still be writing it.
    fixture.write("a.xmp", "");
    app.library.mark(&ids, rate(3));
    let prepared = prepare(&mut app, &ids, moving(other.folder.path()));
    app.library.run_files(prepared.plan);
    let outcome = app.until("the end", Library::take_outcome);
    assert_eq!(outcome.failed, []);
    assert!(other.path("a.jpg").exists());
    let errors = app.library.errors();
    assert!(
        errors.iter().any(|error| error.contains("a.xmp")),
        "{errors:?}"
    );
}

#[test]
fn a_new_folder_is_one_step_with_its_name() {
    let fixture = Fixture::with(&["a.jpg"]);
    let mut app = fixture.open_with(fixture.working());
    app.loaded(1);
    let parent = fixture.folder.path().to_owned();
    let made = run(&mut app, &[], Order::NewFolder { parent });
    let folder = made.done[0].unit.steps[0].from.clone();
    assert!(folder.is_dir());
    let order = Order::NameFolder {
        folder,
        name: "Best".to_owned(),
    };
    run(&mut app, &[], order);
    assert!(fixture.path("Best").is_dir());
    let hint = app.library.next_undo();
    assert!(
        matches!(&hint, Some(UndoHint::Files { text, .. }) if text.contains("“Best”")),
        "{hint:?}"
    );
    undo(&mut app);
    assert!(!fixture.path("Best").exists());
    assert_eq!(app.library.next_undo(), None);
    redo(&mut app);
    assert!(fixture.path("Best").is_dir());
    // It is not removed with something in it, and is not in the way then.
    fs::write(fixture.path("Best/x"), "").unwrap();
    undo(&mut app);
    assert!(fixture.path("Best/x").exists());
    assert_eq!(app.library.errors().len(), 1);
    assert_eq!(app.library.next_undo(), None);
}

#[test]
fn a_folder_opened_while_photos_arrive_is_not_shown_as_empty() {
    let fixture = Fixture::with(&["a.jpg"]);
    let other = Fixture::new();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.loaded(1);
    assert!(!app.library.waits_for_files());
    run(&mut app, &ids, moving(other.folder.path()));
    app.library.open(other.folder.path().to_owned(), false);
    app.loaded(1);
    assert!(!app.library.waits_for_files());
}

#[test]
fn closing_the_app_stops_the_work_and_saves_what_is_held() {
    const COUNT: usize = 520;
    let fixture = Fixture::new();
    many(&fixture, COUNT);
    let target = Fixture::new();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.listed(COUNT);
    app.until("the last photo", |library| {
        library.metadata(ids[COUNT - 1]).map(|_| ())
    });
    start(&mut app, &ids, moving(target.folder.path()));
    until_done(&mut app, 256);
    app.library.mark(&ids[COUNT - 1..], rate(3));
    assert_eq!(app.library.pending_saves(), 1);
    assert!(app.library.shutdown());
    drop(app);
    assert_eq!(fixture.names().len() + target.names().len(), COUNT + 1);
    let at = [&fixture, &target].map(|it| it.path("p519.xmp"));
    let at: Vec<_> = at.iter().filter(|path| path.exists()).collect();
    assert_eq!(at.len(), 1);
    assert!(at[0].with_extension("jpg").exists());
    assert_eq!(rating_in(at[0]), Some(Rating::Stars(3)));
    assert!(!fixture.journal().exists());
}

#[test]
fn without_a_journal_nothing_is_moved() {
    let fixture = Fixture::with(&["a.jpg"]);
    let other = Fixture::new();
    let mut app = fixture.open();
    let ids = app.loaded(1);
    let order = moving(other.folder.path());
    let refused = app.library.prepare_files(&ids, order, OnClash::Skip);
    assert!(refused.is_err());
}

/// What a crash leaves in the middle of a rename: the sidecar has its new name,
/// the photo does not.
fn cut_off(fixture: &Fixture, to: &Path) {
    let file = |name: &str| fixture.path(name).display().to_string();
    let target = |name: &str| to.join(name).display().to_string();
    let size = |name: &str| fs::metadata(fixture.path(name)).unwrap().len();
    let step = |from: &str, new: &str, role: &str| {
        format!(
            r#"{{"from":{},"to":{},"role":"{role}","size":{}}}"#,
            in_json(Path::new(&file(from))),
            in_json(Path::new(&target(new))),
            size(from)
        )
    };
    let text = format!(
        "{{\"work\":{{\"version\":1,\"work\":\"move\",\"photos\":1}}}}\n\
         {{\"lot\":[{{\"index\":0,\"photos\":[0],\"steps\":[{},{}]}}]}}\n",
        step("a.xmp", "n.xmp", "sidecar"),
        step("a.jpg", "n.jpg", "photo"),
    );
    fs::write(fixture.journal(), text).unwrap();
    fs::rename(fixture.path("a.xmp"), to.join("n.xmp")).unwrap();
}

#[test]
fn work_that_was_cut_off_is_put_right_before_the_folder_is_shown() {
    let fixture = Fixture::with(&["a.jpg"]);
    fixture.write("a.xmp", sidecar(r#"xmp:Rating="4""#));
    cut_off(&fixture, fixture.folder.path());
    let mut app = fixture.open_with(fixture.working());
    assert!(app.library.waits_for_files());
    let ids = app.listed(1);
    assert_eq!(fixture.names(), ["a.jpg", "a.xmp"]);
    app.until_rating(ids[0], Some(4));
    let notice = app.library.notice().unwrap();
    assert!(notice.contains("was cut off"), "{notice}");
    assert!(app.library.errors().is_empty());
    assert_eq!(app.library.leftover(), None);
    assert!(!fixture.journal().exists());
    run(&mut app, &ids, renaming(&ids, &["m"]));
    assert_eq!(fixture.names(), ["m.jpg", "m.xmp"]);
}

#[test]
fn work_cut_off_on_a_drive_waits_until_that_is_back() {
    let fixture = Fixture::with(&["a.jpg"]);
    fixture.write("a.xmp", sidecar(r#"xmp:Rating="4""#));
    let elsewhere = Fixture::with(&["b.jpg"]);
    let drive = Fixture::new();
    let to = drive.path("drive");
    fs::create_dir(&to).unwrap();
    cut_off(&fixture, &to);
    fs::rename(&to, drive.path("away")).unwrap();
    let mut app = App::new(fixture.working());
    // Another folder is not held up.
    app.library.open(elsewhere.folder.path().to_owned(), false);
    let ids = app.loaded(1);
    let lines = app.until("the message", |library| {
        library.leftover().map(<[String]>::to_vec)
    });
    let text = lines.join(" ");
    for part in ["Moving of 1 photo was cut off", "drive", "a.jpg"] {
        assert!(text.contains(part), "{text}");
    }
    assert_eq!(app.library.errors(), lines);
    let order = renaming(&ids, &["m"]);
    let refused = app.library.prepare_files(&ids, order, OnClash::Skip);
    assert!(refused.unwrap_err().contains("put right first"));
    // The user reads the message and closes it. The note stays.
    app.library.dismiss_errors();
    assert!(app.library.leftover().is_some());
    assert!(fixture.journal().exists());

    fs::rename(drive.path("away"), &to).unwrap();
    // It is noticed without a restart and without a click.
    app.until("the repair", |library| {
        library.leftover().is_none().then_some(())
    });
    assert_eq!(fixture.names(), ["a.jpg", "a.xmp"]);
    assert!(!fixture.journal().exists());
    let notice = app.library.notice().unwrap();
    assert!(notice.contains("put right"), "{notice}");
    run(&mut app, &ids, renaming(&ids, &["m"]));
}

#[test]
fn a_note_that_cannot_be_read_goes_only_when_the_user_says_so() {
    let fixture = Fixture::with(&["a.jpg"]);
    fs::write(fixture.journal(), "nonsense\n").unwrap();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.loaded(1);
    app.until("the message", |library| {
        library.leftover().is_some().then_some(())
    });
    assert_eq!(app.library.errors().len(), 1);
    app.library.refocused();
    app.until("the photo", |library| {
        (library.photos().len() == 1).then_some(())
    });
    assert_eq!(app.library.errors().len(), 1);
    assert!(fixture.journal().exists());
    app.library.forget_leftover();
    app.until("the end", |library| {
        library.leftover().is_none().then_some(())
    });
    assert!(app.library.errors().is_empty());
    // It is still in the folder, under another name.
    assert!(!fixture.journal().exists());
    let kept = names(fixture.config.path());
    assert!(kept.iter().any(|n| n.contains("unreadable")), "{kept:?}");
    run(&mut app, &ids, renaming(&ids, &["m"]));
}

#[test]
fn an_undo_stopped_in_the_middle_can_go_on_and_be_redone() {
    const COUNT: usize = 520;
    let fixture = Fixture::new();
    many(&fixture, COUNT);
    let target = Fixture::new();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.listed(COUNT);
    run(&mut app, &ids, moving(target.folder.path()));
    app.library.undo();
    until_done(&mut app, 256);
    app.library.stop_files();
    finish(&mut app);
    let left = target.names().len();
    assert!((1..=COUNT - 256).contains(&left), "{left}");
    let counts = |hint: Option<UndoHint>, count: usize| {
        let Some(UndoHint::Files { text, .. }) = hint else {
            panic!("{hint:?}");
        };
        assert!(text.contains(&format!(" {count} photo")), "{text}");
    };
    counts(app.library.next_undo(), left);
    counts(app.library.next_redo(), COUNT - left);
    undo(&mut app);
    assert_eq!(app.listed(COUNT), ids);
    redo(&mut app);
    redo(&mut app);
    assert_eq!(target.names().len(), COUNT);
}

#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
/// exFAT lists accented names in another form than they were given, and paths
/// that differ in case only are the same there.
#[test]
#[ignore = "attaches disk images"]
fn photos_with_accents_are_followed_on_exfat() {
    let drive = Drive::new("ExFAT", 64);
    let fixture = Fixture::with(&["\u{e9}t\u{e9}.jpg", "b.jpg"]);
    let folder = drive.path().join("Caf\u{e9}");
    fs::create_dir(&folder).unwrap();
    let mut app = fixture.open_with(fixture.working());
    let ids = app.loaded(2);
    let accented = app.library.photos().iter();
    let accented = accented.map(|photo| photo.id).find(|id| {
        let path = &app.photo(*id).primary;
        !name(path).is_ascii()
    });
    let id = accented.unwrap();
    app.library.mark(&[id], rate(2));
    app.library.mark(&[id], rate(3));
    // To another drive: copied, compared, and then removed here.
    assert_eq!(run(&mut app, &ids, moving(&folder)).failed, []);
    assert_eq!(fixture.names(), Vec::<String>::new());

    // As the user may have spelled it.
    let spelled = drive.path().join("CAFE\u{301}");
    app.library.open(spelled, false);
    let there = app.loaded(2);
    let of = |app: &App, is_accented: bool| {
        let mut photos = app.library.photos().iter();
        let photo = photos.find(|photo| name(&photo.primary).is_ascii() != is_accented);
        photo.map(|photo| photo.id).unwrap()
    };
    let (it, b) = (of(&app, true), of(&app, false));
    app.until_rating(it, Some(3));
    app.library.mark(&[it], rate(4));
    app.library.mark(&[it], rate(5));
    // Within the drive.
    let order = renaming(&[it, b], &["\u{fc}ber", "\u{c5}"]);
    assert_eq!(run(&mut app, &there, order).failed, []);
    app.library.refocused();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(app.listed(2).len(), 2);
    assert_eq!(app.rating(it), Some(Rating::Stars(5)));
    let present = |app: &App, id| app.photo(id).primary.clone();
    assert!(present(&app, it).exists() && present(&app, b).exists());
    assert_eq!(names(&folder).len(), 3);
    undo(&mut app);
    app.library.refocused();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(app.listed(2).len(), 2);
    // The history of its rating has survived, so its id has, too.
    assert_eq!(app.library.undo(), [it]);
    app.until_rating(it, Some(4));
    saved(&mut app);

    // And back to the Mac, with the last rating.
    app.library.undo();
    saved(&mut app);
    app.library.open(fixture.folder.path().to_owned(), false);
    undo(&mut app);
    assert!(
        app.library.errors().is_empty(),
        "{:?}",
        app.library.errors()
    );
    assert_eq!(names(&folder), Vec::<String>::new());
    app.loaded(2);
    let it = of(&app, true);
    app.until_rating(it, Some(3));
}

/// What the photo of this name says about its time: the camera's own one, the
/// correction, and the result.
fn time_of(library: &Library, file: &str) -> Option<(i64, i64, i64)> {
    let mut photos = library.photos().iter();
    let photo = photos.find(|photo| name(&photo.primary) == file)?;
    let reading = library.reading(photo.id)?;
    let correction = reading.correction.seconds();
    Some((reading.own?, correction, photo.captured?))
}

#[test]
fn photos_that_move_get_the_clock_correction_of_their_folder() {
    let fixture = Fixture::new();
    let exif = support::exif::Exif::at(0).model("X-T5").serial("4711");
    let image = RgbImage::from_pixel(60, 40, Rgb(RED));
    let bytes = jpeg(&image, Some(exif.bytes()));
    fs::create_dir(fixture.path("inside")).unwrap();
    for file in ["a.jpg", "b.jpg", "inside/c.jpg"] {
        fixture.write(file, &bytes);
    }
    let mut app = fixture.open_with(fixture.working());
    app.library.open(fixture.folder.path().to_owned(), true);
    let ids = app.loaded(3);
    app.until("the times", |library| time_of(library, "c.jpg"));
    app.until("the times", |library| time_of(library, "a.jpg"));
    app.until("the times", |library| time_of(library, "b.jpg"));
    let (own, ..) = time_of(&app.library, "a.jpg").unwrap();
    let camera = app.library.reading(ids[0]).unwrap().camera.clone();
    let seconds = |seconds| Correction::from_seconds(seconds).unwrap();
    let change = |seconds: Correction| [(camera.clone(), seconds)];
    let root = fixture.folder.path();
    app.library.correct_clocks(root, &change(seconds(80)));
    let inside = fixture.path("inside");
    app.library.correct_clocks(&inside, &change(seconds(-5)));
    let time = |app: &App, file| time_of(&app.library, file).unwrap();
    assert_eq!(time(&app, "a.jpg"), (own, 80, own + 80));

    run(&mut app, &ids[..1], moving(&inside));
    assert_eq!(time(&app, "a.jpg"), (own, -5, own - 5));
    run(&mut app, &ids[..2], renaming(&ids[..2], &["x", "y"]));
    assert_eq!(time(&app, "x.jpg"), (own, -5, own - 5));
    assert_eq!(time(&app, "y.jpg"), (own, 80, own + 80));

    // The history has the corrections and the work in one order.
    app.library.correct_clocks(root, &change(seconds(90)));
    assert_eq!(time(&app, "y.jpg"), (own, 90, own + 90));
    assert_eq!(app.library.next_undo(), Some(UndoHint::Marks));
    app.library.undo();
    assert_eq!(time(&app, "y.jpg"), (own, 80, own + 80));
    undo(&mut app);
    undo(&mut app);
    assert_eq!(time(&app, "a.jpg"), (own, 80, own + 80));
    assert_eq!(time(&app, "b.jpg"), (own, 80, own + 80));
    app.library.undo();
    app.library.undo();
    assert_eq!(time(&app, "a.jpg"), (own, 0, own));
    assert_eq!(app.library.next_undo(), None);
}

#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
/// exFAT keeps only hundredths of a second, and lists the name in another form.
/// The photo must be found in the list all the same.
#[test]
#[ignore = "attaches disk images"]
fn a_photo_whose_time_the_drive_has_rounded_keeps_its_id() {
    let drive = Drive::new("ExFAT", 64);
    // Both the Mac's own drive and the other one are below this folder.
    let root = drive.path().parent().unwrap().to_owned();
    let mac = root.join("mac");
    fs::create_dir(&mac).unwrap();
    let fixture = Fixture::with(&["a.jpg"]);
    let photo = mac.join("caf\u{e9}.jpg");
    fs::copy(fixture.path("a.jpg"), &photo).unwrap();
    let time = std::time::UNIX_EPOCH + Duration::new(1_700_000_001, 123_456_789);
    let file = fs::File::options().write(true).open(&photo).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    let mut app = App::new(fixture.working());
    app.library.open(root, true);
    let ids = app.loaded(1);
    assert_eq!(run(&mut app, &ids, moving(&drive.path())).failed, []);
    app.library.refocused();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(app.listed(1), ids);
    let there = app.photo(ids[0]);
    assert_ne!(there.modified, time, "the drive has not rounded it");
    undo(&mut app);
    app.library.refocused();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(app.listed(1), ids);
    assert_eq!(names(&mac).len(), 1);
}
