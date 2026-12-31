//! Photos that the app itself moves keep their place, rating and images.

mod support;

use std::thread;

use culler_core::scan;
use support::*;

/// Moves the photos `from` to `to`, each with its sidecar, as the app does.
fn move_all(app: &mut App, ids: &[PhotoId], places: Vec<(PathBuf, PathBuf)>) {
    freeze(app, ids);
    run(app, move || {
        for (from, to) in &places {
            for extension in ["xmp", "jpg"] {
                let (from, to) = (from.with_extension(extension), to.with_extension(extension));
                if from.exists() {
                    fs::rename(from, to).unwrap();
                }
            }
        }
        let now = |(from, to): (PathBuf, PathBuf)| (from, found(&to));
        places.into_iter().map(now).collect()
    });
}

fn freeze(app: &mut App, ids: &[PhotoId]) {
    app.library.freeze(ids);
    app.until("the saves", |library| library.settled(ids).then_some(()));
}

/// On another thread, but the library has not heard of it yet.
fn run(app: &App, work: impl FnOnce() -> Vec<(PathBuf, Option<Photo>)> + Send + 'static) {
    let mover = app.library.mover();
    thread::spawn(move || mover.run(work)).join().unwrap();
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
        let is_new = |photo: &Photo| photo.primary.to_string_lossy().contains("/b");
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
    freeze(&mut app, &ids[..1]);
    app.library.mark(&ids[..1], rate(4));
    let places = vec![(fixture.path("a.jpg"), elsewhere.path("a.jpg"))];
    move_all(&mut app, &ids[..1], places);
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
    freeze(&mut app, &ids);
    app.library.mark(&ids, rate(4));
    let [from, to, listed] = ["a.jpg", composed, decomposed].map(|name| fixture.path(name));
    let expected = listed.clone();
    run(&app, move || {
        fs::rename(&from, &listed).unwrap();
        let mut photo = found(&listed).unwrap();
        photo.sidecar.path = to.with_extension("xmp");
        photo.primary = to;
        vec![(from, Some(photo))]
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
    freeze(&mut app, &ids);
    let [a, b, c, d] = ["a.jpg", "b.jpg", "c.jpg", "d.jpg"].map(|name| fixture.path(name));
    let aside = fixture.path("aside");
    run(&app, move || {
        fs::rename(&a, &aside).unwrap();
        fs::rename(&b, &a).unwrap();
        fs::rename(&aside, &b).unwrap();
        fs::rename(&c, &d).unwrap();
        let moves = [(&a, &b), (&b, &a), (&c, &d)];
        moves.map(|(from, to)| (from.clone(), found(to))).into()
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
    freeze(&mut app, &ids);
    let [from, to] = ["a.jpg", "b.jpg"].map(|name| fixture.path(name));
    // The gate of the folder is held from here on, as the worker does.
    let (end, ended) = unbounded::<()>();
    let (begin, begun) = unbounded();
    let mover = app.library.mover();
    let work = thread::spawn(move || {
        mover.run(|| {
            fs::rename(&from, &to).unwrap();
            begin.send(()).unwrap();
            ended.recv().unwrap();
            vec![(from, found(&to))]
        });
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
    freeze(&mut app, &ids);
    app.library.mark(&ids, rate(4));
    app.library.open(elsewhere.folder.path().to_owned(), false);
    app.loaded(1);
    assert!(app.library.settled(&ids));
    let places = vec![(fixture.path("a.jpg"), elsewhere.path("a.jpg"))];
    move_all(&mut app, &[], places);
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
    freeze(&mut app, &ids);
    app.library.mark(&ids, rate(4));
    app.library.thaw(&ids);
    app.until_on_disk(&fixture.path("a.xmp"), 4);
}

#[test]
fn what_was_read_from_a_wrong_file_during_a_move_is_read_again() {
    let fixture = Fixture::new();
    fixture.photo("a.jpg", RED);
    fixture.photo("b.jpg", BLUE);
    let gate = Gate::new();
    let mut config = fixture.config();
    config.decoder = gate.decoder();
    let mut app = fixture.open_with(config);
    let ids = app.listed(2);
    freeze(&mut app, &ids);
    let [a, b, aside] = ["a.jpg", "b.jpg", "aside"].map(|name| fixture.path(name));
    fs::rename(&a, &aside).unwrap();
    fs::rename(&b, &a).unwrap();
    fs::rename(&aside, &b).unwrap();
    // The library does not know yet, and reads the wrong files without an error.
    gate.open();
    app.loaded(2);
    assert!(!is_red(&app.grid(ids[0])));
    run(&app, move || {
        let moves = [(&a, &b), (&b, &a)];
        moves.map(|(from, to)| (from.clone(), found(to))).into()
    });
    app.library.poll();
    app.loaded(2);
    app.until("the right photos", |library| {
        let mut is_red = |id| match library.image(id, Size::Grid, Look::Edited) {
            ImageState::Ready(image) => is_red(&image),
            _ => false,
        };
        (is_red(ids[0]) && !is_red(ids[1])).then_some(())
    });
}
