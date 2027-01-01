//! How sharp photos are at their focus point, and the filter for it.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::files::{How, Order, TrashCan};
use culler_core::files::OnClash;
use culler_core::{Section, Sharpness as Shown, Value, scan};
use culler_image::Sharpness::{self, Blurred, NotSure, Sharp};
use culler_image::{DecoderPool, Measured};
use eframe::egui::{Key, accesskit::Role};
use egui_kittest::kittest::{NodeT, Queryable};
use support::sharp::{discs, turned, without_focus};
use support::*;
use window::Window;

const SHARP: f32 = 0.3;
const SLIGHT: f32 = 0.8;
const BLUR: f32 = 3.0;

/// Waits until everything is known about the sharpness of all photos.
#[track_caller]
fn measured(app: &mut App) -> Vec<(String, Sharpness)> {
    app.until("the sharpness", |library| {
        let photos = library.photos().iter();
        let all = photos.map(|photo| {
            let name = photo.primary.file_name()?.to_string_lossy().into_owned();
            Some((name, library.sharpness(photo.id)?))
        });
        all.collect::<Option<Vec<_>>>()
            .filter(|all| !all.is_empty())
    })
}

/// With a decoder that writes down what it is asked.
fn recorded(fixture: &Fixture) -> (App, Recorder) {
    let recorder = Recorder::new();
    let mut config = fixture.config();
    config.decoder = recorder.decoder();
    (fixture.open_with(config), recorder)
}

/// Polls for a while, in which nothing is to happen.
fn wait(app: &mut App, millis: u64) {
    let end = Instant::now() + Duration::from_millis(millis);
    while Instant::now() < end {
        app.library.poll();
        let _ = app.wakes.recv_timeout(Duration::from_millis(20));
    }
}

#[test]
fn every_photo_gets_its_answer() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", discs(SHARP));
    fixture.write("b.jpg", discs(BLUR));
    fixture.write("c.jpg", discs(SLIGHT));
    fixture.write("d.jpg", without_focus(SHARP));
    fixture.write("e.jpg", "not a photo");
    let (mut app, recorder) = recorded(&fixture);
    app.loaded(5);
    let before = ["/d.jpg", "/e.jpg"].map(|name| recorder.requests(name));
    app.library.measure_sharpness(true);
    let expected = [Sharp, Blurred, NotSure, NotSure, NotSure];
    let found = measured(&mut app);
    let found: Vec<_> = found.into_iter().map(|(_, sharpness)| sharpness).collect();
    assert_eq!(found, expected);
    let after = ["/d.jpg", "/e.jpg"].map(|name| recorder.requests(name));
    assert_eq!(after, before, "there is nothing to measure");
}

/// So that the app can plan with what it takes.
#[test]
fn a_modest_request_says_what_a_large_photo_needs() {
    let fixture = Fixture::new();
    let bytes = discs(BLUR);
    let pool = DecoderPool::new(DECODER.into(), 1);
    let small = fixture.write("small.jpg", &bytes);
    let length = bytes.len() as u64;
    let measured = pool.modest_sharpness(&small, u64::MAX).unwrap();
    assert_eq!(measured, Measured::Sharpness(Blurred));
    let Ok(Measured::Needs(needs)) = pool.modest_sharpness(&small, length) else {
        panic!("expected it to be refused");
    };
    assert!(needs > length);
    let measured = pool.modest_sharpness(&small, needs).unwrap();
    assert_eq!(measured, Measured::Sharpness(Blurred));
    // The length of the file counts too.
    let large = fixture.write("large.jpg", &bytes);
    let file = std::fs::File::options().write(true).open(&large).unwrap();
    file.set_len(310_000_000).unwrap();
    let Ok(Measured::Needs(needs)) = pool.modest_sharpness(&large, u64::MAX) else {
        panic!("expected it to be refused");
    };
    assert!(needs >= 310_000_000);
    assert_eq!(pool.sharpness(&large).unwrap(), Blurred);
}

#[test]
fn nothing_is_measured_until_somebody_asks_and_then_once() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", discs(BLUR));
    let (mut app, recorder) = recorded(&fixture);
    let id = app.loaded(1)[0];
    wait(&mut app, 300);
    let before = recorder.requests("/a.jpg");
    assert_eq!(app.library.sharpness(id), None);
    app.library.measure_sharpness(true);
    assert_eq!(measured(&mut app)[0].1, Blurred);
    assert_eq!(recorder.requests("/a.jpg"), before + 1);
    // Neither a rating nor asking again changes that.
    app.library.mark(&[id], rate(4));
    app.until_on_disk(&fixture.path("a.xmp"), 4);
    for is_wanted in [false, true] {
        app.library.measure_sharpness(is_wanted);
        assert_eq!(app.library.sharpness(id), Some(Blurred));
    }
    app.library.refocused();
    wait(&mut app, 500);
    assert_eq!(recorder.requests("/a.jpg"), before + 1);
}

#[test]
fn a_changed_photo_and_a_new_one_are_measured() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", discs(SHARP));
    let mut app = fixture.open();
    app.loaded(1);
    app.library.measure_sharpness(true);
    assert_eq!(measured(&mut app)[0].1, Sharp);
    fixture.write("a.jpg", discs(BLUR));
    app.until("the new answer", |library| {
        let id = library.photos()[0].id;
        (library.sharpness(id) == Some(Blurred)).then_some(())
    });
    fixture.write("b.jpg", discs(SHARP));
    app.listed(2);
    assert_eq!(measured(&mut app)[1], ("b.jpg".to_owned(), Sharp));
}

#[test]
fn a_photo_renamed_by_the_app_keeps_its_answer() {
    let fixture = Fixture::new();
    let from = fixture.write("a.jpg", discs(BLUR));
    let (mut app, recorder) = recorded(&fixture);
    app.loaded(1);
    app.library.measure_sharpness(true);
    measured(&mut app);
    let to = fixture.path("b.jpg");
    let mover = app.library.freeze(std::slice::from_ref(&from));
    app.until("the saves", |library| library.settled(&mover).then_some(()));
    let moved = to.clone();
    std::thread::spawn(move || {
        let _ = mover.run(|lot| {
            lot.unit(&[&from], || {
                fs::rename(&from, &moved).unwrap();
                let photo = scan(moved.parent().unwrap(), false).unwrap().pop();
                vec![(from.clone(), photo)]
            });
        });
    })
    .join()
    .unwrap();
    app.until("the new name", |library| {
        (library.photos()[0].primary == to).then_some(())
    });
    let id = app.library.photos()[0].id;
    assert_eq!(app.library.sharpness(id), Some(Blurred));
    wait(&mut app, 500);
    assert_eq!(recorder.requests("/b.jpg"), 0, "it was not read again");
}

/// Does this, as the window would have it done.
#[track_caller]
fn work(app: &mut App, ids: &[PhotoId], order: Order) {
    (app.library.prepare_files(ids, order, OnClash::Skip)).unwrap();
    let prepared = app.until("the plan", Library::take_prepared);
    assert_eq!(prepared.problem, None);
    app.library.run_files(prepared.plan);
    let outcome = app.until("the end", Library::take_outcome);
    assert_eq!(outcome.failed, []);
}

#[track_caller]
fn undo(app: &mut App) {
    app.library.undo();
    app.until("the undo", |library| {
        (!library.is_working_on_files()).then_some(())
    });
}

#[test]
fn file_work_of_the_app_leaves_each_photo_its_own_answer() {
    let fixture = Fixture::new();
    for (name, blur) in [("a", SHARP), ("b", BLUR), ("c", BLUR), ("d", SHARP)] {
        fixture.write(&format!("{name}.jpg"), discs(blur));
    }
    let others = tempfile::tempdir().unwrap();
    let trash = others.path().join("trash");
    fs::create_dir(&trash).unwrap();
    let recorder = Recorder::new();
    let mut config = fixture.config();
    config.decoder = recorder.decoder();
    config.journal = Some(fixture.config.path().join("file-work.jsonl"));
    config.trash = TrashCan::new(move |file| {
        let place = trash.join(file.file_name().unwrap());
        fs::rename(file, &place).unwrap();
        Ok(place)
    });
    let mut app = fixture.open_with(config);
    app.loaded(4);
    app.library.measure_sharpness(true);
    let expect = |app: &mut App, expected: &[(&str, Sharpness)]| {
        let expected = expected.iter();
        let expected: Vec<_> = expected.map(|it| (format!("{}.jpg", it.0), it.1)).collect();
        let mut found = Vec::new();
        app.until("the answers", |library| {
            let photos = library.photos().iter();
            let all = photos.map(|photo| {
                let name = photo.primary.file_name()?.to_string_lossy().into_owned();
                Some((name, library.sharpness(photo.id)?))
            });
            found = all.collect::<Option<Vec<_>>>()?;
            found.sort_by(|a, b| a.0.cmp(&b.0));
            (found.len() == expected.len()).then_some(())
        });
        assert_eq!(found, expected);
    };
    let all = [("a", Sharp), ("b", Blurred), ("c", Blurred), ("d", Sharp)];
    expect(&mut app, &all);
    let id = |app: &App, name: &str| {
        let photos = app.library.photos();
        let photo = photos.iter().find(|photo| photo.primary.ends_with(name));
        photo.unwrap().id
    };

    // Two swap their names.
    let asked = recorder.requests(".jpg");
    let (a, b) = (id(&app, "a.jpg"), id(&app, "b.jpg"));
    let names = [(a, "b".to_owned()), (b, "a".to_owned())];
    work(&mut app, &[a, b], Order::Rename(names.to_vec()));
    let swapped = [("a", Blurred), ("b", Sharp), all[2], all[3]];
    expect(&mut app, &swapped);
    assert_eq!(app.library.sharpness(a), Some(Sharp));
    undo(&mut app);
    expect(&mut app, &all);
    wait(&mut app, 300);
    assert_eq!(recorder.requests(".jpg"), asked, "nothing was read again");

    // One goes to another folder and comes back, then another to the Trash.
    let c = id(&app, "c.jpg");
    let (to, how) = (others.path().to_owned(), How::Move);
    work(&mut app, &[c], Order::Transfer { to, how });
    expect(&mut app, &[all[0], all[1], all[3]]);
    assert_eq!(app.library.sharpness(c), None);
    // What has its name now is another photo.
    fixture.write("c.jpg", discs(SHARP));
    expect(&mut app, &[all[0], all[1], ("c", Sharp), all[3]]);
    fs::remove_file(fixture.path("c.jpg")).unwrap();
    app.listed(3);
    undo(&mut app);
    expect(&mut app, &all);
    let d = id(&app, "d.jpg");
    work(&mut app, &[d], Order::Trash);
    expect(&mut app, &all[..3]);
    assert_eq!(app.library.sharpness(d), None);
    undo(&mut app);
    expect(&mut app, &all);
}

#[test]
fn of_a_pair_the_raw_file_decides() {
    let fixture = Fixture::new();
    // The content says how to decode it, not the name.
    fixture.write("a.cr3", discs(BLUR));
    fixture.write("a.jpg", discs(SHARP));
    fixture.write("b.cr3", discs(SHARP));
    fixture.write("b.jpg", discs(BLUR));
    let mut app = fixture.open();
    app.loaded(2);
    app.library.measure_sharpness(true);
    let expected = [("a.cr3", Blurred), ("b.cr3", Sharp)];
    assert_eq!(
        measured(&mut app),
        expected.map(|(name, sharpness)| (name.to_owned(), sharpness))
    );
}

#[test]
fn the_focus_point_of_a_turned_photo_is_found() {
    let fixture = Fixture::new();
    let mut expected = Vec::new();
    for orientation in [1, 3, 6, 8] {
        for (name, blurs, sharpness) in [("s", (SHARP, BLUR), Sharp), ("b", (BLUR, SHARP), Blurred)]
        {
            // Turned or mirrored, this would be another place.
            let photo = turned(orientation, (0.2, 0.3), blurs.0, blurs.1);
            let name = format!("{name}{orientation}.jpg");
            fixture.write(&name, photo);
            expected.push((name, sharpness));
        }
    }
    let mut app = fixture.open();
    app.loaded(8);
    app.library.measure_sharpness(true);
    let mut found = measured(&mut app);
    found.sort_by(|a, b| a.0.cmp(&b.0));
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(found, expected);
}

/// Many photos, and how many have an answer.
fn many(folder: &Path, count: usize) {
    let photo = discs(SHARP);
    for number in 0..count {
        fs::write(folder.join(format!("{number:03}.jpg")), &photo).unwrap();
    }
}

fn answers(library: &Library) -> usize {
    let photos = library.photos().iter();
    photos
        .filter(|photo| library.sharpness(photo.id).is_some())
        .count()
}

#[test]
fn the_work_can_be_stopped_and_goes_on_later() {
    const COUNT: usize = 40;
    let fixture = Fixture::new();
    many(fixture.folder.path(), COUNT);
    let mut app = fixture.open();
    app.loaded(COUNT);
    app.library.measure_sharpness(true);
    app.until("an answer", |library| (answers(library) > 0).then_some(()));
    app.library.measure_sharpness(false);
    // Those begun before are finished.
    wait(&mut app, 1500);
    let before = answers(&app.library);
    assert!(before < COUNT, "there was no time to stop it");
    wait(&mut app, 500);
    assert_eq!(answers(&app.library), before);
    app.library.measure_sharpness(true);
    assert_eq!(measured(&mut app).len(), COUNT);
}

#[test]
fn another_folder_ends_the_work_on_the_one_before() {
    const COUNT: usize = 40;
    let fixture = Fixture::new();
    for name in ["one", "two"] {
        fs::create_dir(fixture.path(name)).unwrap();
    }
    many(&fixture.path("one"), COUNT);
    fixture.write("two/z.jpg", discs(BLUR));
    let recorder = Recorder::new();
    let mut config = fixture.config();
    config.decoder = recorder.decoder();
    let mut app = App::new(config);
    app.library.open(fixture.path("one"), false);
    app.loaded(COUNT);
    app.library.measure_sharpness(true);
    app.until("an answer", |library| (answers(library) > 0).then_some(()));
    app.library.open(fixture.path("two"), false);
    let expected = [("z.jpg".to_owned(), Blurred)];
    assert_eq!(measured(&mut app), expected, "also here, unasked");
    wait(&mut app, 1000);
    // The metadata and the thumbnail of each were asked for before.
    let measured = recorder.requests("/one/") - 2 * COUNT;
    assert!(measured < COUNT, "{measured}");
}

/// Two are sharp, one is blurred, one is not sure.
fn four() -> Fixture {
    let fixture = Fixture::new();
    fixture.write("a.jpg", discs(SHARP));
    fixture.write("b.jpg", discs(BLUR));
    fixture.write("c.jpg", without_focus(SHARP));
    fixture.write("d.jpg", discs(SHARP));
    fixture
}

const fn option(sharpness: Shown) -> (Section, Value) {
    (Section::Sharpness, Value::Sharpness(sharpness))
}

/// The options of the only group.
fn options(window: &Window) -> Vec<String> {
    let boxes = window.harness.query_all_by_role(Role::CheckBox);
    let labels = boxes.filter_map(|node| node.accesskit_node().label());
    let labels = labels.filter(|label| label.ends_with(')') && !label.starts_with("Show "));
    labels.collect()
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_by_label(text).is_some()
}

fn show_group(window: &mut Window) {
    let settings = &mut window.app().settings;
    settings.filter_columns = vec![Section::Sharpness.title().to_owned()];
    settings.folds_more_filters = false;
    settings.folded_filters.clear();
    window.harness.run();
}

const NOTE: &str = "Measured at the focus point. Slight blur can be missed.";

#[test]
fn blurred_photos_can_be_seen_alone_or_left_out() {
    let fixture = four();
    let mut window = fixture.loaded_window(4);
    show_group(&mut window);
    assert!(has(&window, NOTE));
    window.until_text("Sharp (2)");
    window.until_text("Blurred (1)");
    window.harness.run();
    assert_eq!(
        options(&window),
        ["Sharp (2)", "Blurred (1)", "Not sure (1)"]
    );
    window
        .harness
        .get_by_role_and_label(Role::Button, "Sharpness");
    window.click("Blurred (1)");
    assert_eq!(window.shown(), ["b"]);
    window.click("Blurred (1)");
    window.click("Sharp (2)");
    window.click("Not sure (1)");
    assert_eq!(window.shown(), ["a", "c", "d"]);
    assert_eq!(
        options(&window),
        ["Sharp (2)", "Blurred (1)", "Not sure (1)"]
    );
}

/// The window with a decoder that writes down what it is asked.
fn recorded_window(fixture: &Fixture) -> (Window, Recorder) {
    let recorder = Recorder::new();
    let mut config = fixture.window_config();
    config.library.decoder = recorder.decoder();
    // Without a group for it.
    config.settings.filter_columns = vec![Section::Camera.title().to_owned()];
    let mut window = fixture.window_with(config);
    window.until("the photos", |app| {
        app.library.progress() == (4, 4) && app.selection.visible().len() == 4
    });
    (window, recorder)
}

/// Draws frames for a while.
fn rest(window: &mut Window) {
    for _ in 0..20 {
        window.harness.step();
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn at_first_the_group_is_folded_and_nothing_is_measured_until_it_is_opened() {
    let fixture = four();
    let recorder = Recorder::new();
    let mut config = fixture.window_config();
    config.library.decoder = recorder.decoder();
    let mut window = fixture.window_with(config);
    window.until("the photos", |app| {
        app.library.progress() == (4, 4) && app.selection.visible().len() == 4
    });
    let before = recorder.requests(".jpg");
    rest(&mut window);
    assert!(has(&window, "Sharpness") && !has(&window, NOTE));
    assert_eq!(recorder.requests(".jpg"), before);
    window.click("Sharpness");
    window.until_text("Blurred (1)");
    assert!(recorder.requests(".jpg") > before);
}

#[test]
fn only_an_open_group_or_a_check_has_photos_measured() {
    let fixture = four();
    let (mut window, recorder) = recorded_window(&fixture);
    let before = recorder.requests(".jpg");
    window.app().settings.folds_more_filters = false;
    rest(&mut window);
    assert_eq!(recorder.requests(".jpg"), before, "there is no such group");
    // And now the group is there, but the section is closed.
    let settings = &mut window.app().settings;
    settings.folds_more_filters = true;
    settings.filter_columns = vec![Section::Sharpness.title().to_owned()];
    rest(&mut window);
    assert_eq!(recorder.requests(".jpg"), before);
    // Nor is it seen while it is folded, or while the left panel is hidden.
    for is_folded in [true, false] {
        let settings = &mut window.app().settings;
        settings.folds_more_filters = false;
        settings.shows_folders = is_folded;
        settings.folded_filters = match is_folded {
            true => vec![Section::Sharpness.title().to_owned()],
            false => Vec::new(),
        };
        rest(&mut window);
        assert_eq!(recorder.requests(".jpg"), before, "{is_folded}");
    }
    // With a check, it goes on without the section.
    window.filter_by(&[option(Shown::Blurred)]);
    window.until("the photo", |app| app.selection.visible().len() == 1);
    window.until("the others", |app| {
        let photos = app.library.photos().iter();
        photos
            .clone()
            .all(|photo| app.library.sharpness(photo.id).is_some())
    });
    assert_eq!(window.shown(), ["b"]);
    assert_eq!(
        recorder.requests(".jpg"),
        before + 3,
        "one has no focus point"
    );
}

#[test]
fn the_bar_measures_on_while_the_loupe_is_open() {
    let fixture = four();
    let mut window = fixture.loaded_window(4);
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    show_group(&mut window);
    window.until("the answers", |app| answers(&app.library) == 4);
}

#[test]
fn photos_still_to_measure_are_counted_and_hidden_while_a_check_is_on() {
    let fixture = four();
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 4);
    show_group(&mut window);
    window
        .harness
        .get_by_role_and_label(Role::Button, "Sharpness, 4 left");
    // They can be checked before there is any answer.
    assert_eq!(
        options(&window),
        ["Sharp (0)", "Blurred (0)", "Not sure (0)"]
    );
    window.click("Not sure (0)");
    assert!(window.shown().is_empty());
    let message = "No matches yet, 4 photos left to measure";
    assert!(has(&window, message));
    window.app().settings.folds_more_filters = true;
    window.harness.run();
    assert!(has(&window, "Sharpness: Not sure, 4 left to measure"));
    gate.open();
    window.until("the photo", |app| {
        answers(&app.library) == 4 && !app.selection.visible().is_empty()
    });
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run();
    assert_eq!(window.shown(), ["c"]);
    assert!(has(&window, "Sharpness: Not sure"));
}

#[test]
fn a_photo_that_changes_under_a_check_stays_until_the_user_goes_on() {
    let fixture = four();
    let mut window = fixture.loaded_window(4);
    window.filter_by(&[option(Shown::Sharp)]);
    window.until("the answers", |app| {
        answers(&app.library) == 4 && app.selection.visible().len() == 2
    });
    assert_eq!(window.shown(), ["a", "d"]);
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["a"]);
    let id = window.id("a");
    fixture.write("a.jpg", discs(BLUR));
    // Not measured yet, and then blurred, it is still what the user looks at.
    let start = Instant::now();
    while window.app().library.sharpness(id) != Some(Blurred) {
        assert!(start.elapsed() < Duration::from_secs(60));
        window.harness.step();
        assert_eq!(window.selected(), ["a"]);
        assert_eq!(window.shown(), ["a", "d"]);
    }
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run();
    assert_eq!(window.shown(), ["a", "d"]);
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["d"]);
    assert_eq!(window.shown(), ["d"]);
}

#[test]
fn an_answer_brings_photos_and_leaves_the_focus_where_it_is() {
    let fixture = four();
    let mut window = fixture.loaded_window(4);
    window.press(Key::ArrowRight);
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["b"]);
    // Opening the group has the focused photo measured, without a check.
    show_group(&mut window);
    window.until("the answers", |app| answers(&app.library) == 4);
    window.harness.run();
    assert_eq!(window.selected(), ["b"]);
    window.filter_by(&[option(Shown::Blurred)]);
    assert_eq!(window.shown(), ["b"]);
    assert_eq!(window.selected(), ["b"]);
    // Another photo becomes blurred.
    fixture.write("a.jpg", discs(BLUR));
    window.until("the other", |app| app.selection.visible().len() == 2);
    assert_eq!(window.shown(), ["a", "b"]);
    assert_eq!(window.selected(), ["b"]);
}

/// Draws the bar into image files, to look at, as `frames` does.
#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames() {
    let folder = PathBuf::from(std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES"));
    fs::create_dir_all(&folder).unwrap();
    let fixture = Fixture::new();
    let kinds = [discs(SHARP), discs(BLUR), without_focus(SHARP)];
    for number in 0..24usize {
        let kind = [0, 0, 1, 0, 2, 0][number % 6];
        fixture.write(&format!("photo_{number:02}.jpg"), &kinds[kind]);
    }
    let save = |window: &mut Window, name: &str| {
        window.harness.run_ok();
        std::thread::sleep(Duration::from_millis(400));
        window.harness.run_ok();
        let image = window.harness.render().unwrap();
        image.save(folder.join(format!("{name}.png"))).unwrap();
    };
    for (size, scale, name) in [
        ((900.0, 600.0), 1.0, "900-1x"),
        ((900.0, 600.0), 2.0, "900-2x"),
        ((1440.0, 900.0), 1.0, "1440-1x"),
        ((1440.0, 900.0), 2.0, "1440-2x"),
    ] {
        let _ = fs::remove_file(fixture.settings_file());
        let gate = Gate::new();
        let mut config = fixture.window_config();
        config.library.decoder = gate.decoder();
        config.settings.folds_more_filters = false;
        let mut window = Window::new(config, size.into(), scale);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the list", |app| app.selection.visible().len() == 24);
        save(&mut window, &format!("sharpness-1-to-measure-{name}"));
        window.filter_by(&[option(Shown::Blurred)]);
        window.app().settings.folds_more_filters = true;
        save(&mut window, &format!("sharpness-2-no-matches-yet-{name}"));
        window.app().settings.folds_more_filters = false;
        gate.open();
        window.until("the answers", |app| answers(&app.library) == 24);
        save(&mut window, &format!("sharpness-3-blurred-{name}"));
        window.filter_by(&[option(Shown::Sharp), option(Shown::NotSure)]);
        save(&mut window, &format!("sharpness-4-left-out-{name}"));
        window.app().settings.folds_more_filters = true;
        save(&mut window, &format!("sharpness-5-closed-{name}"));
    }
}
