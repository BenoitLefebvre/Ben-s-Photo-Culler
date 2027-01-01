//! Reading the open folder again with the button or the key. The system reports no
//! changes here, as on many network drives, so that nothing else can find them.

mod support;
#[path = "support/window.rs"]
mod window;

use std::time::SystemTime;

use crossbeam_channel::Sender;
use culler_app::app::{Config, Mode};
use culler_app::files::Order;
use culler_app::library::Found;
use culler_app::settings::View;
use culler_app::title_bar::TitleBar;
use culler_app::tree::Root;
use culler_app::ui_zoom::LEAST_WINDOW;
use culler_core::files::OnClash;
use culler_core::{Section, Value};
use eframe::egui::accesskit::Role;
use eframe::egui::{Event, Key, Modifiers, Pos2, Rect, Vec2, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::{CMD, Window};

const BUTTON: &str = "Refresh (Cmd+R)";
const UP: &str = "Go to the parent folder (Cmd+Up)";
const MENU: &str = "Open in another app, and more";
const NOTHING: &str = "Folder refreshed. Nothing has changed.";

fn unwatched(fixture: &Fixture) -> LibraryConfig {
    LibraryConfig {
        has_folder_events: false,
        ..fixture.config()
    }
}

fn found(new: usize, changed: usize, gone: usize) -> Found {
    Found {
        new,
        changed,
        gone,
        has_other_folders: false,
    }
}

/// Lets time pass in which nothing may happen.
fn wait(app: &mut App) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(400) {
        app.library.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[track_caller]
fn refreshed(app: &mut App) -> Found {
    assert!(app.library.read_again());
    let found = app.until("the end", Library::take_found);
    assert!(!app.library.is_reading_again());
    found
}

fn set_mode(path: &Path, mode: u32) {
    set_access(path, mode);
}

// What it finds

#[test]
fn new_changed_and_missing_photos_are_found() {
    let fixture = Fixture::with(&["a.png", "b.png", "c.png"]);
    let mut app = fixture.open_with(unwatched(&fixture));
    let ids = app.loaded(3);
    assert!(is_red(&app.grid(ids[0])));
    let image = RgbImage::from_pixel(80, 50, Rgb(BLUE));
    image.save(fixture.path("a.png")).unwrap();
    fs::remove_file(fixture.path("b.png")).unwrap();
    fixture.photo("d.png", RED);
    fixture.photo("e.png", RED);
    wait(&mut app);
    assert_eq!(app.library.photos().len(), 3, "nothing else finds them");
    assert_eq!(refreshed(&mut app), found(2, 1, 1));
    let now = app.loaded(4);
    assert_eq!([now[0], now[1]], [ids[0], ids[2]]);
    app.until("the other picture", |library| {
        match library.image(ids[0], Size::Grid, Look::Edited) {
            ImageState::Ready(image) => (!is_red(&image)).then_some(()),
            _ => None,
        }
    });
    assert_eq!(refreshed(&mut app), found(0, 0, 0));
}

#[test]
fn sidecars_changed_by_another_app_are_found() {
    let fixture = Fixture::with(&["a.png", "b.png", "c.png", "d.png"]);
    for name in ["a.xmp", "b.xmp", "d.xmp"] {
        fixture.write(name, sidecar(r#"xmp:Rating="2""#));
    }
    let mut app = fixture.open_with(unwatched(&fixture));
    let ids = app.loaded(4);
    fixture.write("a.xmp", sidecar(r#"xmp:Rating="4""#));
    fs::remove_file(fixture.path("b.xmp")).unwrap();
    fixture.write("c.xmp", sidecar(r#"xmp:Rating="5""#));
    wait(&mut app);
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(2)));
    assert_eq!(refreshed(&mut app), found(0, 3, 0));
    let ratings = ids.map_ratings(&app);
    assert_eq!(ratings, [Some(4), None, Some(5), Some(2)]);
    assert_eq!(refreshed(&mut app), found(0, 0, 0));
}

trait Ratings {
    fn map_ratings(&self, app: &App) -> Vec<Option<u8>>;
}

impl Ratings for Vec<PhotoId> {
    fn map_ratings(&self, app: &App) -> Vec<Option<u8>> {
        let stars = |id: &PhotoId| match app.rating(*id) {
            Some(Rating::Stars(stars)) => Some(stars),
            _ => None,
        };
        self.iter().map(stars).collect()
    }
}

#[test]
fn a_rating_that_the_app_has_saved_itself_is_no_change() {
    let fixture = Fixture::with(&["a.png"]);
    let mut app = fixture.open_with(unwatched(&fixture));
    let ids = app.loaded(1);
    app.library.mark(&ids, rate(3));
    app.until("the save", |library| {
        (library.pending_saves() == 0).then_some(())
    });
    assert_eq!(refreshed(&mut app), found(0, 0, 0));
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(3)));
}

#[test]
fn a_photo_that_could_not_be_read_is_read_again() {
    let fixture = Fixture::with(&["a.png", "b.png"]);
    let photo = fixture.path("a.png");
    set_mode(&photo, 0o000);
    let mut app = fixture.open_with(unwatched(&fixture));
    let ids = app.loaded(2);
    assert!(app.photo(ids[0]).problem.is_some());
    // That tries it once more, and then never again.
    app.library.refocused();
    app.loaded(2);
    assert_eq!(refreshed(&mut app), found(0, 0, 0), "still not");
    assert!(app.photo(ids[0]).problem.is_some());
    set_mode(&photo, 0o644);
    assert_eq!(refreshed(&mut app), found(0, 1, 0));
    assert_eq!(app.photo(ids[0]).problem, None);
    assert!(is_red(&app.grid(ids[0])));
}

#[test]
fn a_broken_photo_is_read_again_even_if_it_looks_the_same() {
    let fixture = Fixture::new();
    let good = jpeg(&RgbImage::from_pixel(60, 40, Rgb(RED)), None);
    let time = SystemTime::now() - Duration::from_secs(1000);
    let write = |bytes: &[u8]| {
        let path = fixture.write("a.jpg", bytes);
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    };
    write(&vec![0; good.len()]);
    let mut app = fixture.open_with(unwatched(&fixture));
    let id = app.loaded(1)[0];
    assert!(app.photo(id).problem.is_some());
    write(&good);
    assert_eq!(refreshed(&mut app), found(0, 1, 0));
    assert_eq!(app.photo(id).problem, None);
    assert!(is_red(&app.grid(id)));
}

#[test]
fn a_sidecar_that_could_not_be_read_is_read_again() {
    let fixture = Fixture::with(&["a.png"]);
    let path = fixture.write("a.xmp", sidecar(r#"xmp:Rating="2""#));
    set_mode(&path, 0o000);
    let mut app = fixture.open_with(LibraryConfig {
        sidecar_retry: Duration::from_secs(3600),
        ..unwatched(&fixture)
    });
    let id = app.loaded(1)[0];
    assert_eq!(refreshed(&mut app), found(0, 0, 0), "still not");
    set_mode(&path, 0o644);
    assert_eq!(refreshed(&mut app), found(0, 1, 0));
    assert_eq!(app.rating(id), Some(Rating::Stars(2)));
    assert_eq!(app.photo(id).sidecar_problem, None);
}

#[test]
fn without_a_change_no_picture_is_made_again() {
    let fixture = Fixture::with(&["a.png", "b.png"]);
    fixture.write("b.xmp", sidecar(CROP));
    let recorder = Recorder::new();
    let mut app = fixture.open_with(LibraryConfig {
        decoder: recorder.decoder(),
        ..unwatched(&fixture)
    });
    let ids = app.loaded(2);
    let images: Vec<_> = ids.iter().map(|&id| app.grid(id)).collect();
    let before = ["a.png", "b.png"].map(|name| recorder.requests(name));
    assert!(app.library.read_again());
    let mut done = None;
    while done.is_none() {
        for (&id, image) in ids.iter().zip(&images) {
            let now = app.library.image(id, Size::Grid, Look::Edited);
            assert_eq!(now, ImageState::Ready(Arc::clone(image)));
        }
        app.library.poll();
        assert_eq!(app.library.progress(), (2, 2));
        done = app.library.take_found();
    }
    assert_eq!(done, Some(found(0, 0, 0)));
    wait(&mut app);
    let after = ["a.png", "b.png"].map(|name| recorder.requests(name));
    assert_eq!(after, before);
}

#[test]
fn a_folder_that_came_is_told_apart_from_photos() {
    let fixture = Fixture::with(&["a.png"]);
    let mut app = fixture.open_with(unwatched(&fixture));
    app.loaded(1);
    fs::create_dir(fixture.path("new")).unwrap();
    let now = refreshed(&mut app);
    let expected = Found {
        has_other_folders: true,
        ..Found::default()
    };
    assert_eq!(now, expected);
    assert_eq!(app.library.folders()[..], [fixture.path("new")]);
}

#[test]
fn a_folder_that_is_gone_leaves_the_photos_and_says_so_as_always() {
    let fixture = Fixture::with(&["a.png"]);
    let folder = fixture.path("shoot");
    fs::create_dir(&folder).unwrap();
    fs::rename(fixture.path("a.png"), folder.join("a.png")).unwrap();
    let mut app = App::new(unwatched(&fixture));
    app.library.open(folder.clone(), false);
    app.loaded(1);
    let away = fixture.path("away");
    fs::rename(&folder, &away).unwrap();
    for _ in 0..2 {
        // The second time, there is no other problem to report.
        assert!(app.library.read_again());
        app.until("the end", |library| {
            (!library.is_reading_again()).then_some(())
        });
        assert_eq!(app.library.take_found(), None);
        let fault = app.library.folder_fault();
        assert_eq!(fault, Some("The folder “shoot” is not available."));
        assert_eq!(app.library.photos().len(), 1);
    }
    fs::rename(&away, &folder).unwrap();
    assert_eq!(refreshed(&mut app), found(0, 0, 0));
    assert_eq!(app.library.folder_fault(), None);
}

// Ratings

#[test]
fn a_waiting_rating_wins_over_the_one_on_the_disk() {
    let fixture = Fixture::with(&["a.png"]);
    let gate = Gate::new();
    let mut app = fixture.open_with(LibraryConfig {
        decoder: gate.decoder(),
        ..unwatched(&fixture)
    });
    let ids = app.listed(1);
    // It waits until the photo says what it had before.
    app.library.mark(&ids, rate(5));
    let path = fixture.path("a.xmp");
    wait(&mut app);
    assert!(!path.exists());
    let other = sidecar(r#"xmp:Rating="2" xmp:Label="Red""#);
    fixture.write("a.xmp", &other);
    assert!(app.library.read_again());
    app.until("the rating", |library| {
        assert_eq!(library.photos()[0].xmp.rating, Some(Rating::Stars(5)));
        library.take_found()
    });
    gate.open();
    app.until_on_disk(&path, 5);
    assert_eq!(app.rating(ids[0]), Some(Rating::Stars(5)));
    let now = parse(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(now.label, Some(Label::Red), "the rest is kept");
}

#[test]
fn a_rating_given_meanwhile_wins_and_nothing_else_is_written() {
    let fixture = Fixture::with(&["a.png", "b.png"]);
    for name in ["a.xmp", "b.xmp"] {
        fixture.write(name, sidecar(r#"xmp:Rating="1""#));
    }
    let mut app = fixture.open_with(unwatched(&fixture));
    let ids = app.loaded(2);
    for round in 0..20 {
        let stars = 2 + round % 4;
        fixture.write("a.xmp", sidecar(r#"xmp:Rating="1" xmp:Label="Red""#));
        let other = fixture.write("b.xmp", sidecar(&format!(r#"xmp:Rating="{stars}""#)));
        let before = (fs::read(&other).unwrap(), fs::metadata(&other).unwrap());
        if round % 2 == 0 {
            app.library.mark(&ids[..1], rate(stars));
        }
        assert!(app.library.read_again());
        if round % 2 == 1 {
            app.library.mark(&ids[..1], rate(stars));
        }
        app.until("the end", |library| {
            assert_eq!(library.photos()[0].xmp.rating, Some(Rating::Stars(stars)));
            library.take_found()
        });
        app.until_on_disk(&fixture.path("a.xmp"), stars);
        app.until("the save", |library| {
            (library.pending_saves() == 0).then_some(())
        });
        assert_eq!(ids.map_ratings(&app), [Some(stars), Some(stars)]);
        let after = (fs::read(&other).unwrap(), fs::metadata(&other).unwrap());
        assert_eq!(after.0, before.0);
        assert_eq!(after.1.modified().unwrap(), before.1.modified().unwrap());
    }
    assert!(app.library.errors().is_empty());
}

#[test]
fn a_sidecar_changed_outside_counts_also_while_a_rating_is_saved() {
    let fixture = Fixture::with(&["a.png"]);
    let path = fixture.write("a.xmp", sidecar(r#"xmp:Rating="1""#));
    let mut app = fixture.open_with(unwatched(&fixture));
    let ids = app.loaded(1);
    for round in 0..10 {
        let given = 2 + round % 2;
        // Once beside the rating, and once the rating itself, which is replaced.
        let (text, label) = match round % 4 < 2 {
            true => (format!(r#"xmp:Rating="1" xmp:Label="L{round}""#), true),
            false => (r#"xmp:Rating="1""#.to_owned(), false),
        };
        fixture.write("a.xmp", sidecar(&text));
        app.library.mark(&ids, rate(given));
        assert_eq!(refreshed(&mut app), found(0, 1, 0), "{text}");
        app.until_on_disk(&path, given);
        assert_eq!(app.rating(ids[0]), Some(Rating::Stars(given)));
        assert_eq!(app.photo(ids[0]).xmp.label.is_some(), label);
        // Without that, the rating alone is no change.
        app.library.mark(&ids, rate(5));
        assert_eq!(refreshed(&mut app), found(0, 0, 0));
        app.until_on_disk(&path, 5);
    }
}

/// What was there is known only from the save that did not work.
#[test]
fn a_sidecar_changed_outside_counts_also_if_the_rating_cannot_be_saved() {
    let fixture = Fixture::with(&["a.png"]);
    let path = fixture.write("a.xmp", sidecar(r#"xmp:Rating="1""#));
    let mut app = fixture.open_with(unwatched(&fixture));
    let ids = app.loaded(1);
    for is_changed in [true, false] {
        if is_changed {
            fixture.write("a.xmp", sidecar(r#"xmp:Rating="1" xmp:Label="Red""#));
        }
        set_mode(fixture.folder.path(), 0o555);
        app.library.mark(&ids, rate(4));
        let now = refreshed(&mut app);
        set_mode(fixture.folder.path(), 0o755);
        assert_eq!(now, found(0, usize::from(is_changed), 0));
        assert_eq!(app.library.pending_saves(), 0);
        assert_eq!(app.library.errors().len(), 1);
        app.library.dismiss_errors();
        assert_eq!(rating_in(&path), Some(Rating::Stars(1)));
        assert_eq!(app.rating(ids[0]), Some(Rating::Stars(1)));
        assert_eq!(app.photo(ids[0]).xmp.label, Some(Label::Red));
    }
}

/// It is the same photo for the user, also if two files of it were there before.
#[test]
fn a_jpeg_that_gets_its_raw_is_one_changed_photo() {
    for others in [&[][..], &["a.heic"]] {
        let fixture = Fixture::new();
        for name in ["a.jpg", "b.jpg"].iter().chain(others) {
            let image = RgbImage::from_pixel(60, 40, Rgb(RED));
            fixture.write(name, jpeg(&image, None));
        }
        let mut app = fixture.open_with(unwatched(&fixture));
        app.listed(2 + others.len());
        fixture.write("a.cr3", "");
        assert_eq!(refreshed(&mut app), found(0, 1, 0), "{others:?}");
        assert_eq!(app.library.photos().len(), 2);
        assert!(app.library.photos()[0].primary.ends_with("a.cr3"));
        assert_eq!(refreshed(&mut app), found(0, 0, 0), "{others:?}");
    }
}

/// Where the photo was when the app was cut off is there again, but nobody says so.
#[test]
fn ratings_of_a_run_that_was_cut_off_find_their_photo() {
    for is_in_open_folder in [false, true] {
        let fixture = Fixture::with(&["a.png"]);
        let elsewhere = tempfile::tempdir().unwrap();
        let folder = match is_in_open_folder {
            true => fixture.path("Day 2"),
            false => elsewhere.path().join("Day 2"),
        };
        let aside = elsewhere.path().join("aside");
        fs::create_dir(&aside).unwrap();
        RgbImage::from_pixel(60, 40, Rgb(RED))
            .save(aside.join("x.png"))
            .unwrap();
        let file = fs::metadata(aside.join("x.png")).unwrap();
        let since = file
            .modified()
            .unwrap()
            .duration_since(SystemTime::UNIX_EPOCH);
        let modified = u64::try_from(since.unwrap().as_nanos()).unwrap();
        let note = serde_json::json!({ "version": 1, "ratings": [{
            "photo": folder.join("x.png"), "places": [], "is_copied": false,
            "size": file.len(), "modified": modified,
            "before": null, "marks": { "rating": { "stars": 4 }, "label": null },
        }] });
        let place = fixture.config.path().join("held-ratings.json");
        fs::write(&place, note.to_string()).unwrap();
        let mut app = App::new(LibraryConfig {
            journal: Some(fixture.config.path().join("file-work.jsonl")),
            ..unwatched(&fixture)
        });
        app.library.open(fixture.folder.path().to_owned(), true);
        app.loaded(1);
        app.until("the missing rating", |library| {
            (library.missing_ratings().len() == 1).then_some(())
        });
        fs::rename(&aside, &folder).unwrap();
        wait(&mut app);
        let path = folder.join("x.xmp");
        assert_eq!(app.library.missing_ratings().len(), 1);
        assert!(!path.exists());

        let first = refreshed(&mut app);
        assert_eq!(
            (first.new, first.changed),
            (usize::from(is_in_open_folder), 0)
        );
        app.until_on_disk(&path, 4);
        app.until("the end", |library| {
            let is_over = library.missing_ratings().is_empty() && library.pending_saves() == 0;
            (is_over && !place.exists()).then_some(())
        });
        assert_eq!(app.library.errors(), [""; 0]);
        // What the app has saved itself is not told as news.
        assert_eq!(refreshed(&mut app), found(0, 0, 0));
        if is_in_open_folder {
            let ids = app.loaded(2);
            assert_eq!(app.rating(ids[0]), Some(Rating::Stars(4)));
        }
    }
}

// When

#[test]
fn a_second_one_during_the_work_does_nothing() {
    let fixture = Fixture::with(&["a.png"]);
    let mut app = fixture.open_with(unwatched(&fixture));
    assert!(!App::new(unwatched(&fixture)).library.read_again());
    app.loaded(1);
    assert!(app.library.read_again());
    assert!(app.library.is_reading_again());
    assert!(!app.library.read_again());
    app.until("the end", Library::take_found);
    wait(&mut app);
    assert_eq!(app.library.take_found(), None);
}

#[test]
fn another_folder_ends_it() {
    let fixture = Fixture::with(&["a.png"]);
    let other = Fixture::with(&["b.png", "c.png"]);
    let mut app = fixture.open_with(unwatched(&fixture));
    app.loaded(1);
    assert!(app.library.read_again());
    app.library.open(other.folder.path().to_owned(), false);
    assert!(!app.library.is_reading_again());
    app.loaded(2);
    assert_eq!(app.library.take_found(), None);
    assert_eq!(refreshed(&mut app), found(0, 0, 0));
}

/// A Trash that takes one file each time it is told.
fn slow_trash(fixture: &Fixture) -> (TrashCan, Sender<()>) {
    let (next, turns) = unbounded();
    let place = fixture.config.path().to_owned();
    let can = TrashCan::new(move |file| {
        let _ = turns.recv_timeout(LIMIT);
        let place = place.join(file.file_name().unwrap());
        fs::rename(file, &place).unwrap();
        Ok(place)
    });
    (can, next)
}

#[test]
fn it_waits_for_the_end_of_work_on_files() {
    let fixture = Fixture::with(&["a.png", "b.png", "c.png"]);
    let (trash, next) = slow_trash(&fixture);
    let mut app = fixture.open_with(LibraryConfig {
        journal: Some(fixture.config.path().join("file-work.jsonl")),
        trash,
        ..unwatched(&fixture)
    });
    let ids = app.loaded(3);
    let library = &mut app.library;
    library
        .prepare_files(&ids[..2], Order::Trash, OnClash::Skip)
        .unwrap();
    let prepared = app.until("the plan", Library::take_prepared);
    app.library.run_files(prepared.plan);
    fixture.photo("d.png", RED);
    assert!(app.library.read_again());
    wait(&mut app);
    next.send(()).unwrap();
    app.until("the first", |library| {
        let progress = library.file_progress();
        progress.is_none_or(|it| it.photos.0 > 0).then_some(())
    });
    wait(&mut app);
    assert!(app.library.is_working_on_files());
    assert!(app.library.is_reading_again());
    let has_new = |library: &Library| {
        let mut photos = library.photos().iter();
        photos.any(|photo| photo.primary.ends_with("d.png"))
    };
    assert!(!has_new(&app.library));
    next.send(()).unwrap();
    // What the app did itself is not told again.
    let now = app.until("the end", Library::take_found);
    assert_eq!(now, found(1, 0, 0));
    assert!(has_new(&app.library));
    assert_eq!(app.library.photos().len(), 2);
}

// The window

fn config(fixture: &Fixture) -> Config {
    let mut config = fixture.window_config();
    config.library = unwatched(fixture);
    config
}

#[track_caller]
fn sized(fixture: &Fixture, count: usize, size: Vec2) -> Window {
    let mut window = Window::new(config(fixture), size, 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        app.library.progress() == (count, count) && app.selection.visible().len() == count
    });
    window.harness.run_ok();
    window
}

#[track_caller]
fn opened(fixture: &Fixture, count: usize) -> Window {
    sized(fixture, count, vec2(900.0, 600.0))
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_all_by_label_contains(text).count() > 0
}

fn place(window: &Window, text: &str) -> Rect {
    window.harness.get_by_label(text).rect()
}

fn names(count: usize) -> Vec<String> {
    (0..count).map(|n| format!("p{n:02}.png")).collect()
}

#[test]
fn the_button_says_what_was_found_and_the_text_goes_away() {
    let fixture = Fixture::with(&["a.png", "b.png", "c.png"]);
    let mut window = opened(&fixture, 3);
    window.click(BUTTON);
    window.until_text(NOTHING);
    window.until("the end of the text", |_| true);
    let start = Instant::now();
    while has(&window, "Folder refreshed") {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
    }
    assert!(has(&window, "3 photos"));

    fixture.photo("d.png", RED);
    fixture.photo("e.png", RED);
    fixture.write("a.xmp", sidecar(r#"xmp:Rating="4""#));
    fs::remove_file(fixture.path("b.png")).unwrap();
    window.click(BUTTON);
    window.until_text("Folder refreshed. 2 new, 1 changed, 1 gone.");
    assert_eq!(window.rating("a"), Some(Rating::Stars(4)));
    fixture.photo("f.png", RED);
    window.click(BUTTON);
    window.until_text("Folder refreshed. 1 new.");
    fs::create_dir(fixture.path("folder")).unwrap();
    window.click(BUTTON);
    window.until_text("Folder refreshed. The folders in it have changed.");
}

#[test]
fn a_folder_that_is_gone_has_its_usual_message() {
    let fixture = Fixture::with(&["a.png"]);
    let folder = fixture.path("shoot");
    fs::create_dir(&folder).unwrap();
    fs::rename(fixture.path("a.png"), folder.join("a.png")).unwrap();
    let mut window = Window::new(config(&fixture), vec2(900.0, 600.0), 1.0);
    window.app().open(folder.clone());
    window.until("the photo", |app| app.library.progress() == (1, 1));
    fs::rename(&folder, fixture.path("away")).unwrap();
    window.click(BUTTON);
    window.until_text("The folder “shoot” is not available.");
    window.harness.run_steps(10);
    assert!(!has(&window, "Folder refreshed"));
    assert_eq!(window.shown(), ["a"]);
}

#[test]
fn the_open_folders_in_the_panel_are_read_too() {
    let fixture = Fixture::with(&["a.png"]);
    let folder = fixture.path("shoot");
    fs::create_dir(&folder).unwrap();
    let mut window = Window::new(config(&fixture), vec2(900.0, 600.0), 1.0);
    window.app().go_to(folder);
    let until = |window: &mut Window, name: &str| {
        let start = Instant::now();
        while !has(window, name) {
            assert!(start.elapsed() < LIMIT, "waited too long for {name}");
            window.harness.step();
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    until(&mut window, "shoot");
    window.until("the folder", |app| app.library.is_listed());
    window.harness.run_steps(20);
    assert!(!has(&window, "zebra"));
    fs::create_dir(fixture.path("zebra")).unwrap();
    window.press_with(CMD, Key::R);
    until(&mut window, "zebra");
    window.until_text(NOTHING);
}

#[test]
fn highlight_selection_filter_and_place_are_kept() {
    let fixture = Fixture::new();
    for name in names(60) {
        fixture.photo(&name, RED);
        let xmp = name.replace("png", "xmp");
        fixture.write(&xmp, sidecar(r#"xmp:Rating="3""#));
    }
    let mut window = opened(&fixture, 60);
    window.filter_by(&[(Section::Ratings, Value::Stars(3))]);
    window.press_with(CMD, Key::A);
    window.press(Key::ArrowRight);
    for _ in 0..7 {
        window.press(Key::ArrowDown);
    }
    window.press_with(Modifiers::SHIFT, Key::ArrowRight);
    window.harness.run_steps(30);
    let selected = window.selected();
    assert_eq!(selected.len(), 2);
    let focused = window.app().selection.focused();
    let cell = format!("{}.png", selected[0]);
    let state = |window: &Window| {
        let cells = window.harness.get_all_by_label_contains(&cell);
        cells.map(|cell| cell.rect()).collect::<Vec<_>>()
    };
    let before = state(&window);
    // At the end, so that no other photo moves.
    fixture.photo("q.png", RED);
    fixture.write("q.xmp", sidecar(r#"xmp:Rating="3""#));
    fixture.photo("r.png", RED);
    fixture.write("p00.xmp", sidecar(r#"xmp:Rating="3" xmp:Label="Red""#));
    window.press_with(CMD, Key::R);
    window.until_text("Folder refreshed. 2 new, 1 changed.");
    window.until("the photos", |app| {
        app.library.progress() == (62, 62) && app.selection.visible().len() == 61
    });
    window.harness.run_steps(30);
    assert_eq!(window.selected(), selected);
    assert_eq!(window.app().selection.focused(), focused);
    assert_eq!(state(&window), before);
    assert!(
        !window.shown().contains(&"r".to_owned()),
        "the filter is on"
    );

    // One that is gone gives its place to the next, as always.
    let id = window.id(&cell);
    window.app().selection.click(id);
    window.harness.run_steps(5);
    let shown = window.shown();
    let next = shown.iter().position(|it| *it == selected[0]).unwrap() + 1;
    fs::remove_file(fixture.path(&cell)).unwrap();
    window.press_with(CMD, Key::R);
    window.until_text("Folder refreshed. 1 gone.");
    window.harness.run_steps(5);
    assert_eq!(window.selected(), [shown[next].clone()]);
}

#[test]
fn the_key_works_in_every_view() {
    let fixture = Fixture::with(&["a.png", "b.png", "c.png"]);
    let mut window = opened(&fixture, 3);
    window.click_cell("a.png", Modifiers::NONE);
    let mut count = 3;
    let mut check = |window: &mut Window, view: &str| {
        count += 1;
        fixture.photo(&format!("n{count}.png"), RED);
        window.press_with(CMD, Key::R);
        window.until(view, |app| app.library.photos().len() == count);
        window.until_text("Folder refreshed. 1 new.");
        window.until("the end", |app| !app.library.is_reading_again());
    };
    check(&mut window, "the gallery");
    window.app().settings.view = View::Filmstrip;
    check(&mut window, "the filmstrip");
    window.app().settings.view = View::Gallery;
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    check(&mut window, "the loupe");
    window.press(Key::F);
    assert!(window.app().is_full_screen());
    check(&mut window, "full screen");
    assert_eq!(window.selected(), ["a"]);
}

#[test]
fn what_was_said_in_full_screen_is_not_said_again() {
    let fixture = Fixture::with(&["a.png"]);
    let mut window = opened(&fixture, 1);
    window.press(Key::ArrowRight);
    window.press(Key::F);
    assert!(window.app().is_full_screen());
    window.press_with(CMD, Key::R);
    window.until_text(NOTHING);
    let start = Instant::now();
    while has(&window, NOTHING) {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
    }
    window.press(Key::F);
    assert!(!window.app().is_full_screen());
    window.harness.run_steps(3);
    assert!(!has(&window, NOTHING));
}

#[test]
fn the_key_is_closed_under_windows_menus_and_text_fields() {
    let fixture = Fixture::with(&["a.png", "b.png"]);
    let mut window = opened(&fixture, 2);
    window.click_cell("a.png", Modifiers::NONE);
    fixture.photo("c.png", RED);
    let check = |window: &mut Window, place: &str| {
        window.press_with(CMD, Key::R);
        assert!(!window.app().library.is_reading_again(), "{place}");
        for _ in 0..30 {
            window.harness.step();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(window.app().library.photos().len(), 2, "{place}");
    };
    window.press_with(CMD | Modifiers::SHIFT, Key::R);
    assert!(has(&window, "Rename"));
    check(&mut window, "the window to rename");
    window.press(Key::Escape);
    window.press_with(CMD, Key::F);
    check(&mut window, "the search");
    window.press(Key::Escape);
    window.harness.run_steps(30);
    window.cell("a.png").click_secondary();
    window.harness.run();
    assert!(has(&window, "Copy"), "the menu");
    check(&mut window, "a menu");
    window.press(Key::Escape);
    window.harness.run_steps(10);
    window.press_with(CMD, Key::R);
    window.until("the photo", |app| app.library.photos().len() == 3);
}

#[test]
fn the_button_is_gray_without_a_folder_and_not_reached_with_tab() {
    let fixture = Fixture::with(&["a.png"]);
    let mut window = Window::new(config(&fixture), vec2(900.0, 600.0), 1.0);
    window.harness.run_steps(5);
    let is_gray = |window: &Window| {
        let button = window.harness.get_by_label(BUTTON);
        button.accesskit_node().is_disabled()
    };
    assert!(is_gray(&window));
    window.press_with(CMD, Key::R);
    assert!(!window.app().library.is_reading_again());
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photo", |app| app.library.progress() == (1, 1));
    assert!(!is_gray(&window));
    let button = place(&window, BUTTON);
    let mut reached = 0;
    for _ in 0..80 {
        window.press(Key::Tab);
        let ctx = &window.harness.ctx;
        if let Some(id) = ctx.memory(|memory| memory.focused()) {
            reached += 1;
            let place = ctx.read_response(id).map(|response| response.rect);
            assert_ne!(place, Some(button));
        }
    }
    assert!(reached > 10, "{reached}");
}

/// Right of the button to the parent folder, like that one, and left of the path.
/// Where it is.
#[track_caller]
fn beside_the_way_up(window: &Window) -> Rect {
    let button = place(window, BUTTON);
    let up = place(window, UP);
    assert_eq!(button.left_top(), up.right_top());
    assert_eq!(button.size(), up.size());
    button
}

#[test]
fn the_button_stays_between_the_way_up_and_the_path() {
    let fixture = Fixture::with(&["a.png"]);
    // Without a space at its end, which Windows would drop.
    let long = fixture.path("long name ".repeat(12).trim_end());
    fs::create_dir(&long).unwrap();
    for name in ["a.png", "b.png"] {
        fs::copy(fixture.path("a.png"), long.join(name)).unwrap();
    }
    for size in [vec2(900.0, 600.0), LEAST_WINDOW] {
        let mut window = Window::new(config(&fixture), size, 1.0);
        window.harness.run_steps(4);
        // Without a folder, there is nothing above it.
        let button = beside_the_way_up(&window);
        window.app().open(long.clone());
        window.until("the photos", |app| app.library.progress() == (2, 2));
        for view in ["Grid", "Filmstrip", "Loupe", "Compare"] {
            match view {
                "Grid" => window.press(Key::ArrowRight),
                "Filmstrip" => window.click("Filmstrip"),
                "Loupe" => {
                    window.click("Gallery");
                    window.press(Key::Space);
                    assert_eq!(window.app().mode, Mode::Loupe);
                }
                _ => {
                    window.press(Key::Escape);
                    window.press_with(CMD, Key::A);
                    window.press(Key::C);
                    assert_eq!(window.app().mode, Mode::Compare);
                }
            }
            window.harness.run_steps(8);
            assert_eq!(beside_the_way_up(&window), button, "{view}");
            let folders = window.harness.get_all_by_label_contains("long name");
            let in_bar = folders.map(|folder| folder.rect());
            let in_bar = in_bar.filter(|it| button.y_range().contains(it.center().y));
            let in_bar: Vec<_> = in_bar.collect();
            assert!(!in_bar.is_empty(), "{view}");
            let menu = window.harness.query_by_label(MENU).map(|menu| menu.rect());
            let menu = menu.filter(|menu| button.y_range().contains(menu.center().y));
            assert_eq!(menu.is_some(), window.app().mode == Mode::Grid);
            let end = menu.map_or(size.x, |menu| menu.left());
            assert!(end >= size.x - 44.0, "{view}: {end}");
            for folder in in_bar {
                assert!(folder.left() > button.right(), "{view}: {folder:?}");
                assert!(folder.right() <= end, "{view}: {folder:?}");
            }
            window.press_with(CMD, Key::R);
            window.until_text(NOTHING);
            window.until("the end", |app| !app.library.is_reading_again());
            let text = window.harness.get_by_label_contains(NOTHING).rect();
            assert!(text.left() >= 0.0 && text.bottom() <= size.y, "{text:?}");
        }
    }
}

#[test]
fn the_button_does_not_move_at_the_top_of_a_drive() {
    let fixture = Fixture::with(&["a.png"]);
    let below = fixture.path("below");
    fs::create_dir(&below).unwrap();
    let mut config = config(&fixture);
    let drive = Root {
        path: fixture.folder.path().to_owned(),
        name: "Drive".into(),
    };
    config.volumes = Arc::new(move || vec![drive.clone()]);
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    let mut places = Vec::new();
    for (folder, has_parent) in [(below, true), (fixture.folder.path().to_owned(), false)] {
        window.app().open(folder);
        window.until("the folder", |app| app.library.is_listed());
        window.harness.run_steps(8);
        let up = window.harness.get_by_label(UP);
        assert_eq!(up.accesskit_node().is_disabled(), !has_parent);
        places.push(beside_the_way_up(&window));
    }
    assert_eq!(places[0], places[1]);
    window.click(BUTTON);
    window.until_text(NOTHING);
}

#[test]
fn the_button_is_beside_all_others_in_the_least_window() {
    let fixture = Fixture::with(&["a.png"]);
    let deep: PathBuf = (0..8).map(|n| format!("a long name {n}")).collect();
    let deep = fixture.folder.path().join(deep);
    fs::create_dir_all(&deep).unwrap();
    fs::copy(fixture.path("a.png"), deep.join("a.png")).unwrap();
    let mut config = config(&fixture);
    config.fetch_release = Arc::new(|answered| {
        answered(Some(br#"{"tag_name": "v900.10.10"}"#.to_vec()));
    });
    let mut window = Window::new(config, LEAST_WINDOW, 1.0);
    window.app().title_bar = TitleBar {
        buttons_end: 79.0,
        ..TitleBar::default()
    };
    window.app().check_at_launch();
    window.app().open(deep);
    window.until("the photo", |app| app.library.progress() == (1, 1));
    window.press(Key::ArrowRight);
    for key in [None, Some(Key::Space)] {
        if let Some(key) = key {
            window.press(key);
        }
        window.harness.run_steps(8);
        assert!(has(&window, "v900.10.10"), "the button for the update");
        assert!(has(&window, "Show the hidden folders"));
        let refresh = place(&window, BUTTON);
        let screen = Rect::from_min_size(Pos2::ZERO, LEAST_WINDOW);
        assert!(screen.contains_rect(refresh), "{refresh:?}");
        let mut others = 0;
        for button in window.harness.get_all_by_role(Role::Button) {
            let rect = button.rect();
            if rect != refresh {
                others += 1;
                let shared = rect.intersect(refresh);
                assert!(!shared.is_positive(), "{rect:?} {refresh:?}");
            }
        }
        assert!(others > 10, "{others}");
    }
}

#[test]
fn the_text_is_seen_where_the_photo_has_no_room() {
    let fixture = Fixture::with(&["a.png"]);
    let mut config = config(&fixture);
    config.settings.shows_folders = true;
    config.settings.shows_details = true;
    let mut window = Window::new(config, LEAST_WINDOW, 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photo", |app| app.library.progress() == (1, 1));
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    // So small that no photo is large enough for a key.
    let tiny = vec2(LEAST_WINDOW.x, 230.0);
    for size in [LEAST_WINDOW, tiny] {
        window.harness.set_size(size);
        window.harness.run_steps(8);
        if size == tiny {
            window.press(Key::Num3);
            window.until_text("there is no room to show the photo");
            assert_eq!(window.rating("a"), None);
        }
        window.press_with(CMD, Key::R);
        window.until_text(NOTHING);
        let screen = Rect::from_min_size(Pos2::ZERO, size);
        let text = window.harness.get_by_label_contains(NOTHING).rect();
        assert!(screen.contains_rect(text), "{text:?}");
        // The message that the key was not used lies over nothing of it.
        if let Some(other) = window.harness.query_by_label_contains("The key was not") {
            assert!(!other.rect().intersect(text).is_positive());
        }
    }
}

/// Until the window asks for no more frames. Other work may end a moment later.
#[track_caller]
fn until_idle(window: &mut Window) {
    let start = Instant::now();
    while draws(window) {
        assert!(start.elapsed() < LIMIT, "it never rests");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Whether another frame follows soon.
fn draws(window: &mut Window) -> bool {
    window.harness.step();
    let mut all = window.harness.output().viewport_output.values();
    all.any(|viewport| viewport.repaint_delay < Duration::from_millis(100))
}

#[test]
fn it_turns_only_while_there_is_work() {
    let fixture = Fixture::with(&["a.png", "b.png"]);
    let (trash, next) = slow_trash(&fixture);
    let mut config = config(&fixture);
    config.library.journal = Some(fixture.config.path().join("file-work.jsonl"));
    config.library.trash = trash;
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (2, 2));
    until_idle(&mut window);
    let id = window.app().selection.visible()[0];
    let library = &mut window.app().library;
    library
        .prepare_files(&[id], Order::Trash, OnClash::Skip)
        .unwrap();
    let start = Instant::now();
    let prepared = loop {
        let library = &mut window.app().library;
        library.poll();
        if let Some(prepared) = library.take_prepared() {
            break prepared;
        }
        assert!(start.elapsed() < LIMIT);
        std::thread::sleep(Duration::from_millis(1));
    };
    window.app().library.run_files(prepared.plan);
    window.press_with(CMD, Key::R);
    assert!(window.app().library.is_reading_again());
    assert!(draws(&mut window), "it turns");
    next.send(()).unwrap();
    window.until("the end", |app| !app.library.is_reading_again());
    window.until_text(NOTHING);
    let start = Instant::now();
    while has(&window, "Folder refreshed") {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
    }
    until_idle(&mut window);
}

/// All in one frame, and let go in the next.
fn press_at_once(window: &mut Window, keys: [Key; 2]) {
    for pressed in [true, false] {
        let events = keys.map(|key| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        window.harness.input_mut().events.extend(events);
        window.harness.step();
    }
}

#[test]
fn in_full_screen_a_refused_rating_is_told_before_what_was_found() {
    let fixture = Fixture::with(&["a.png", "b.png"]);
    let mut window = opened(&fixture, 2);
    window.click_cell("a.png", Modifiers::NONE);
    window.press(Key::F);
    assert!(window.app().is_full_screen());
    window.harness.run_steps(8);

    // The next photo is not on screen yet.
    press_at_once(&mut window, [Key::ArrowRight, Key::Num3]);
    let refused = "came too early";
    assert!(has(&window, refused));
    window.press_with(CMD, Key::R);
    window.until("the end", |app| !app.library.is_reading_again());
    window.harness.run_steps(3);
    assert!(has(&window, refused) && !has(&window, "Folder refreshed"));
    let start = Instant::now();
    let mut is_drawn_again = false;
    while has(&window, refused) {
        assert!(start.elapsed() < LIMIT);
        is_drawn_again = draws(&mut window);
    }
    assert!(is_drawn_again, "the next text needs no movement");
    window.until_text(NOTHING);
    assert_eq!(window.rating("b"), None);

    // One that comes later is not held up by it.
    press_at_once(&mut window, [Key::ArrowLeft, Key::Num3]);
    assert!(has(&window, refused) && !has(&window, "Folder refreshed"));
}

/// `CULLER_FRAMES=<new folder> cargo test -p culler-app --test refresh -- --ignored`
#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames() {
    let folder = PathBuf::from(std::env::var_os("CULLER_FRAMES").unwrap());
    fs::create_dir_all(&folder).unwrap();
    let fixture = Fixture::with(&["a.png", "b.png", "c.png"]);
    for (size, name) in [(vec2(900.0, 600.0), "900"), (vec2(760.0, 520.0), "760")] {
        let mut window = Window::new(config(&fixture), size, 1.0);
        let save = |window: &mut Window, state: &str| {
            let image = window.harness.render().unwrap();
            image
                .save(folder.join(format!("{name}-{state}.png")))
                .unwrap();
        };
        window.harness.run_steps(5);
        save(&mut window, "no-folder");
        window.app().open(fixture.folder.path().to_owned());
        window.until("the photos", |app| app.library.progress() == (3, 3));
        window.press_with(CMD, Key::A);
        window.press_with(CMD, Key::R);
        window.until_text(NOTHING);
        save(&mut window, "nothing");
        window.harness.get_by_label(BUTTON).hover();
        window.harness.run_steps(40);
        save(&mut window, "pointed-at");
        window.press(Key::Escape);
        window.press(Key::ArrowRight);
        window.press(Key::Space);
        window.harness.run_steps(20);
        save(&mut window, "loupe");
    }
}
