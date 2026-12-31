//! Cameras whose clocks differ, in the window.

mod support;
#[path = "support/window.rs"]
mod window;

use std::collections::BTreeMap;

use culler_app::app::{CullerApp, Mode};
use culler_core::{Section, SortKey, Value};
use eframe::egui::accesskit::Role;
use eframe::egui::{Event, Key, Modifiers, Options, PointerButton};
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
    let is_typing = window.harness.ctx.text_edit_focused();
    assert!(is_typing, "the click has reached the field");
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

/// Asks about two photos, and says that the camera called `right` is right.
#[track_caller]
fn compare(window: &mut Window, pair: [&str; 2], right: &str) {
    select(window, &pair);
    choose(window, SAME);
    window.click(&format!("The {right} is right"));
}

#[test]
fn the_question_says_in_which_direction_the_photos_move() {
    let fixture = event();
    // Matched with f1, these give +1 min 19 s, and no correction.
    photo(&fixture, "c0", RED, &canon(99));
    photo(&fixture, "c9", RED, &canon(20));
    let mut window = loaded(&fixture, 8);
    compare(&mut window, ["f1", "c1"], CANON);
    window.click("Correct the X-T5");
    // A better pair: still behind, but by less than the app thought.
    compare(&mut window, ["f1", "c0"], CANON);
    let says = "The clock of the X-T5 was 1 min 19 s behind, not 1 min 20 s behind. \
                3 photos get an earlier time.";
    assert!(has(&window, says));
    window.click("Cancel");
    compare(&mut window, ["f1", "c9"], CANON);
    let says = "The clock of the X-T5 was right, not 1 min 20 s behind. \
                3 photos get an earlier time.";
    assert!(has(&window, says));
    window.click("Cancel");
    compare(&mut window, ["f1", "c1"], CANON);
    assert!(has(&window, "Both clocks agree already. Nothing changes."));
    window.click("Cancel");
    window.press_with(CMD, Key::Z);
    // The same for a clock that is ahead.
    compare(&mut window, ["f1", "c1"], FUJIFILM);
    window.click("Correct the Canon EOS R5");
    compare(&mut window, ["f1", "c0"], FUJIFILM);
    let says = "The clock of the Canon EOS R5 was 1 min 19 s ahead, not 1 min 20 s ahead. \
                5 photos get a later time.";
    assert!(has(&window, says));
    window.click("Correct the Canon EOS R5");
    assert_eq!(time(&mut window, "c0"), 20);
}

#[test]
fn a_correction_of_more_than_a_century_is_limited_and_says_so() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    let reason = "A clock can be corrected by at most 100 years, so that is what counts.";
    choose(&mut window, CLOCKS);
    type_part(&mut window, 1, "s", "100000");
    assert!(!has(&window, reason));
    window.click("Apply");
    assert_eq!(time(&mut window, "f1"), 100_020, "all of it counts");
    for (suffix, text) in [("d", "40000"), ("h", "99999999")] {
        choose(&mut window, CLOCKS);
        type_part(&mut window, 1, suffix, text);
        assert!(has(&window, reason), "{text} {suffix}");
        // Once the field is left, it shows what counts, and still says why.
        window.click("Make the photos of the X-T5 earlier");
        assert!(has(&window, reason));
        window.click("Apply");
        assert_eq!(time(&mut window, "f1"), 20 - 36_525 * DAY);
        window.press_with(CMD, Key::Z);
    }
    choose(&mut window, CLOCKS);
    type_part(&mut window, 1, "d", "40000");
    window.press(Key::Enter);
    assert!(has(&window, reason));
    type_part(&mut window, 1, "d", "3");
    assert!(!has(&window, reason));
    window.press(Key::Enter);
    window.click("Apply");
    assert_eq!(time(&mut window, "f1"), 20 + 3 * DAY);
}

#[test]
fn redo_of_several_cameras_says_what_it_did() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    choose(&mut window, CLOCKS);
    type_part(&mut window, 0, "s", "5");
    type_part(&mut window, 1, "s", "85");
    window.click("Apply");
    assert_eq!(window.shown(), RIGHT);
    window.press_with(CMD, Key::Z);
    assert_eq!(window.shown(), WRONG);
    assert!(has(
        &window,
        "Undone: the clocks of 2 cameras are as they were before."
    ));
    window.press_with(CMD | Modifiers::SHIFT, Key::Z);
    assert_eq!(window.shown(), RIGHT);
    assert_eq!(
        (time(&mut window, "c1"), time(&mut window, "f1")),
        (105, 105)
    );
    assert!(has(
        &window,
        "Redone: the clocks of 2 cameras are changed again."
    ));
}

#[test]
fn photos_of_one_time_are_foreseen_in_the_order_they_get() {
    let fixture = Fixture::new();
    photo(&fixture, "IMG_9", BLUE, &fujifilm(20));
    photo(&fixture, "IMG_10", RED, &canon(100));
    let mut window = loaded(&fixture, 2);
    compare(&mut window, ["IMG_9", "IMG_10"], CANON);
    let mut names = Vec::new();
    for name in [CANON, FUJIFILM] {
        let label = window.harness.get_by_role_and_label(Role::Label, name);
        names.push((label.rect().left(), name));
    }
    names.sort_by(|a, b| a.0.total_cmp(&b.0));
    let names: Vec<_> = names.iter().map(|(_, name)| *name).collect();
    window.click("Correct the X-T5");
    assert_eq!(window.shown(), ["IMG_9", "IMG_10"]);
    assert_eq!(names, [FUJIFILM, CANON]);
}

#[test]
fn a_photo_with_a_camera_but_no_time_stays_as_it_is() {
    let fixture = event();
    photo(&fixture, "f0", BLUE, &fujifilm(0).without_time());
    let mut window = loaded(&fixture, 7);
    compare_refused(
        &mut window,
        ["f0", "c1"],
        "“f0.jpg” does not say when it was taken.",
    );
    choose(&mut window, CLOCKS);
    window
        .harness
        .get_by_label_contains("1 photo without a time or a camera");
    type_part(&mut window, 1, "s", "80");
    window.click("Apply");
    let id = window.id("f0");
    assert_eq!(window.app().photo(id).unwrap().captured, None);
    let mut expected = RIGHT.to_vec();
    expected.push("f0");
    assert_eq!(window.shown(), expected);
}

#[track_caller]
fn compare_refused(window: &mut Window, pair: [&str; 2], reason: &str) {
    select(window, &pair);
    choose(window, SAME);
    assert!(has(window, reason), "{reason}");
    assert!(!has(window, QUESTION));
}

/// A decoder that gets no request about the photo `name` until `folder` has a
/// file "open".
fn stuck_at(name: &str, folder: &Path) -> PathBuf {
    let folder_name = folder.display();
    // A test that failed takes the folder along.
    let script = format!(
        "#!/bin/sh\n\
         perl -e '$| = 1; while (sysread STDIN, $_, 65536) {{\n\
         if (/\\Q{name}\\E/) {{ select undef, undef, undef, 0.02\n\
         while -d \"{folder_name}\" && ! -e \"{folder_name}/open\"; }}\n\
         print; }}' | '{DECODER}'\n"
    );
    let path = folder.join("decoder");
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[test]
fn a_photo_still_being_read_gets_a_correction_made_meanwhile() {
    let fixture = Fixture::new();
    for number in 0..6 {
        photo(
            &fixture,
            &format!("f{number}"),
            BLUE,
            &fujifilm(20 + number),
        );
    }
    photo(&fixture, "z", RED, &canon(105));
    let decoder = tempfile::tempdir().unwrap();
    let mut config = fixture.window_config();
    config.library.decoder = stuck_at("f5.jpg", decoder.path());
    let mut window = fixture.window_with(config);
    let unread = |app: &CullerApp| {
        let photos = app.library.photos().iter();
        let unread = photos.filter(|photo| !app.library.is_read(photo.id));
        unread.map(|photo| photo.id).collect::<Vec<_>>()
    };
    window.until("all but one", |app| {
        app.library.photos().len() == 7 && unread(app).len() == 1
    });
    let last = window.id("f5");
    assert_eq!(unread(window.app()), [last]);
    // The grid is sorted again a moment later. A click must not go to where a
    // photo was before that.
    window.until("the order", |app| {
        app.selection.visible().last() == Some(&last)
    });
    select(&mut window, &["f4", "z"]);
    choose(&mut window, SAME);
    assert!(has(&window, "Still reading 1 photo."));
    window.click("The Canon EOS R5 is right");
    assert!(has(&window, "5 photos get a later time."));
    assert!(has(&window, "Still reading 1 photo, which may change too."));
    window.click("Correct the X-T5");
    assert_eq!(unread(window.app()), [last]);
    fs::write(decoder.path().join("open"), "").unwrap();
    settle(&mut window, 7);
    // f4 was taken 24 seconds after the hour, and gets the time of z.
    for number in 0..6 {
        let name = format!("f{number}");
        assert_eq!(time(&mut window, &name), 101 + i64::from(number));
    }
    assert_eq!(time(&mut window, "z"), 105);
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
    assert!(has(
        &window,
        "This counts for “evening” and the folders in it."
    ));
    window.click("Correct the X-T5");
    assert_eq!(time(&mut window, "f1"), 100);
    assert_eq!(time(&mut window, "f2"), 47);
}

/// What the cell of a photo says, which is more than its name if it is rated or
/// in a stack.
#[track_caller]
fn cell(window: &Window, name: &str) -> String {
    let cells = window.harness.get_all_by_role(Role::ListBoxOption);
    let mut labels = cells.filter_map(|cell| cell.accesskit_node().label());
    let label = labels.find(|label| label.starts_with(&format!("{name}.jpg")));
    label.unwrap_or_else(|| panic!("no cell for {name}"))
}

#[track_caller]
fn select_cells(window: &mut Window, names: &[&str]) {
    let mut modifiers = Modifiers::NONE;
    for name in names {
        let cell = cell(window, name);
        window.click_cell(&cell, modifiers);
        modifiers = CMD;
    }
}

/// Opens the menu of a photo.
#[track_caller]
fn menu_of(window: &mut Window, name: &str) {
    window.harness.run_steps(30);
    let label = cell(window, name);
    window.cell(&label).click_secondary();
    window.harness.run();
}

#[test]
fn the_menu_of_a_photo_asks_about_those_highlighted_at_the_click() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    select(&mut window, &["f1", "c1"]);
    menu_of(&mut window, "c1");
    // Something else changes the selection while the menu is open.
    let other = window.id("f2");
    window.app().selection.click(other);
    window.harness.run();
    window.click(SAME);
    assert!(has(&window, QUESTION));
    assert!(has(&window, "Their times are 1 min 20 s apart."));
    window.click("The Canon EOS R5 is right");
    window.click("Correct the X-T5");
    assert_eq!(window.shown(), RIGHT);
    // A photo that is not highlighted is meant alone.
    select(&mut window, &["f1", "c1"]);
    menu_of(&mut window, "c3");
    window.click(SAME);
    assert!(!has(&window, QUESTION));
    assert!(has(&window, "Select two photos of the same moment first"));
    assert_eq!(window.selected(), ["c1", "f1"]);
}

fn rate_file(fixture: &Fixture, name: &str, stars: u8) {
    let xmp = support::sidecar(&format!(r#"xmp:Rating="{stars}""#));
    fixture.write(&format!("{name}.xmp"), xmp);
}

fn at(millis: u32, like: &Exif) -> Exif {
    like.clone().millis(millis)
}

#[test]
fn closed_stacks_count_as_their_top_photos() {
    let fixture = Fixture::new();
    for (name, millis) in [("c1", 100_000), ("c2", 100_200)] {
        photo(&fixture, name, RED, &at(millis, &canon(0)));
    }
    for (name, millis) in [("f1", 20_000), ("f2", 20_300)] {
        photo(&fixture, name, BLUE, &at(millis, &fujifilm(0)));
    }
    rate_file(&fixture, "c2", 3);
    rate_file(&fixture, "f2", 4);
    let mut window = loaded(&fixture, 4);
    assert_eq!(window.shown(), ["f2", "c2"]);
    select_cells(&mut window, &["f2", "c2"]);
    menu_of(&mut window, "f2");
    window.click(SAME);
    assert!(has(&window, QUESTION));
    window.click("The Canon EOS R5 is right");
    // 100.2 less 20.3, and not 100.0 less 20.0.
    assert!(has(
        &window,
        "was 1 min 20 s behind. 2 photos get a later time."
    ));
    window.click("Correct the X-T5");
    assert_eq!(window.shown(), ["c2", "f2"]);
    assert_eq!(window.selected(), ["c2", "f2"]);
    assert_eq!(time(&mut window, "f1"), 100);
}

#[test]
fn a_correction_makes_the_stacks_anew_and_hides_nothing_selected() {
    let fixture = Fixture::new();
    for (name, millis) in [("day/d1", 100_000), ("day/d2", 100_200)] {
        photo(&fixture, name, BLUE, &at(millis, &fujifilm(0)));
    }
    for (name, millis) in [("evening/e1", 20_100), ("evening/e2", 20_300)] {
        photo(&fixture, name, BLUE, &at(millis, &fujifilm(0)));
    }
    photo(&fixture, "evening/c1", RED, &at(100_100, &canon(0)));
    rate_file(&fixture, "day/d2", 5);
    let mut window = fixture.window();
    window.app().open(fixture.path("evening"));
    settle(&mut window, 3);
    correct(&mut window, 1, "79");
    window.app().settings.include_subfolders = true;
    window.app().open(fixture.folder.path().to_owned());
    settle(&mut window, 5);
    assert_eq!(window.shown(), ["e1", "c1", "d2"]);
    select_cells(&mut window, &["e1", "c1"]);
    menu_of(&mut window, "e1");
    window.click(SAME);
    window.click("The Canon EOS R5 is right");
    window.click("Correct the X-T5");
    // One burst now. Its best photo is d2, but e1 is selected.
    assert_eq!(window.shown(), ["c1", "e1"]);
    assert_eq!(window.selected(), ["c1", "e1"]);
    assert!(cell(&window, "e1").contains('4'), "{}", cell(&window, "e1"));
    window.press_with(CMD, Key::Z);
    assert_eq!(window.shown(), ["e1", "c1", "d2"]);
    // With two of them selected, the burst has to be open.
    select_cells(&mut window, &["e1", "d2"]);
    window.press_with(CMD | Modifiers::SHIFT, Key::Z);
    assert_eq!(window.shown(), ["d1", "c1", "e1", "d2", "e2"]);
    assert_eq!(window.selected(), ["e1", "d2"]);
}

#[test]
fn a_correction_counts_for_the_photos_that_are_hidden_too() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    select(&mut window, &["f1", "c1"]);
    window.press(Key::Num4);
    window.filter_by(&[(Section::Ratings, Value::Stars(4))]);
    window.harness.run();
    assert_eq!(window.shown(), ["f1", "c1"]);
    // They no longer pass the filter, but stay in sight.
    window.press(Key::Num3);
    assert_eq!(window.shown(), ["f1", "c1"]);
    choose(&mut window, CLOCKS);
    let hidden = "and the folders in it, also for photos hidden by the filter.";
    assert!(has(&window, hidden));
    window.click("Cancel");
    choose(&mut window, SAME);
    window.click("The Canon EOS R5 is right");
    let says = "3 photos get a later time, 2 of them hidden by the filter.";
    assert!(has(&window, says));
    window.click("Correct the X-T5");
    assert_eq!(window.shown(), ["c1", "f1"]);
    assert_eq!(window.selected(), ["c1", "f1"]);
    assert_eq!(
        (time(&mut window, "f2"), time(&mut window, "f3")),
        (105, 115)
    );
    window.press_with(CMD, Key::Z);
    assert_eq!(window.selected(), ["f1", "c1"]);
    assert_eq!(time(&mut window, "f3"), 35);

    window.filter_by(&[]);
    window.press_with(CMD, Key::F);
    window.harness.event(Event::Text("1".into()));
    window.harness.run();
    assert_eq!(window.shown(), ["f1", "c1"]);
    choose(&mut window, SAME);
    window.click("The Canon EOS R5 is right");
    let says = "3 photos get a later time, 2 of them hidden by the search.";
    assert!(has(&window, says));
    // Neither this key nor the others reach what is behind the question.
    for key in [Key::A, Key::W, Key::G, Key::N, Key::Num5, Key::X] {
        window.press(key);
    }
    window.press_with(CMD, Key::F);
    window.press(Key::Escape);
    assert!(!has(&window, QUESTION));
    assert_eq!(window.shown(), ["f1", "c1"]);
    assert_eq!(window.selected(), ["f1", "c1"]);
    assert_eq!(window.rating("f1"), Some(Rating::Stars(3)));
}

#[test]
fn a_window_does_not_keep_the_height_of_the_one_before() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    let height = |window: &mut Window| {
        choose(window, CLOCKS);
        window.harness.run_steps(30);
        let top = window.harness.get_by_label("Camera clocks").rect().top();
        let bottom = window.harness.get_by_label("Cancel").rect().bottom();
        window.click("Cancel");
        bottom - top
    };
    let before = height(&mut window);
    select(&mut window, &["f1", "c1"]);
    choose(&mut window, SAME);
    window.click("Cancel");
    // The line about the two photos is not higher than the one without them.
    let after = height(&mut window);
    assert!(after <= before + 1.0, "{before}, then {after}");
}

#[test]
fn a_zoomed_photo_has_its_corrected_time_beside_it_in_a_small_window() {
    let fixture = concert();
    let mut window = Window::new(fixture.window_config(), [900.0, 600.0].into(), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    settle(&mut window, 28);
    correct(&mut window, 1, "80");
    let photo = window.id("DSCF0512");
    window.app().selection.click(photo);
    window.press(Key::Space);
    window.press(Key::Z);
    window.harness.run_steps(30);
    let place = |label: &str| window.harness.get_by_label(label).rect();
    let (part, preview) = (place("Zoomed area"), place("Preview"));
    assert!(preview.expand(1.0).contains_rect(part), "{part:?}");
    let time = window.harness.get_by_label_contains("(corrected)").rect();
    assert!(time.top() > preview.bottom() && time.left() > preview.left());
}

/// Presses keys, all in the next frame.
fn at_once(window: &mut Window, keys: &[(Key, Modifiers)]) {
    for &(key, modifiers) in keys {
        for pressed in [true, false] {
            window.harness.input_mut().events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            });
        }
    }
    window.harness.step();
}

#[track_caller]
fn assert_unrated(window: &mut Window) {
    window.harness.run_steps(4);
    for name in WRONG {
        let rating = window.rating(name);
        assert!(matches!(rating, None | Some(Rating::Stars(0))), "{name}");
    }
}

#[test]
fn keys_after_a_move_in_an_order_not_seen_yet_rate_nothing() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    let none = Modifiers::NONE;
    correct(&mut window, 1, "80");
    for (undo, order) in [(CMD, WRONG), (CMD | Modifiers::SHIFT, RIGHT)] {
        select(&mut window, &["f2"]);
        let step = (Key::Z, undo);
        for mark in [Key::Num5, Key::X, Key::Num6] {
            at_once(&mut window, &[step, (Key::ArrowRight, none), (mark, none)]);
            assert_eq!(window.shown(), order);
            assert_unrated(&mut window);
            let id = window.app().selection.focused().unwrap();
            let label = window.app().photo(id).unwrap().xmp.label.clone();
            assert_eq!(label, None);
            // Back again for the next key.
            let back = if undo == CMD {
                CMD | Modifiers::SHIFT
            } else {
                CMD
            };
            window.press_with(back, Key::Z);
            select(&mut window, &["f2"]);
        }
        window.press_with(undo, Key::Z);
    }
    // Without a move, it is the photo that was highlighted all along.
    at_once(&mut window, &[(Key::Z, CMD), (Key::Num5, none)]);
    window.harness.run_steps(4);
    assert_eq!(window.rating("f2"), Some(Rating::Stars(5)));
    // And in an order that was seen, a move and a rating may come together.
    at_once(&mut window, &[(Key::ArrowRight, none), (Key::Num4, none)]);
    window.harness.run_steps(4);
    assert_eq!(window.rating("f3"), Some(Rating::Stars(4)));
}

#[test]
fn nor_do_they_right_after_a_correction_in_its_window() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    compare(&mut window, ["f1", "c1"], CANON);
    window.harness.run_steps(30);
    window.harness.get_by_label("Correct the X-T5").click();
    let mut frames = 0;
    while !window.shown().starts_with(&["c1".into()]) {
        window.harness.step();
        frames += 1;
        assert!(frames < 10);
    }
    let none = Modifiers::NONE;
    at_once(&mut window, &[(Key::ArrowRight, none), (Key::Num5, none)]);
    assert_unrated(&mut window);
}

#[test]
fn the_second_half_of_a_double_click_on_a_button_reaches_no_photo() {
    let fixture = concert();
    let mut window = loaded(&fixture, 28);
    window.app().settings.thumbnail_size = 220.0;
    // Frames of a test are far apart.
    let slowly = |options: &mut Options| options.input_options.max_double_click_delay = 1.0;
    window.harness.ctx.options_mut(slowly);
    window.harness.run_steps(8);
    let both = [window.id("DSCF0512"), window.id("IMG_2102")];
    for button in ["Cancel", "Correct the X-T5"] {
        window.app().selection.click(both[0]);
        window.app().selection.toggle(both[1]);
        choose(&mut window, SAME);
        window.click("The Canon EOS R5 is right");
        window.harness.run_steps(30);
        let at = window.harness.get_by_label(button).rect().center();
        window.harness.hover_at(at);
        window.harness.run_steps(2);
        let click = |window: &mut Window| {
            for pressed in [true, false] {
                window.harness.event(Event::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
            window.harness.run_steps(2);
        };
        click(&mut window);
        assert!(!has(&window, QUESTION));
        click(&mut window);
        window.harness.run_steps(4);
        assert_eq!(window.app().mode, Mode::Grid, "{button}");
        assert_eq!(window.app().selection.ids().len(), 2, "{button}");
        // There is a photo, which a later click reaches.
        window.harness.run_steps(60);
        click(&mut window);
        assert_eq!(window.app().selection.ids().len(), 1, "{button}");
    }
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

/// Keys in one frame, each let go again. `?` comes as on a Canadian French
/// keyboard, where it is on the key for the red label.
fn type_at_once(window: &mut Window, keys: &[Key]) {
    for &key in keys {
        let is_question = key == Key::Questionmark;
        let event = |pressed| Event::Key {
            key,
            physical_key: Some(if is_question { Key::Num6 } else { key }),
            pressed,
            repeat: false,
            modifiers: match is_question {
                true => Modifiers::SHIFT,
                false => Modifiers::NONE,
            },
        };
        let events = &mut window.harness.input_mut().events;
        events.push(event(true));
        if is_question {
            events.push(Event::Text("?".into()));
        }
        events.push(event(false));
    }
    window.harness.step();
}

#[test]
fn no_key_gets_between_the_shortcuts_and_the_windows() {
    const MARKS: [Key; 4] = [Key::Num5, Key::X, Key::Num6, Key::Num9];
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    select(&mut window, &["f1", "c1"]);
    // The whole text, as the button has it too.
    let sheet = "Keyboard shortcuts";
    let has_sheet = |window: &Window| window.harness.query_by_label(sheet).is_some();
    let has_window = |window: &Window| has(window, QUESTION) || has(window, "Camera clocks");
    for entry in [CLOCKS, SAME] {
        // The sheet closes, and marks come in the same frame.
        type_at_once(&mut window, &[Key::Questionmark, Key::Num5, Key::X]);
        window.harness.step();
        assert!(has_sheet(&window));
        type_at_once(&mut window, &[Key::Escape, Key::Num5, Key::X, Key::Num6]);
        assert!(!has_sheet(&window));

        // A window opens. No frame of it lets a key through or opens the sheet.
        window.harness.run_steps(30);
        window.harness.get_by_role(Role::ComboBox).click();
        window.harness.run();
        window.harness.get_by_label(entry).click();
        for _ in 0..6 {
            window.harness.step();
            if has_window(&window) {
                break;
            }
        }
        for _ in 0..4 {
            type_at_once(&mut window, &MARKS);
            type_at_once(&mut window, &[Key::Questionmark]);
        }
        window.harness.run_steps(2);
        assert!(has_window(&window) && !has_sheet(&window), "{entry}");

        // It closes, with more keys in the same frame.
        type_at_once(
            &mut window,
            &[Key::Escape, Key::Questionmark, Key::Num5, Key::Num6],
        );
        window.harness.run_steps(2);
        assert!(!has_window(&window) && !has_sheet(&window), "{entry}");
        for name in WRONG {
            let id = window.id(name);
            let xmp = &window.app().photo(id).unwrap().xmp;
            assert_eq!((xmp.rating, &xmp.label), (None, &None), "{name}");
        }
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

fn median_frame(window: &mut Window) -> Duration {
    let times = (0..101).map(|_| {
        let start = Instant::now();
        window.harness.step();
        start.elapsed()
    });
    let mut times: Vec<_> = times.collect();
    times.sort();
    times[50]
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
    println!("the frame of a change: {times:?}");
    let usual = median_frame(&mut window);
    // Both cameras have a correction now.
    correct(&mut window, 0, "7");
    let pair = [window.id("00000"), window.id("00001")];
    window.app().selection.click(pair[0]);
    window.app().selection.toggle(pair[1]);
    choose(&mut window, SAME);
    window.harness.run_steps(30);
    window
        .harness
        .get_by_label("The Canon EOS R5 is right")
        .click();
    let start = Instant::now();
    window.harness.step();
    println!("the frame of an answer: {:?}", start.elapsed());
    window.harness.run();
    let open = median_frame(&mut window);
    println!("a usual frame: {usual:?}, one of the question: {open:?}");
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
        menu_of(&mut window, "DSCF0512");
        save(&mut window, "10-photo-menu");
        window.press(Key::Escape);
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
        window.press(Key::Space);
        window.press(Key::Z);
        save(&mut window, "13-zoomed");
        let taken = window.harness.get_by_label_contains("(corrected)");
        taken.scroll_to_me();
        window.harness.run_steps(30);
        save(&mut window, "14-zoomed-time");
        window.press(Key::Space);
        window.app().selection.toggle(both[1]);
        window.press(Key::Num4);
        window.filter_by(&[(Section::Ratings, Value::Stars(4))]);
        choose(&mut window, CLOCKS);
        save(&mut window, "11-filtered-cameras");
        window.click("Cancel");
        window.press_with(CMD, Key::Z);
        window.press_with(CMD, Key::Z);
        choose(&mut window, SAME);
        window.click("The Canon EOS R5 is right");
        save(&mut window, "12-filtered");
        window.click("Cancel");
        window.filter_by(&[]);
        correct(&mut window, 1, "80");
        let other = window.id("DSCF0510");
        window.app().selection.click(other);
        window.app().selection.toggle(both[1]);
        choose(&mut window, SAME);
        window.click("The Canon EOS R5 is right");
        save(&mut window, "8-again");
        window.click("Cancel");
        let other = Exif::at(290_000).model(CANON).serial("0816");
        fixture.write("IMG_9001.jpg", jpeg(&scene(3, false), Some(other.bytes())));
        let phone = Exif::at(310_000).model("Phone 12");
        fixture.write("P1.jpg", jpeg(&scene(5, true), Some(phone.bytes())));
        fixture.photo("scan.jpg", RED);
        settle(&mut window, 31);
        choose(&mut window, CLOCKS);
        save(&mut window, "5-cameras");
        let count = window.harness.get_all_by_role(Role::SpinButton).count();
        let fields = window.harness.get_all_by_role(Role::SpinButton);
        // In a small window the last camera is further down in the list.
        fields.last().unwrap().scroll_to_me();
        type_part(&mut window, count / 4 - 1, "min", "90");
        assert!(has(&window, "instead of"));
        save(&mut window, "6-typed");
        type_part(&mut window, count / 4 - 1, "h", "99999999");
        save(&mut window, "9-limited");
    }
}
