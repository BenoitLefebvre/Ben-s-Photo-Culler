//! Photos that the app itself moves keep their place, rating and images.

mod support;

use std::thread;

use crossbeam_channel::Sender;
use culler_app::moved::{Lot, Mover};
use culler_core::scan;
use support::*;

/// Moves the photos `from` to `to`, each with its sidecar, as the app does.
fn move_all(app: &mut App, ids: &[PhotoId], places: Vec<(PathBuf, PathBuf)>) {
    let mover = freeze(app, ids);
    move_with(mover, places);
}

fn move_with(mover: Mover, places: Vec<(PathBuf, PathBuf)>) {
    run(mover, move |lot| {
        for (from, to) in places {
            lot.unit(&[&from], || {
                rename(&from, &to);
                vec![(from.clone(), found(&to))]
            });
        }
    });
}

/// With all files of the photo.
fn rename(from: &Path, to: &Path) {
    for extension in ["xmp", "jpg", "CR3"] {
        let (from, to) = (from.with_extension(extension), to.with_extension(extension));
        if from.exists() {
            fs::rename(from, to).unwrap();
        }
    }
}

/// Two photos swap their names.
fn swap(a: &Path, b: &Path) -> Vec<(PathBuf, Option<Photo>)> {
    let aside = a.with_file_name("aside.jpg");
    rename(a, &aside);
    rename(b, a);
    rename(&aside, b);
    vec![(a.to_owned(), found(b)), (b.to_owned(), found(a))]
}

fn freeze(app: &mut App, ids: &[PhotoId]) -> Mover {
    let paths: Vec<_> = ids
        .iter()
        .map(|id| app.photo(*id).primary.clone())
        .collect();
    let mover = app.library.freeze(&paths);
    app.until("the saves", |library| library.settled(&mover).then_some(()));
    mover
}

/// On another thread, which has ended after this, but the library has not heard
/// of it yet.
fn run(mover: Mover, work: impl FnOnce(&mut Lot) + Send + 'static) {
    let _ = thread::spawn(move || {
        let _ = mover.run(work);
    })
    .join();
}

fn found(path: &Path) -> Option<Photo> {
    let mut photos = scan(path.parent().unwrap(), false).unwrap().into_iter();
    photos.find(|photo| photo.primary == path)
}

/// Waits until a scan after now was applied, by adding a photo as another app
/// would.
fn scanned(app: &mut App, fixture: &Fixture, count: usize) {
    fixture.photo("zzz.jpg", BLUE);
    app.library.refocused();
    app.loaded(count + 1);
}

#[test]
fn renamed_photos_keep_all_but_their_names() {
    const COUNT: usize = 200;
    let names: Vec<_> = (0..COUNT).map(|n| format!("a{n:03}.jpg")).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let fixture = Fixture::with(&names);
    let recorder = Recorder::new();
    let mut config = fixture.config();
    config.decoder = recorder.decoder();
    let mut app = fixture.open_with(config);
    let ids = app.loaded(COUNT);
    app.library.mark(&ids[..1], rate(3));
    let before = recorder.requests("/a");
    assert!(before >= COUNT);
    let metadata: Vec<_> = ids.iter().map(|id| app.library.metadata(*id)).collect();
    // In the opposite order, so that the places in the list change.
    let new = |n: usize| fixture.path(&format!("b{:03}.jpg", COUNT - n));
    let places = names.iter().enumerate();
    let places = places.map(|(n, name)| (fixture.path(name), new(n)));
    move_all(&mut app, &ids, places.collect());
    app.until("the new names", |library| {
        let is_new = |photo: &Photo| {
            photo
                .primary
                .to_string_lossy()
                .replace('\\', "/")
                .contains("/b")
        };
        library.photos().iter().all(is_new).then_some(())
    });
    assert_eq!(app.library.progress(), (COUNT, COUNT));
    scanned(&mut app, &fixture, COUNT);
    let mut listed: Vec<_> = app.library.photos().iter().map(|p| p.id).collect();
    let paths: Vec<_> = app.library.photos().iter().map(|p| &p.primary).collect();
    assert!(paths.is_sorted());
    listed.pop();
    listed.reverse();
    assert_eq!(listed, ids);
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(3)));
    assert_eq!(
        rating_in(&new(0).with_extension("xmp")),
        Some(Rating::Stars(3))
    );
    for (n, id) in ids.iter().enumerate() {
        assert_eq!(app.photo(*id).primary, new(n));
        assert_eq!(app.library.metadata(*id), metadata[n]);
        assert!(app.photo(*id).modified_day > 20_000);
        assert!(is_red(&app.grid(*id)));
    }
    assert_eq!(
        recorder.requests("/a"),
        before,
        "nothing should be read again"
    );
    assert_eq!(recorder.requests("/b"), 0, "nothing should be read again");
}

#[test]
fn undo_reaches_a_photo_that_was_moved_since() {
    let fixture = Fixture::with(&["a.jpg"]);
    let mut app = fixture.open();
    let ids = app.loaded(1);
    app.library.mark(&ids, rate(2));
    app.library.mark(&ids, rate(3));
    move_all(
        &mut app,
        &ids,
        vec![(fixture.path("a.jpg"), fixture.path("b.jpg"))],
    );
    app.library.poll();
    assert_eq!(app.library.undo(), ids);
    app.until_on_disk(&fixture.path("b.xmp"), 2);
    app.until_rating(ids[0], Some(2));
    assert!(!fixture.path("a.xmp").exists());
}

#[test]
fn a_photo_moved_out_is_gone_at_once_and_still_gets_its_rating() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let elsewhere = Fixture::new();
    let mut app = fixture.open();
    let ids = app.loaded(2);
    let mover = freeze(&mut app, &ids[..1]);
    app.library.mark(&ids[..1], rate(4));
    let places = vec![(fixture.path("a.jpg"), elsewhere.path("a.jpg"))];
    move_with(mover, places);
    app.library.poll();
    let listed: Vec<_> = app.library.photos().iter().map(|p| p.id).collect();
    assert_eq!(listed, ids[1..]);
    app.until_on_disk(&elsewhere.path("a.xmp"), 4);
    app.until("the end", |library| {
        (library.pending_saves() == 0).then_some(())
    });
    assert!(!fixture.path("a.xmp").exists());
    // Taken back, it is the same photo again.
    let places = vec![(elsewhere.path("a.jpg"), fixture.path("a.jpg"))];
    move_all(&mut app, &[], places);
    app.library.refocused();
    assert_eq!(app.loaded(2), ids);
    app.until_rating(ids[0], Some(4));
}

#[test]
fn a_photo_moved_into_a_listed_subfolder_stays() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    fs::create_dir(fixture.path("sub")).unwrap();
    let mut app = App::new(fixture.config());
    app.library.open(fixture.folder.path().to_owned(), true);
    let ids = app.loaded(2);
    let places = vec![(fixture.path("a.jpg"), fixture.path("sub/a.jpg"))];
    move_all(&mut app, &ids[..1], places);
    scanned(&mut app, &fixture, 2);
    assert_eq!(app.photo(ids[0]).primary, fixture.path("sub/a.jpg"));
}

#[test]
fn a_name_listed_in_another_form_is_the_same_photo() {
    let (composed, decomposed) = ("\u{e9}.jpg", "e\u{301}.jpg");
    let fixture = Fixture::with(&["a.jpg"]);
    let mut app = fixture.open();
    let ids = app.loaded(1);
    let mover = freeze(&mut app, &ids);
    app.library.mark(&ids, rate(4));
    let [from, to, listed] = ["a.jpg", composed, decomposed].map(|name| fixture.path(name));
    let expected = listed.clone();
    run(mover, move |lot| {
        lot.unit(&[&from], || {
            fs::rename(&from, &listed).unwrap();
            let mut photo = found(&listed).unwrap();
            photo.sidecar.path = to.with_extension("xmp");
            photo.primary = to;
            vec![(from.clone(), Some(photo))]
        });
    });
    scanned(&mut app, &fixture, 1);
    assert_eq!(app.photo(ids[0]).primary, expected);
    app.until_on_disk(&fixture.path(decomposed).with_extension("xmp"), 4);
    app.until_rating(ids[0], Some(4));
}

#[test]
fn a_photo_that_was_being_read_when_it_moved_is_read_again() {
    // Two photos swap their names, so the old ones lead to the wrong photo.
    let fixture = Fixture::new();
    fixture.photo("a.jpg", RED);
    fixture.photo("b.jpg", BLUE);
    fixture.photo("c.jpg", RED);
    let gate = Gate::new();
    let mut config = fixture.config();
    config.decoder = gate.decoder();
    let mut app = fixture.open_with(config);
    let ids = app.listed(3);
    let mover = freeze(&mut app, &ids);
    let [a, b, c, d] = ["a.jpg", "b.jpg", "c.jpg", "d.jpg"].map(|name| fixture.path(name));
    run(mover, move |lot| {
        lot.unit(&[&a, &b], || swap(&a, &b));
        lot.unit(&[&c], || {
            rename(&c, &d);
            vec![(c.clone(), found(&d))]
        });
    });
    app.library.poll();
    gate.open();
    app.loaded(3);
    let reds = ids.iter().map(|id| is_red(&app.grid(*id)));
    assert_eq!(reds.collect::<Vec<_>>(), [true, false, true]);
    for photo in app.library.photos() {
        assert_eq!(photo.problem, None);
    }
}

#[test]
fn a_photo_on_its_way_is_not_shown_as_damaged() {
    let fixture = Fixture::with(&["a.jpg"]);
    let gate = Gate::new();
    let mut config = fixture.config();
    config.decoder = gate.decoder();
    let mut app = fixture.open_with(config);
    let ids = app.listed(1);
    let mover = freeze(&mut app, &ids);
    let [from, to] = ["a.jpg", "b.jpg"].map(|name| fixture.path(name));
    // The gate of the folder is held from here on, as the worker does.
    let (end, ended) = unbounded::<()>();
    let (begin, begun) = unbounded();
    let work = thread::spawn(move || {
        let work = || {
            fs::rename(&from, &to).unwrap();
            begin.send(()).unwrap();
            ended.recv().unwrap();
            vec![(from.clone(), found(&to))]
        };
        mover.run(|lot| lot.unit(&[&from], work)).unwrap();
    });
    begun.recv().unwrap();
    gate.open();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        app.library.poll();
        assert_eq!(app.photo(ids[0]).problem, None);
        let image = app.library.image(ids[0], Size::Grid, Look::Edited);
        assert!(!matches!(image, ImageState::Failed(_)));
        thread::sleep(Duration::from_millis(10));
    }
    end.send(()).unwrap();
    work.join().unwrap();
    app.loaded(1);
    assert!(is_red(&app.grid(ids[0])));
    assert_eq!(app.photo(ids[0]).problem, None);
}

#[test]
fn a_move_goes_on_when_another_folder_is_opened() {
    let fixture = Fixture::with(&["a.jpg"]);
    let elsewhere = Fixture::with(&["b.jpg"]);
    let mut app = fixture.open();
    let ids = app.loaded(1);
    let mover = freeze(&mut app, &ids);
    app.library.mark(&ids, rate(4));
    app.library.open(elsewhere.folder.path().to_owned(), false);
    app.loaded(1);
    assert!(app.library.settled(&mover));
    let places = vec![(fixture.path("a.jpg"), elsewhere.path("a.jpg"))];
    move_with(mover, places);
    let now = app.loaded(2);
    app.until_on_disk(&elsewhere.path("a.xmp"), 4);
    app.until_rating(now[0], Some(4));
    assert!(!fixture.path("a.xmp").exists());
}

#[test]
fn a_photo_that_was_not_moved_is_saved_where_it_is() {
    let fixture = Fixture::with(&["a.jpg"]);
    let mut app = fixture.open();
    let ids = app.loaded(1);
    let mover = freeze(&mut app, &ids);
    app.library.mark(&ids, rate(4));
    drop(mover);
    app.until_on_disk(&fixture.path("a.xmp"), 4);
}

#[test]
fn what_is_read_from_a_wrong_file_during_a_move_is_never_shown() {
    let fixture = Fixture::new();
    fixture.photo("a.jpg", RED);
    fixture.photo("b.jpg", BLUE);
    let gate = Gate::new();
    let mut config = fixture.config();
    config.decoder = gate.decoder();
    let mut app = fixture.open_with(config);
    let ids = app.listed(2);
    let mover = freeze(&mut app, &ids);
    let [a, b] = ["a.jpg", "b.jpg"].map(|name| fixture.path(name));
    let now = swap(&a, &b);
    let colors = |library: &mut Library| {
        let mut color = |id| match library.image(id, Size::Grid, Look::Edited) {
            ImageState::Ready(image) => Some(is_red(&image)),
            _ => None,
        };
        [color(ids[0]), color(ids[1])]
    };
    // The library does not know yet, and reads the wrong files without an error.
    gate.open();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        app.library.poll();
        assert_eq!(colors(&mut app.library), [None, None]);
        thread::sleep(Duration::from_millis(10));
    }
    run(mover, move |lot| lot.unit(&[&a, &b], || now));
    app.until("the right photos", |library| {
        (colors(library) == [Some(true), Some(false)]).then_some(())
    });
}

/// Two photos rated 1 and 2, then with 4 and 5 held for the move.
fn two_rated(fixture: &Fixture) -> (App, Vec<PhotoId>, Mover, [PathBuf; 2]) {
    let mut app = fixture.open();
    let ids = app.loaded(2);
    app.library.mark(&ids[..1], rate(1));
    app.library.mark(&ids[1..], rate(2));
    let mover = freeze(&mut app, &ids);
    app.library.mark(&ids[..1], rate(4));
    app.library.mark(&ids[1..], rate(5));
    let paths = ["a.jpg", "b.jpg"].map(|name| fixture.path(name));
    (app, ids, mover, paths)
}

fn until_saved(app: &mut App) {
    app.until("the end", |library| {
        (library.pending_saves() == 0).then_some(())
    });
}

#[test]
fn a_panic_after_the_first_of_two_moves_loses_no_rating() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let (mut app, ids, mover, [a, b]) = two_rated(&fixture);
    let c = fixture.path("c.jpg");
    run(mover, move |lot| {
        lot.unit(&[&a], || {
            rename(&a, &c);
            vec![(a.clone(), found(&c))]
        });
        panic!("on purpose, before {}", b.display());
    });
    until_saved(&mut app);
    let stars = |name| rating_in(&fixture.path(name));
    assert_eq!(stars("c.xmp"), Some(Rating::Stars(4)));
    assert_eq!(stars("b.xmp"), Some(Rating::Stars(5)));
    assert_eq!(stars("a.xmp"), None);
    assert_eq!(app.photo(ids[0]).primary, fixture.path("c.jpg"));
    assert!(app.library.errors().is_empty());
}

#[test]
fn a_swap_that_panics_after_its_files_moved_writes_no_rating_to_the_other_photo() {
    let fixture = Fixture::new();
    fixture.photo("a.jpg", RED);
    fixture.photo("b.jpg", BLUE);
    let (mut app, _, mover, [a, b]) = two_rated(&fixture);
    run(mover, move |lot| {
        lot.unit(&[&a, &b], || {
            swap(&a, &b);
            panic!("on purpose, with nothing noted");
        });
    });
    until_saved(&mut app);
    // The photo rated 1 is at `b` now, the other one at `a`. Where they are is
    // not known, so the user is told of what was held.
    let stars = |name| rating_in(&fixture.path(name));
    assert_eq!(stars("b.xmp"), Some(Rating::Stars(1)));
    assert_eq!(stars("a.xmp"), Some(Rating::Stars(2)));
    assert_eq!(app.library.unsaved().len(), 2);
    assert_eq!(app.library.errors().len(), 2);
    // They are listed again as what they are.
    let ids = app.loaded(2);
    app.until_rating(ids[0], Some(2));
    app.until_rating(ids[1], Some(1));
    assert!(!is_red(&app.grid(ids[0])) && is_red(&app.grid(ids[1])));
    // Undo knows the photos by what they were, and must not mix them up.
    app.library.undo();
    app.library.undo();
    assert_eq!(app.library.pending_saves(), 0);
}

#[test]
fn a_photo_that_cannot_be_followed_is_reported_and_listed_anew() {
    let fixture = Fixture::with(&["a.jpg"]);
    let mut app = fixture.open();
    let ids = app.loaded(1);
    let mover = freeze(&mut app, &ids);
    app.library.mark(&ids, rate(4));
    let a = fixture.path("a.jpg");
    run(mover, move |lot| {
        lot.unit(&[&a], || vec![(a.clone(), None)]);
    });
    app.library.poll();
    assert!(app.library.photos().is_empty());
    assert_eq!(app.library.errors().len(), 1);
    assert_eq!(app.library.unsaved().len(), 1);
    // The file is still there.
    app.loaded(1);
    assert!(!fixture.path("a.xmp").exists());
}

#[test]
fn a_photo_moves_with_its_pair_and_the_sidecar() {
    let fixture = Fixture::with(&["a.jpg"]);
    fixture.write("a.CR3", "raw");
    let mut app = fixture.open();
    let ids = app.listed(1);
    app.library.mark(&ids, rate(2));
    let mover = freeze(&mut app, &ids);
    app.library.mark(&ids, rate(4));
    let [from, to] = ["a", "b"].map(|name| fixture.path(name).with_extension("CR3"));
    move_with(mover, vec![(from, to.clone())]);
    app.until_on_disk(&fixture.path("b.xmp"), 4);
    fixture.photo("zzz.jpg", BLUE);
    assert_eq!(app.listed(2)[0], ids[0]);
    assert_eq!(app.photo(ids[0]).primary, to);
    assert_eq!(app.photo(ids[0]).paired, [fixture.path("b.jpg")]);
    assert!(!fixture.path("a.xmp").exists());
}

#[test]
fn redo_reaches_a_photo_that_was_moved_since() {
    let fixture = Fixture::with(&["a.jpg"]);
    let mut app = fixture.open();
    let ids = app.loaded(1);
    app.library.mark(&ids, rate(2));
    app.library.mark(&ids, rate(3));
    app.library.undo();
    let places = vec![(fixture.path("a.jpg"), fixture.path("b.jpg"))];
    move_all(&mut app, &ids, places);
    app.library.poll();
    assert_eq!(app.library.redo(), ids);
    app.until_on_disk(&fixture.path("b.xmp"), 3);
    app.until_rating(ids[0], Some(3));
    assert!(!fixture.path("a.xmp").exists());
}

/// `a.CR3` with `a.jpg`.
fn pair() -> Fixture {
    let fixture = Fixture::with(&["a.jpg"]);
    fixture.write("a.CR3", "raw");
    fixture
}

/// A lot that has begun and goes on when told so.
struct Paused {
    end: Sender<()>,
    work: thread::JoinHandle<()>,
}

impl Paused {
    /// `first` is done when this returns. The rest waits for the end.
    fn begin(
        mover: Mover,
        photos: Vec<PathBuf>,
        first: impl FnOnce() + Send + 'static,
        rest: impl FnOnce() -> Vec<(PathBuf, Option<Photo>)> + Send + 'static,
    ) -> Self {
        let (end, ended) = unbounded::<()>();
        let (begin, begun) = unbounded();
        let work = thread::spawn(move || {
            let photos: Vec<_> = photos.iter().map(PathBuf::as_path).collect();
            let work = || {
                first();
                begin.send(()).unwrap();
                ended.recv().unwrap();
                rest()
            };
            mover.run(|lot| lot.unit(&photos, work)).unwrap();
        });
        begun.recv().unwrap();
        Self { end, work }
    }

    /// Of the pair, only one file has its new name.
    fn half_pair(mover: Mover, fixture: &Fixture) -> Self {
        let [from, to] = ["a.CR3", "b.CR3"].map(|name| fixture.path(name));
        let jpegs = [from.with_extension("jpg"), to.with_extension("jpg")];
        let photos = vec![from.clone()];
        let first = move || fs::rename(&jpegs[0], &jpegs[1]).unwrap();
        Self::begin(mover, photos, first, move || {
            fs::rename(&from, &to).unwrap();
            vec![(from.clone(), found(&to))]
        })
    }

    fn end(self) {
        self.end.send(()).unwrap();
        self.work.join().unwrap();
    }
}

#[track_caller]
fn nothing_is_listed(app: &mut App) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1) {
        app.library.poll();
        assert!(app.library.photos().is_empty());
        thread::sleep(Duration::from_millis(10));
    }
}

#[track_caller]
fn only_the_new_pair_is_listed(app: &mut App, fixture: &Fixture) {
    let id = app.listed(1)[0];
    assert_eq!(app.photo(id).primary, fixture.path("b.CR3"));
    assert_eq!(app.photo(id).paired, [fixture.path("b.jpg")]);
}

#[test]
fn a_folder_opened_during_a_lot_is_listed_after_it() {
    let fixture = pair();
    let mut app = fixture.open();
    let ids = app.listed(1);
    let mover = freeze(&mut app, &ids);
    let lot = Paused::half_pair(mover, &fixture);
    app.library.open(fixture.folder.path().to_owned(), true);
    app.library.open(fixture.folder.path().to_owned(), false);
    nothing_is_listed(&mut app);
    lot.end();
    only_the_new_pair_is_listed(&mut app, &fixture);
}

#[test]
fn a_folder_left_and_opened_again_during_a_lot_is_listed_after_it() {
    let fixture = pair();
    let elsewhere = Fixture::with(&["c.jpg"]);
    let mut app = fixture.open();
    let ids = app.listed(1);
    let mover = freeze(&mut app, &ids);
    let lot = Paused::half_pair(mover, &fixture);
    app.library.open(elsewhere.folder.path().to_owned(), false);
    // This one has nothing to do with the lot, and does not wait.
    app.listed(1);
    app.library.open(fixture.folder.path().to_owned(), false);
    nothing_is_listed(&mut app);
    lot.end();
    only_the_new_pair_is_listed(&mut app, &fixture);
}

#[test]
fn a_folder_opened_during_a_lot_begun_in_another_is_listed_after_it() {
    let fixture = pair();
    let elsewhere = Fixture::with(&["c.jpg"]);
    let mut app = fixture.open();
    let ids = app.listed(1);
    let mover = freeze(&mut app, &ids);
    app.library.open(elsewhere.folder.path().to_owned(), false);
    app.listed(1);
    let lot = Paused::half_pair(mover, &fixture);
    app.library.open(fixture.folder.path().to_owned(), false);
    nothing_is_listed(&mut app);
    lot.end();
    only_the_new_pair_is_listed(&mut app, &fixture);
}

#[test]
fn photos_that_swap_names_keep_their_ratings_when_the_folder_is_opened_again() {
    let fixture = Fixture::new();
    fixture.photo("a.jpg", RED);
    fixture.photo("b.jpg", BLUE);
    let elsewhere = Fixture::with(&["c.jpg"]);
    let (mut app, _, mover, [a, b]) = two_rated(&fixture);
    let aside = fixture.path("aside.jpg");
    let photos = vec![a.clone(), b.clone()];
    let first = {
        let (a, b, aside) = (a.clone(), b.clone(), aside.clone());
        move || {
            rename(&a, &aside);
            rename(&b, &a);
        }
    };
    let lot = Paused::begin(mover, photos, first, move || {
        rename(&aside, &b);
        vec![(a.clone(), found(&b)), (b.clone(), found(&a))]
    });
    app.library.open(elsewhere.folder.path().to_owned(), false);
    app.listed(1);
    app.library.open(fixture.folder.path().to_owned(), false);
    nothing_is_listed(&mut app);
    lot.end();
    let ids = app.loaded(2);
    until_saved(&mut app);
    app.until_rating(ids[0], Some(5));
    app.until_rating(ids[1], Some(4));
    assert!(!is_red(&app.grid(ids[0])) && is_red(&app.grid(ids[1])));
    app.library.mark(&ids[..1], rate(3));
    app.until_on_disk(&fixture.path("a.xmp"), 3);
    assert_eq!(rating_in(&fixture.path("b.xmp")), Some(Rating::Stars(4)));
    assert!(app.library.errors().is_empty());
}

#[test]
fn a_rating_of_a_photo_deleted_by_another_app_is_reported() {
    let fixture = Fixture::with(&["a.jpg"]);
    let mut app = fixture.open();
    let ids = app.loaded(1);
    fs::remove_file(fixture.path("a.jpg")).unwrap();
    // The folder watch has not noticed yet.
    app.library.mark(&ids, rate(4));
    until_saved(&mut app);
    assert_eq!(app.library.errors().len(), 1);
    assert_eq!(app.library.unsaved().len(), 1);
    assert_eq!(app.library.unsaved()[0].photo, fixture.path("a.jpg"));
    assert!(!fixture.path("a.xmp").exists());
}
