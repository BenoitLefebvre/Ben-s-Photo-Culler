//! Cameras whose clocks differ, in the window.

mod support;
#[path = "support/window.rs"]
mod window;

use std::collections::BTreeMap;

use culler_app::app::CullerApp;
use culler_core::{Section, SortKey, Value};
use eframe::egui::accesskit::Role;
use eframe::egui::{Event, Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};
use support::exif::Exif;
use support::*;
use window::{CMD, Window};

const CANON: &str = "Canon EOS R5";
const FUJIFILM: &str = "X-T5";
const SAME: &str = "Taken at the same moment…";
const CLOCKS: &str = "Camera clocks…";
const QUESTION: &str = "Which camera shows the right time?";
const DAY: i64 = 86_400;
/// 2024-02-03 04:00:00, when `Exif` begins.
const START: i64 = 1_706_932_800;

/// The clock of the Canon, so many seconds after `START`.
fn canon(seconds: u32) -> Exif {
    Exif::at(seconds * 1000).model(CANON).serial("0815")
}

fn fujifilm(seconds: u32) -> Exif {
    Exif::at(seconds * 1000).model(FUJIFILM).serial("4711")
}

fn photo(fixture: &Fixture, name: &str, color: [u8; 3], exif: &Exif) -> PathBuf {
    let image = RgbImage::from_pixel(60, 40, Rgb(color));
    let path = fixture.path(&format!("{name}.jpg"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, jpeg(&image, Some(exif.bytes()))).unwrap();
    path
}

/// An event with two cameras. The clock of the Fujifilm is 80 seconds behind.
/// Really, the photos were taken in the order c1 and f1 at the same moment, f2,
/// c2, f3, c3.
fn event() -> Fixture {
    let fixture = Fixture::new();
    for (name, seconds) in [("c1", 100), ("c2", 110), ("c3", 120)] {
        photo(&fixture, name, RED, &canon(seconds));
    }
    for (name, seconds) in [("f1", 20), ("f2", 25), ("f3", 35)] {
        photo(&fixture, name, BLUE, &fujifilm(seconds));
    }
    fixture
}

const WRONG: [&str; 6] = ["f1", "f2", "f3", "c1", "c2", "c3"];
const RIGHT: [&str; 6] = ["c1", "f1", "f2", "c2", "f3", "c3"];

fn all_read(app: &CullerApp, count: usize) -> bool {
    app.library.progress() == (count, count)
        && (app.library.photos().iter()).all(|photo| app.library.is_read(photo.id))
}

#[track_caller]
fn settle(window: &mut Window, count: usize) {
    window.until("the photos", |app| all_read(app, count));
    std::thread::sleep(Duration::from_millis(400));
    window.harness.run_ok();
}

#[track_caller]
fn loaded(fixture: &Fixture, count: usize) -> Window {
    let mut window = fixture.window();
    settle(&mut window, count);
    window
}

/// Chooses an entry of the sort menu.
#[track_caller]
fn choose(window: &mut Window, entry: &str) {
    window.harness.run_steps(30);
    window.harness.get_by_role(Role::ComboBox).click();
    window.harness.run();
    window.click(entry);
}

#[track_caller]
fn select(window: &mut Window, names: &[&str]) {
    let mut modifiers = Modifiers::NONE;
    for name in names {
        window.click_cell(&format!("{name}.jpg"), modifiers);
        modifiers = CMD;
    }
    let mut expected: Vec<_> = names.to_vec();
    expected.sort();
    let mut selected = window.selected();
    selected.sort();
    assert_eq!(selected, expected);
}

/// The time that the app takes for right, in seconds after `START`.
#[track_caller]
fn time(window: &mut Window, name: &str) -> i64 {
    let id = window.id(name);
    window.app().photo(id).unwrap().captured.unwrap() - START
}

/// The field for a part of the correction, of the camera at this place.
#[track_caller]
fn type_part(window: &mut Window, camera: usize, suffix: &str, text: &str) {
    window.harness.run_steps(30);
    let is_it = |node: &egui_kittest::Node| {
        let label = node.accesskit_node().label();
        label.is_some_and(|label| label == suffix)
    };
    let fields = window.harness.get_all_by_role(Role::SpinButton);
    let field = fields.filter(is_it).nth(camera).unwrap();
    field.click();
    window.harness.run();
    window.harness.event(Event::Text(text.into()));
    window.harness.run();
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_all_by_label_contains(text).count() > 0
}

/// Corrects the camera at this place by hand, by so many seconds.
#[track_caller]
fn correct(window: &mut Window, camera: usize, seconds: &str) {
    choose(window, CLOCKS);
    type_part(window, camera, "s", seconds);
    window.click("Apply");
    assert!(!has(window, "Camera clocks"), "the window has closed");
}

/// Every file with what is in it, and when it was changed.
fn files(folder: &Path) -> BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)> {
    let mut all = BTreeMap::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            all.extend(files(&path));
        } else {
            let changed = fs::metadata(&path).unwrap().modified().unwrap();
            all.insert(path.clone(), (fs::read(&path).unwrap(), changed));
        }
    }
    all
}

#[test]
fn two_photos_of_one_moment_put_two_cameras_in_order() {
    let fixture = event();
    let before = files(fixture.folder.path());
    let mut window = loaded(&fixture, 6);
    assert_eq!(window.shown(), WRONG);
    select(&mut window, &["f1", "c1"]);
    choose(&mut window, SAME);
    window.harness.get_by_label(QUESTION);
    assert!(has(&window, "Their times are 1 min 20 s apart."));
    // Nothing changes before it is said which one is right.
    window.click("The Canon EOS R5 is right");
    let says = "The clock of the X-T5 was 1 min 20 s behind. 3 photos get a later time.";
    assert!(has(&window, says));
    assert_eq!(window.shown(), WRONG);
    window.click("Correct the X-T5");
    assert!(!has(&window, QUESTION));

    // The Fujifilm is 80 seconds behind, so its photos get 80 seconds more.
    assert_eq!(window.shown(), RIGHT);
    assert_eq!(time(&mut window, "f1"), 100);
    assert_eq!(time(&mut window, "f3"), 115);
    assert_eq!(time(&mut window, "c1"), 100, "the other camera stays");
    let id = window.id("f1");
    let own = window.app().library.reading(id).unwrap().own;
    assert_eq!(own, Some(START + 20));
    let mut selected = window.selected();
    selected.sort();
    assert_eq!(selected, ["c1", "f1"]);
    let focused = window.app().selection.focused();
    assert_eq!(focused, Some(window.id("c1")));
    assert!(has(
        &window,
        "The clock of the X-T5 is corrected by +1 min 20 s."
    ));
    drop(window);
    assert_eq!(files(fixture.folder.path()), before, "no file has changed");
}

#[test]
fn either_camera_can_be_the_right_one() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    select(&mut window, &["f1", "c1"]);
    choose(&mut window, SAME);
    window.click("The Canon EOS R5 is right");
    window.click("The X-T5 is right");
    let says = "The clock of the Canon EOS R5 was 1 min 20 s ahead. 3 photos get an earlier time.";
    assert!(has(&window, says));
    window.click("Correct the Canon EOS R5");
    assert_eq!(window.shown(), RIGHT);
    assert_eq!(time(&mut window, "c1"), 20);
    assert_eq!(time(&mut window, "f1"), 20);
    // Asked again, there is nothing left to correct.
    choose(&mut window, SAME);
    window.click("The X-T5 is right");
    assert!(has(&window, "Both clocks agree already."));
    window.click("Correct the Canon EOS R5");
    window.harness.get_by_label(QUESTION);
}

#[test]
fn a_second_match_replaces_the_first_correction() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    // The wrong pair: f2 was not taken with c1 but 5 seconds later.
    for (pair, expected) in [(["f2", "c1"], 95), (["f1", "c1"], 100)] {
        select(&mut window, &pair);
        choose(&mut window, SAME);
        window.click("The Canon EOS R5 is right");
        window.click("Correct the X-T5");
        assert_eq!(time(&mut window, "f1"), expected);
    }
    assert_eq!(window.shown(), RIGHT);
}

#[test]
fn photos_that_tell_nothing_are_refused_with_the_reason() {
    let fixture = event();
    fixture.photo("nothing.jpg", RED);
    photo(&fixture, "p1", RED, &Exif::at(0).model("Phone"));
    photo(&fixture, "p2", RED, &Exif::at(9000).model("Phone"));
    let mut window = loaded(&fixture, 9);
    for (names, reason) in [
        (&["f1"][..], "Select two photos of the same moment first"),
        (&["f1", "f2", "c1"], "Select two photos of the same moment"),
        (&["f1", "f2"], "Both photos are from the same X-T5."),
        (&["p1", "p2"], "they do not say whether from the same one"),
        (
            &["f1", "nothing"],
            "“nothing.jpg” does not say which camera",
        ),
    ] {
        select(&mut window, names);
        choose(&mut window, SAME);
        assert!(has(&window, reason), "{reason}");
        assert!(!has(&window, QUESTION));
    }
}

#[test]
fn a_correction_by_hand_lasts_in_its_folder_and_those_inside() {
    let fixture = Fixture::new();
    for folder in ["wedding", "wedding/evening", "other"] {
        photo(&fixture, &format!("{folder}/f"), BLUE, &fujifilm(20));
        photo(&fixture, &format!("{folder}/c"), RED, &canon(90));
    }
    let open = |window: &mut Window, folder: &str| {
        let folder = fixture.path(folder);
        window.app().open(folder);
        settle(window, 2);
    };
    let mut window = fixture.window();
    open(&mut window, "wedding");
    // The X-T5 comes after the Canon. 80 seconds are as good as 1 minute and 20.
    correct(&mut window, 1, "80");
    assert_eq!(window.shown(), ["c", "f"]);
    assert_eq!(time(&mut window, "f"), 100);
    open(&mut window, "wedding/evening");
    assert_eq!(time(&mut window, "f"), 100);
    open(&mut window, "other");
    assert_eq!(time(&mut window, "f"), 20);
    // The app ends.
    let app = window.app();
    app.library.shutdown();
    drop(window);

    let mut window = fixture.window();
    open(&mut window, "wedding/evening");
    assert_eq!(window.shown(), ["c", "f"]);
    assert_eq!(time(&mut window, "f"), 100);
    // Here the clock was set right.
    choose(&mut window, CLOCKS);
    assert!(has(&window, "Corrected in “wedding”."));
    assert!(has(
        &window,
        "3 Feb 2024, 04:01:40 instead of 3 Feb 2024, 04:00:20"
    ));
    window.harness.run_steps(30);
    let resets = window.harness.get_all_by_label("Reset");
    resets.last().unwrap().click();
    window.harness.run();
    window.click("Apply");
    assert_eq!(time(&mut window, "f"), 20);
    open(&mut window, "wedding");
    assert_eq!(time(&mut window, "f"), 100);
}

#[test]
fn the_nearest_folder_counts_when_subfolders_are_shown_too() {
    let fixture = Fixture::new();
    photo(&fixture, "day/f1", BLUE, &fujifilm(20));
    photo(&fixture, "evening/f2", BLUE, &fujifilm(30));
    photo(&fixture, "evening/c2", RED, &canon(35));
    let mut window = fixture.window();
    window.app().open(fixture.path("evening"));
    settle(&mut window, 2);
    correct(&mut window, 1, "5");
    window.app().settings.include_subfolders = true;
    window.app().open(fixture.folder.path().to_owned());
    settle(&mut window, 3);
    assert_eq!(time(&mut window, "f1"), 20);
    assert_eq!(time(&mut window, "f2"), 35);
    correct(&mut window, 1, "80");
    assert_eq!(time(&mut window, "f1"), 100);
    assert_eq!(time(&mut window, "f2"), 35);
    choose(&mut window, CLOCKS);
    assert!(has(
        &window,
        "Not for 1 photo in “evening”, which has its own: +5 s."
    ));
    window.press(Key::Escape);
    // Two photos of one moment correct the folder that counts for them.
    select(&mut window, &["f2", "c2"]);
    photo(&fixture, "evening/c2", RED, &canon(47));
    window.until("the changed photo", |app| {
        let mut photos = app.library.photos().iter();
        photos.any(|photo| photo.captured == Some(START + 47))
    });
    settle(&mut window, 3);
    choose(&mut window, SAME);
    window.click("The Canon EOS R5 is right");
    window.click("Correct the X-T5");
    assert_eq!(time(&mut window, "f1"), 100);
    assert_eq!(time(&mut window, "f2"), 47);
}

#[test]
fn undo_takes_back_ratings_and_corrections_in_the_order_they_were_made() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    select(&mut window, &["f2"]);
    window.press(Key::Num3);
    correct(&mut window, 1, "80");
    window.press(Key::Num4);
    assert_eq!(window.rating("f2"), Some(Rating::Stars(4)));
    window.press_with(CMD, Key::Z);
    assert_eq!(window.rating("f2"), Some(Rating::Stars(3)));
    assert_eq!(window.shown(), RIGHT);
    window.press_with(CMD, Key::Z);
    assert_eq!(window.shown(), WRONG);
    assert_eq!(time(&mut window, "f2"), 25);
    assert_eq!(window.rating("f2"), Some(Rating::Stars(3)));
    assert_eq!(window.selected(), ["f2"]);
    assert!(has(
        &window,
        "Undone: the clock of the X-T5 is not corrected now."
    ));
    window.press_with(CMD | Modifiers::SHIFT, Key::Z);
    assert_eq!(window.shown(), RIGHT);
    assert!(has(
        &window,
        "Redone: the clock of the X-T5 is corrected by +1 min 20 s."
    ));
    window.press_with(CMD, Key::Z);
    window.press_with(CMD, Key::Z);
    assert_eq!(
        window.rating("f2").unwrap_or(Rating::Stars(0)),
        Rating::Stars(0)
    );
    // What was undone is not remembered either.
    drop(window);
    let mut window = loaded(&fixture, 6);
    assert_eq!(window.shown(), WRONG);
}

#[test]
fn photos_read_later_are_corrected_once() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    correct(&mut window, 1, "80");
    // A new one, and one that is read again because its file has changed.
    photo(&fixture, "f4", BLUE, &fujifilm(37));
    photo(&fixture, "f2", BLUE, &fujifilm(26));
    window.until("both photos", |app| {
        let time = |name: &str| {
            let mut photos = app.library.photos().iter();
            let photo = photos.find(|photo| photo.primary.ends_with(name))?;
            Some(photo.captured? - START)
        };
        time("f4.jpg") == Some(117) && time("f2.jpg") == Some(106)
    });
    settle(&mut window, 7);
    // Again, without any change to the time.
    for _ in 0..2 {
        photo(&fixture, "f2", RED, &fujifilm(26));
        std::thread::sleep(Duration::from_millis(50));
        window.app().library.refocused();
        settle(&mut window, 7);
    }
    assert_eq!(time(&mut window, "f2"), 106);
    assert_eq!(time(&mut window, "f1"), 100);
    assert_eq!(window.shown(), ["c1", "f1", "f2", "c2", "f3", "f4", "c3"]);
}

#[test]
fn a_rating_does_not_change_the_corrected_time() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    correct(&mut window, 1, "80");
    select(&mut window, &["f2"]);
    for key in [Key::Num3, Key::Num6, Key::Num1] {
        window.press(key);
    }
    let sidecar = fixture.path("f2.xmp");
    window.until("the sidecar", |app| {
        app.library.pending_saves() == 0 && rating_in(&sidecar) == Some(Rating::Stars(1))
    });
    assert_eq!(time(&mut window, "f2"), 105);
    let text = fs::read_to_string(&sidecar).unwrap();
    assert!(!text.contains("DateTime"), "{text}");
}

#[test]
fn the_filter_by_capture_date_goes_by_the_corrected_time() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    choose(&mut window, CLOCKS);
    // Five hours earlier than 4 o'clock is the day before.
    window.click("Make the photos of the X-T5 earlier");
    type_part(&mut window, 1, "h", "5");
    window.click("Apply");
    let day = (START - 5 * 3600).div_euclid(DAY);
    window.filter_by(&[(Section::DateCreated, Value::Day(day))]);
    assert_eq!(window.shown(), ["f1", "f2", "f3"]);
    window.filter_by(&[(Section::DateCreated, Value::Day(day + 1))]);
    assert_eq!(window.shown(), ["c1", "c2", "c3"]);
    window.press_with(CMD, Key::Z);
    assert_eq!(window.shown(), WRONG);
}

#[test]
fn bursts_stay_together_and_move_with_their_camera() {
    let fixture = Fixture::new();
    let burst = |millis: u32| Exif::at(millis).model(FUJIFILM).serial("4711");
    for (name, millis) in [("f1", 20_100), ("f2", 20_400), ("f3", 20_700)] {
        photo(&fixture, name, BLUE, &burst(millis));
    }
    photo(&fixture, "c1", RED, &canon(99));
    photo(&fixture, "c2", RED, &canon(101));
    let mut window = loaded(&fixture, 5);
    assert_eq!(window.shown(), ["f1", "c1", "c2"]);
    correct(&mut window, 1, "80");
    assert_eq!(window.shown(), ["c1", "f1", "c2"]);
    assert!(has(&window, "f1.jpg, closed stack of 3 photos"));
    let id = window.id("f2");
    let nanos = window.app().photo(id).unwrap().captured_nanos;
    assert_eq!(nanos, Some(400_000_000), "the fraction is kept");
}

#[test]
fn no_key_reaches_the_photos_while_a_window_is_open() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    select(&mut window, &["f1", "c1"]);
    for entry in [CLOCKS, SAME] {
        choose(&mut window, entry);
        // Also in the very first frame.
        for key in [Key::Num5, Key::X, Key::Num6, Key::ArrowRight, Key::Space] {
            window.press(key);
        }
        window.press_with(CMD, Key::A);
        window.press_with(CMD, Key::Z);
        for name in WRONG {
            let id = window.id(name);
            let xmp = &window.app().photo(id).unwrap().xmp;
            assert_eq!((xmp.rating, &xmp.label), (None, &None), "{name}");
        }
        window.press(Key::Escape);
        assert!(!has(&window, QUESTION) && !has(&window, "Camera clocks"));
        let mut selected = window.selected();
        selected.sort();
        assert_eq!(selected, ["c1", "f1"]);
    }
    window.press(Key::Num5);
    assert_eq!(window.rating("f1"), Some(Rating::Stars(5)));
}

#[test]
fn nothing_typed_counts_before_it_is_applied() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    choose(&mut window, CLOCKS);
    type_part(&mut window, 1, "s", "80");
    assert_eq!(window.shown(), WRONG);
    // The first one takes back the number, or leaves the field.
    window.press(Key::Escape);
    assert!(has(&window, "Camera clocks"));
    window.press(Key::Escape);
    assert!(!has(&window, "Camera clocks"));
    assert_eq!(window.shown(), WRONG);
    choose(&mut window, CLOCKS);
    type_part(&mut window, 1, "min", "90");
    window.click("Cancel");
    assert_eq!(window.shown(), WRONG);
    assert_eq!(time(&mut window, "f1"), 20);
}

#[test]
fn cameras_of_one_model_are_told_apart_without_their_serial_numbers() {
    let fixture = Fixture::new();
    photo(&fixture, "a1", RED, &canon(0));
    photo(&fixture, "a2", RED, &canon(10));
    let second = |seconds: u32| Exif::at(seconds * 1000).model(CANON).serial("0816");
    photo(&fixture, "b1", BLUE, &second(100));
    let phone = Exif::at(5000).model("Phone");
    photo(&fixture, "p1", BLUE, &phone);
    fixture.photo("x.jpg", RED);
    let mut window = loaded(&fixture, 5);
    choose(&mut window, CLOCKS);
    window.harness.get_by_label("Canon EOS R5, body 1");
    window.harness.get_by_label("Canon EOS R5, body 2");
    window.harness.get_by_label("Phone");
    let warning = "If you used two of this model, both are corrected.";
    assert_eq!(
        window.harness.query_all_by_label_contains(warning).count(),
        1
    );
    window
        .harness
        .get_by_label_contains("1 photo without a time or a camera");
    assert!(!has(&window, "0815") && !has(&window, "0816"));
    type_part(&mut window, 1, "s", "7");
    window.click("Apply");
    assert_eq!(time(&mut window, "b1"), 107);
    assert_eq!(time(&mut window, "a1"), 0);
    assert_eq!(time(&mut window, "p1"), 5);
}

#[test]
fn the_details_show_both_times() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    correct(&mut window, 1, "80");
    select(&mut window, &["c1"]);
    window.harness.get_by_label("3 Feb 2024, 04:01:40");
    assert!(!has(&window, "Camera's clock"));
    select(&mut window, &["f1"]);
    window
        .harness
        .get_by_label("3 Feb 2024, 04:01:40 (corrected)");
    window.harness.get_by_label("Camera's clock");
    window.harness.get_by_label("3 Feb 2024, 04:00:20");
}

#[test]
fn a_photo_that_goes_away_ends_the_question() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    select(&mut window, &["f1", "c1"]);
    choose(&mut window, SAME);
    window.click("The Canon EOS R5 is right");
    fs::remove_file(fixture.path("c1.jpg")).unwrap();
    window.until("the end", |app| app.library.photos().len() == 5);
    window.harness.run();
    assert!(!has(&window, QUESTION));
    assert_eq!(time(&mut window, "f1"), 20);
}

#[test]
fn the_order_by_name_stays_when_a_clock_is_corrected() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    window.app().sort.key = SortKey::Name;
    window.app().set_filter(Default::default());
    window.harness.run();
    correct(&mut window, 1, "80");
    assert_eq!(window.shown(), ["c1", "c2", "c3", "f1", "f2", "f3"]);
    choose(&mut window, "Capture time");
    assert_eq!(window.shown(), RIGHT);
}

/// `cargo test --release -p culler-app --test clocks -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn time_of_a_change_with_6000_photos() {
    let fixture = Fixture::new();
    let image = RgbImage::from_pixel(6, 4, Rgb(RED));
    for number in 0..6000_u32 {
        let exif = match number % 2 {
            0 => canon(number / 2),
            _ => fujifilm(number / 2),
        };
        let path = fixture.path(&format!("{number:05}.jpg"));
        fs::write(path, jpeg(&image, Some(exif.bytes()))).unwrap();
    }
    let mut window = loaded(&fixture, 6000);
    let mut times = Vec::new();
    for seconds in ["80", "81", "82", "83", "84"] {
        choose(&mut window, CLOCKS);
        type_part(&mut window, 1, "s", seconds);
        window.harness.run_steps(30);
        window.harness.get_by_label("Apply").click();
        let start = Instant::now();
        window.harness.step();
        times.push(start.elapsed());
    }
    let start = Instant::now();
    window.harness.step();
    println!(
        "the frame of a change: {times:?}, a usual frame: {:?}",
        start.elapsed()
    );
}

/// A stage with a singer: the Canon's pictures are warm and wide, those of the
/// Fujifilm cooler and closer.
fn scene(number: u32, is_close: bool) -> RgbImage {
    let (width, height) = if is_close { (800, 1200) } else { (1200, 800) };
    let (w, h) = (width as f32, height as f32);
    let size = if is_close { 0.30 } else { 0.13 } * h;
    let at = (w * (0.35 + 0.05 * (number % 7) as f32), h * 0.45);
    RgbImage::from_fn(width, height, |x, y| {
        let (x, y) = (x as f32, y as f32);
        let light = (1.0 - ((x - at.0) / w).abs() * 1.6).max(0.1);
        let glow = |base: f32| (base * light * (1.0 - 0.5 * y / h)) as u8;
        let from = |cx: f32, cy: f32| ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
        let is_head = from(at.0, at.1) < size * 0.4;
        let is_body = y > at.1 + size * 0.45 && (x - at.0).abs() < size * 0.55;
        let is_floor = y > h * 0.86;
        match (is_head, is_body, is_floor) {
            (true, ..) => Rgb([214, 168, 140]),
            (_, true, _) => Rgb([150, 34, 60]),
            (.., true) => Rgb([glow(150.0), glow(110.0), glow(90.0)]),
            _ if is_close => Rgb([glow(90.0), glow(120.0), glow(210.0)]),
            _ => Rgb([glow(220.0), glow(140.0), glow(80.0)]),
        }
    })
}

/// A concert in the evening, with photos of two cameras at two bodies each.
fn concert() -> Fixture {
    let fixture = Fixture::new();
    let take = |name: String, number: u32, is_close: bool, exif: &Exif| {
        let bytes = jpeg(&scene(number, is_close), Some(exif.bytes()));
        fixture.write(&format!("{name}.jpg"), bytes);
    };
    for number in 0..14 {
        let seconds = 300 + number * 7;
        take(
            format!("IMG_{:04}", 2100 + number),
            number,
            false,
            &canon(seconds),
        );
        let seconds = 300 + number * 7 + 3 * (number % 2) - 80;
        take(
            format!("DSCF{:04}", 510 + number),
            number,
            true,
            &fujifilm(seconds),
        );
    }
    fixture
}

/// `CULLER_FRAMES=<new folder> cargo test -p culler-app --test clocks frames -- --ignored`
#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames() {
    let folder = PathBuf::from(std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES"));
    fs::create_dir_all(&folder).unwrap();
    for (size, scale, name) in [
        ((900.0, 600.0), 1.0, "900-1x"),
        ((900.0, 600.0), 2.0, "900-2x"),
        ((1440.0, 900.0), 1.0, "1440-1x"),
        ((1440.0, 900.0), 2.0, "1440-2x"),
    ] {
        let save = |window: &mut Window, what: &str| {
            // Until the pictures are there.
            for _ in 0..4 {
                std::thread::sleep(Duration::from_millis(300));
                window.harness.run_ok();
            }
            let image = window.harness.render().unwrap();
            image
                .save(folder.join(format!("{what}-{name}.png")))
                .unwrap();
        };
        let fixture = concert();
        let mut window = Window::new(fixture.window_config(), size.into(), scale);
        window.app().open(fixture.folder.path().to_owned());
        settle(&mut window, 28);
        window.app().settings.thumbnail_size = 130.0;
        select(&mut window, &["DSCF0510"]);
        let both = [window.id("DSCF0512"), window.id("IMG_2102")];
        window.app().selection.click(both[0]);
        window.app().selection.toggle(both[1]);
        window.harness.run();
        window.harness.get_by_role(Role::ComboBox).click();
        window.harness.run();
        save(&mut window, "1-menu");
        window.click(SAME);
        save(&mut window, "2-question");
        window.click("The Canon EOS R5 is right");
        save(&mut window, "3-answer");
        window.click("Correct the X-T5");
        save(&mut window, "4-corrected");
        window.app().selection.click(both[0]);
        save(&mut window, "7-details");
        let other = Exif::at(290_000).model(CANON).serial("0816");
        fixture.write("IMG_9001.jpg", jpeg(&scene(3, false), Some(other.bytes())));
        let phone = Exif::at(310_000).model("Phone 12");
        fixture.write("P1.jpg", jpeg(&scene(5, true), Some(phone.bytes())));
        fixture.photo("scan.jpg", RED);
        settle(&mut window, 31);
        choose(&mut window, CLOCKS);
        save(&mut window, "5-cameras");
        let count = window.harness.get_all_by_role(Role::SpinButton).count();
        type_part(&mut window, count / 4 - 1, "min", "90");
        save(&mut window, "6-typed");
    }
}
