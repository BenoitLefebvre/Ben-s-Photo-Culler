//! New names for many photos, in the window.

mod support;
#[path = "support/window.rs"]
mod window;

use std::collections::BTreeMap;

use culler_app::app::CullerApp;
use culler_core::SortKey;
use eframe::egui::accesskit::Role;
use eframe::egui::{Event, Id, Key, Modifiers, Shape, vec2};
use egui_kittest::Node;
use egui_kittest::kittest::{NodeT, Queryable};
use support::exif::Exif;
use support::*;
use window::{CMD, Window};

const SHIFT: Modifiers = Modifiers::SHIFT;
const CANON: &str = "Canon EOS R5";
const FUJIFILM: &str = "X-T5";
const USUAL: &str = "{date}_{time}_{name}";
const NOT_READY: &str = "Renaming is not ready yet.";
const LIGHTROOM: &str = r#"xmp:CreatorTool="Adobe Photoshop Lightroom Classic 16.0.1 (Macintosh)""#;

fn photo(fixture: &Fixture, file: &str, exif: &Exif) -> PathBuf {
    let image = RgbImage::from_pixel(60, 40, Rgb(RED));
    let path = fixture.path(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, jpeg(&image, Some(exif.bytes()))).unwrap();
    path
}

#[track_caller]
fn open_menu(window: &mut Window, cell: &str) {
    window.harness.run_steps(30);
    window.cell(cell).click_secondary();
    window.harness.run();
}

/// The names and contents of all files.
fn files(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let entries = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap());
    let read = |path: PathBuf| (path.clone(), fs::read(path).unwrap());
    entries.map(|entry| read(entry.path())).collect()
}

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

/// Opens the window for the names of what is selected.
#[track_caller]
fn open(window: &mut Window) {
    window.press_with(CMD | SHIFT, Key::R);
    until_named(window);
}

#[track_caller]
fn open_for_all(window: &mut Window) {
    window.press_with(CMD, Key::A);
    open(window);
}

#[track_caller]
fn until_named(window: &mut Window) {
    window.until("the names", |app| app.has_names());
    window.harness.run_ok();
}

/// Types this pattern in place of the one that is there.
#[track_caller]
fn type_pattern(window: &mut Window, text: &str) {
    focus_field(window);
    window.press_with(CMD, Key::A);
    window.harness.event(Event::Text(text.into()));
    window.harness.run();
}

#[track_caller]
fn type_valid(window: &mut Window, text: &str) {
    type_pattern(window, text);
    until_named(window);
}

fn field(window: &Window) -> Node<'_> {
    let fields = window.harness.get_all_by_role(Role::TextInput);
    fields.last().expect("the field for the pattern")
}

#[track_caller]
fn focus_field(window: &mut Window) {
    window.harness.run_steps(30);
    field(window).click();
    window.harness.run();
}

fn pattern(window: &Window) -> String {
    field(window).value().unwrap_or_default()
}

fn is_open(window: &Window) -> bool {
    let titles = window.harness.query_all_by_label_contains("Lightroom");
    titles.count() > 0
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_all_by_label_contains(text).count() > 0
}

/// What the list says, one line for each row that is laid out.
fn rows(window: &Window) -> Vec<String> {
    let rows = window.harness.query_all_by_label_contains(" becomes ");
    let mut rows: Vec<_> = rows
        .map(|row| {
            let label = row.accesskit_node().value().unwrap();
            (row.rect().top().round() as i32, label)
        })
        .collect();
    rows.sort();
    rows.into_iter().map(|(_, label)| label).collect()
}

/// Every text that is painted, as it is painted.
fn painted(window: &Window) -> Vec<String> {
    fn add(shape: &Shape, all: &mut Vec<String>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| add(shape, all)),
            Shape::Text(text) => {
                let rows = text.galley.rows.iter();
                all.extend(rows.map(|row| row.row.glyphs.iter().map(|it| it.chr).collect()));
            }
            _ => {}
        }
    }
    let mut all = Vec::new();
    for clipped in &window.harness.output().shapes {
        add(&clipped.shape, &mut all);
    }
    all
}

/// The new names in the list.
fn names(window: &Window) -> Vec<String> {
    let new = |row: String| {
        let (_, new) = row.split_once(" becomes ").unwrap();
        new.split(':').next().unwrap().to_owned()
    };
    rows(window).into_iter().map(new).collect()
}

#[track_caller]
fn can_rename(window: &Window) -> bool {
    let mut buttons = window.harness.get_all_by_role(Role::Button);
    let button = buttons.find(|it| {
        let label = it.accesskit_node().label();
        label.is_some_and(|it| it == "Rename" || it == "Rename anyway")
    });
    !button.unwrap().accesskit_node().is_disabled()
}

/// What part B of the task is given.
fn asked(window: &mut Window) -> Vec<(String, String)> {
    let app = window.app();
    let asked = app.asked_names().iter();
    let name = |id| {
        let photo = app.photo(id).unwrap();
        photo
            .primary
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    };
    asked.map(|(id, new)| (name(*id), new.clone())).collect()
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    let owned = |&(from, to): &(&str, &str)| (from.to_owned(), to.to_owned());
    expected.iter().map(owned).collect()
}

/// The clock of the Canon, so many seconds after 4 o'clock.
fn canon(seconds: u32) -> Exif {
    Exif::at(seconds * 1000).model(CANON).serial("0815")
}

fn fujifilm(seconds: u32) -> Exif {
    Exif::at(seconds * 1000).model(FUJIFILM).serial("4711")
}

/// An event with two cameras. The clock of the Fujifilm is 80 seconds behind.
/// Really, the order was c1 and f1 at the same moment, f2, c2, f3, c3.
fn event() -> Fixture {
    let fixture = Fixture::new();
    for (name, seconds) in [("c1", 100), ("c2", 110), ("c3", 120)] {
        photo(&fixture, &format!("{name}.jpg"), &canon(seconds));
    }
    for (name, seconds) in [("f1", 20), ("f2", 25), ("f3", 35)] {
        photo(&fixture, &format!("{name}.jpg"), &fujifilm(seconds));
    }
    fixture
}

/// Types the correction of the second camera, the Fujifilm, and applies it.
#[track_caller]
fn correct(window: &mut Window) {
    window.harness.run_steps(30);
    let is_seconds = |node: &Node| node.accesskit_node().label().is_some_and(|it| it == "s");
    let fields = window.harness.get_all_by_role(Role::SpinButton);
    fields.filter(is_seconds).nth(1).unwrap().click();
    window.harness.run();
    window.harness.event(Event::Text("80".into()));
    window.harness.run();
    window.click("Apply");
}

/// Four photos a second apart, called a to d.
fn four() -> Fixture {
    let fixture = Fixture::new();
    for (number, name) in (0..).zip(["a", "b", "c", "d"]) {
        photo(&fixture, &format!("{name}.jpg"), &Exif::at(number * 1000));
    }
    fixture
}

#[test]
fn the_example_of_the_design_with_all_its_files() {
    let fixture = Fixture::new();
    let exif = Exif::at(0).taken("2026:01:15 14:30:05");
    photo(&fixture, "IMG_0001.CR3", &exif);
    photo(&fixture, "IMG_0001.JPG", &exif);
    fixture.write("IMG_0001.xmp", sidecar(r#"xmp:Rating="3""#));
    fixture.write("IMG_0001.acr", "masks");
    let before = files(fixture.folder.path());
    let mut window = loaded(&fixture, 1);
    window.press_with(CMD, Key::A);
    open(&mut window);
    window.harness.get_by_label("Rename 1 photo");
    assert_eq!(pattern(&window), USUAL);
    let new = "20260115_143005_IMG_0001";
    let row = format!("IMG_0001.CR3 becomes {new}.CR3: with .JPG, .xmp, .acr");
    assert_eq!(rows(&window), [row]);
    assert!(can_rename(&window));
    window.click("Rename");
    assert!(!is_open(&window), "the window has closed");
    assert!(has(&window, NOT_READY));
    assert_eq!(asked(&mut window), pairs(&[("IMG_0001.CR3", new)]));
    drop(window);
    assert_eq!(files(fixture.folder.path()), before, "nothing has changed");
}

#[test]
fn corrected_clocks_put_two_cameras_in_order_by_name() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    open_for_all(&mut window);
    assert!(has(&window, "They are from 2 cameras."));
    let wrong = [
        "20240203_040020_f1.jpg",
        "20240203_040025_f2.jpg",
        "20240203_040035_f3.jpg",
        "20240203_040140_c1.jpg",
        "20240203_040150_c2.jpg",
        "20240203_040200_c3.jpg",
    ];
    assert_eq!(names(&window), wrong);
    // Straight from here to the clocks, and back.
    window.click("Camera clocks…");
    assert!(!is_open(&window), "one window at a time");
    correct(&mut window);
    until_named(&mut window);
    let right = [
        "20240203_040140_c1.jpg",
        "20240203_040140_f1.jpg",
        "20240203_040145_f2.jpg",
        "20240203_040150_c2.jpg",
        "20240203_040155_f3.jpg",
        "20240203_040200_c3.jpg",
    ];
    assert_eq!(names(&window), right);
    assert!(right.is_sorted(), "by name they are in the true order");
    let says = "The clock of the X-T5 is corrected by +1 min 20 s.";
    assert!(has(&window, says));
    assert!(!has(&window, "They are from 2 cameras."));

    window.click("Use the camera's own time");
    until_named(&mut window);
    let mut own = names(&window);
    own.sort();
    assert_eq!(own, wrong);
    assert!(has(&window, says), "it is still corrected");
    window.click("Use the camera's own time");
    until_named(&mut window);
    assert_eq!(names(&window), right);
    window.click("Rename");
    let asked = asked(&mut window);
    assert_eq!(asked[1], ("f1.jpg".into(), "20240203_040140_f1".into()));
    assert_eq!(asked.len(), 6);
}

#[test]
fn escape_in_the_clocks_leads_back_to_the_names() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    open_for_all(&mut window);
    window.click("Camera clocks…");
    window.harness.get_by_label("Apply");
    window.press(Key::Escape);
    assert!(window.harness.query_by_label("Apply").is_none());
    assert!(is_open(&window));
}

#[test]
fn the_clocks_matter_to_the_counter_too() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    open_for_all(&mut window);
    type_valid(&mut window, "{counter:1}_{name}");
    assert!(has(&window, "They are from 2 cameras."));
    assert_eq!(names(&window)[0], "1_f1.jpg");
    window.click("Camera clocks…");
    correct(&mut window);
    until_named(&mut window);
    assert_eq!(names(&window)[0], "1_c1.jpg");
    assert!(has(&window, "The clock of the X-T5 is corrected by"));
    let own = "Use the camera's own time";
    assert!(!has(&window, own), "it would change nothing");
    type_valid(&mut window, "{counter:1}_{time}");
    assert!(has(&window, own));
}

#[test]
fn only_the_cameras_of_these_photos_count() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    window.click_cell("c1.jpg", Modifiers::NONE);
    window.click_cell("c2.jpg", CMD);
    open(&mut window);
    assert!(has(&window, "Rename 2 photos"));
    assert!(!has(&window, "They are from"));
}

#[test]
fn the_counter_follows_the_grid() {
    let fixture = four();
    let mut window = loaded(&fixture, 4);
    window.app().sort.key = SortKey::Name;
    window.app().sort.descending = true;
    window.app().set_filter(culler_core::Filter::default());
    window.click_cell("a.jpg", Modifiers::NONE);
    window.click_cell("c.jpg", CMD);
    window.click_cell("d.jpg", CMD);
    assert_eq!(window.shown(), ["d", "c", "b", "a"]);
    open(&mut window);
    type_valid(&mut window, "{counter:09}-{name}");
    assert_eq!(names(&window), ["09-d.jpg", "10-c.jpg", "11-a.jpg"]);
}

#[test]
fn only_the_rows_on_screen_are_laid_out() {
    let fixture = Fixture::new();
    let bytes = jpeg(
        &RgbImage::from_pixel(6, 4, Rgb(RED)),
        Some(Exif::at(0).bytes()),
    );
    for number in 0..400 {
        fixture.write(&format!("{number:03}.jpg"), &bytes);
    }
    let mut window = loaded(&fixture, 400);
    open_for_all(&mut window);
    assert!(has(&window, "Rename 400 photos"));
    let first = rows(&window);
    assert!((10..40).contains(&first.len()), "{} rows", first.len());
    assert!(first[0].starts_with("000.jpg"));
    // All of them are there to scroll to.
    let list = window.harness.get_by_label(&first[2]).rect().center();
    window.harness.hover_at(list);
    window.harness.run();
    for _ in 0..30 {
        window.harness.event(Event::MouseWheel {
            unit: eframe::egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -2000.0),
            phase: eframe::egui::TouchPhase::Move,
            source: eframe::egui::MouseWheelSource::Trackpad,
            modifiers: Modifiers::NONE,
        });
        window.harness.run_ok();
    }
    let last = rows(&window);
    assert!(last.last().unwrap().starts_with("399.jpg"), "{last:?}");
    assert!(last.len() < 40);
}

#[test]
fn nothing_is_renamed_while_a_problem_is_open() {
    let fixture = four();
    // Of the same second as b, and as no other.
    photo(&fixture, "e.jpg", &Exif::at(1000));
    let mut window = loaded(&fixture, 5);
    open_for_all(&mut window);
    assert!(can_rename(&window));
    type_valid(&mut window, "{date}_{time}");
    assert!(!can_rename(&window));
    assert!(has(&window, "2 photos have a problem to solve first."));
    assert_eq!(rows(&window).len(), 5);
    window.click("Show only problems");
    let shown = rows(&window);
    let text = "b.jpg becomes 20240203_040001.jpg: \"e.jpg\" would get the same name.";
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[0], text);
    type_valid(&mut window, "{date}_{time}_{name}");
    assert!(can_rename(&window));
    assert_eq!(rows(&window).len(), 5, "without problems all are shown");
}

#[test]
fn a_missing_value_is_a_problem_with_a_way_out() {
    let fixture = four();
    fixture.write("b.xmp", sidecar(r#"xmp:Label="Red""#));
    let mut window = loaded(&fixture, 4);
    open_for_all(&mut window);
    type_valid(&mut window, "{label}_{name}");
    assert!(rows(&window)[0].contains("The label is not known."));
    assert!(has(&window, "3 photos have a problem to solve first."));
    assert!(has(
        &window,
        "{label|none} puts “none” where the label is missing."
    ));
    type_valid(&mut window, "{label|none}_{name}");
    assert_eq!(names(&window)[..2], ["none_a.jpg", "Red_b.jpg"]);
    assert!(can_rename(&window));
}

#[test]
fn a_file_that_stays_keeps_its_name() {
    let fixture = four();
    let mut window = loaded(&fixture, 4);
    window.click_cell("a.jpg", Modifiers::NONE);
    open(&mut window);
    type_valid(&mut window, "B");
    assert!(!can_rename(&window));
    assert!(rows(&window)[0].contains("\"b.jpg\" is already in the folder."));
}

#[test]
fn photos_still_being_read_are_counted_and_wait() {
    let fixture = four();
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = Window::new(config, vec2(1200.0, 800.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the list", |app| app.selection.visible().len() == 4);
    open_for_all(&mut window);
    assert!(has(&window, "Still reading 4 photos…"));
    assert_eq!(rows(&window)[0], "a.jpg becomes : Still being read…");
    assert!(!has(&window, "problem"), "nothing is wrong with them");
    assert!(!can_rename(&window));
    // Not even with a pattern that needs nothing of them: the order may change.
    type_valid(&mut window, "{name}-x");
    assert!(!can_rename(&window));
    type_valid(&mut window, USUAL);
    gate.open();
    settle(&mut window, 4);
    until_named(&mut window);
    assert_eq!(names(&window)[3], "20240203_040003_d.jpg");
    assert!(!has(&window, "Still reading"));
    assert!(can_rename(&window));
}

#[test]
fn a_slash_is_replaced_in_a_lens_and_refused_in_a_pattern() {
    let fixture = Fixture::new();
    photo(&fixture, "a.jpg", &Exif::at(0).lens("35 mm f/2.8"));
    let mut window = loaded(&fixture, 1);
    open_for_all(&mut window);
    type_valid(&mut window, "{lens}_{name}");
    let row = "a.jpg becomes 35 mm f-2.8_a.jpg: \"/\" written as \"-\".";
    assert_eq!(rows(&window), [row]);
    assert!(can_rename(&window));
    type_pattern(&mut window, "{lens}/{name}");
    assert!(has(&window, "\"/\" is not allowed in file names."));
    assert!(!can_rename(&window));
}

#[test]
fn a_note_does_not_hide_which_files_go_along() {
    let fixture = Fixture::new();
    let exif = Exif::at(0).lens("35 mm f/2.8");
    photo(&fixture, "a.CR3", &exif);
    photo(&fixture, "a.JPG", &exif);
    let mut window = loaded(&fixture, 1);
    open_for_all(&mut window);
    type_valid(&mut window, "{lens}_{name}");
    let row = "a.CR3 becomes 35 mm f-2.8_a.CR3: with .JPG. \"/\" written as \"-\".";
    assert_eq!(rows(&window), [row]);
}

#[test]
fn a_long_new_name_can_be_read_in_a_small_window() {
    let fixture = Fixture::new();
    let lens = "XF 16-55 mm f/2.8 R LM WR";
    photo(&fixture, "DSCF1200.JPG", &Exif::at(0).lens(lens));
    let mut window = Window::new(fixture.window_config(), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    settle(&mut window, 1);
    open_for_all(&mut window);
    type_valid(
        &mut window,
        "{date:YYYY-MM-DD}_{time}_{lens}_{name}_{iso|none}",
    );
    let name = "2024-02-03_040000_XF 16-55 mm f-2.8 R LM WR_DSCF1200_none.JPG";
    let texts = painted(&window);
    assert!(texts.iter().any(|text| text == name), "{texts:?}");

    // One that fits nowhere takes the room of the note, and is shown in full
    // when the pointer is on it.
    type_valid(
        &mut window,
        "{date:YYYY-MM-DD}_{lens}_{lens}_{lens}_{lens}_{name}",
    );
    let name = &names(&window)[0];
    assert!(name.len() > 100);
    let texts = painted(&window);
    let cut = texts
        .iter()
        .find(|text| text.starts_with("2024-02-03_XF") && text.contains('…'));
    assert!(cut.unwrap().chars().count() > 80, "{cut:?}");
    let row = window.harness.get_by_label_contains(" becomes ").rect();
    window.harness.hover_at(row.center());
    window.harness.run_steps(90);
    let tip = format!("DSCF1200.JPG becomes {name}");
    assert!(window.harness.query_by_label(&tip).is_some());
}

#[test]
fn mistakes_in_a_pattern_are_explained() {
    let fixture = four();
    let mut window = loaded(&fixture, 4);
    open_for_all(&mut window);
    for (text, reason) in [
        ("", "Type a pattern for the new names."),
        ("{naem}", "There is no variable {naem}."),
        ("{name", "has no \"}\" after it"),
    ] {
        type_pattern(&mut window, "x");
        type_pattern(&mut window, text);
        if text.is_empty() {
            window.press_with(CMD, Key::A);
            window.press(Key::Backspace);
        }
        assert!(has(&window, reason), "{text}");
        assert!(!can_rename(&window));
    }
    type_valid(&mut window, ".{name}");
    assert!(has(&window, "A name that starts with a dot is hidden."));
    assert!(!can_rename(&window));
}

#[test]
fn a_pattern_is_saved_chosen_and_removed() {
    let fixture = four();
    let mut window = loaded(&fixture, 4);
    open_for_all(&mut window);
    type_valid(&mut window, "{name}-x");
    window.click("Save");
    assert_eq!(window.app().settings.rename_patterns, [USUAL, "{name}-x"]);
    window.click("Saved patterns");
    window.click(USUAL);
    until_named(&mut window);
    assert_eq!(pattern(&window), USUAL);
    assert_eq!(names(&window)[0], "20240203_040000_a.jpg");
    window.click("Saved patterns");
    window.click("Remove {name}-x");
    assert_eq!(window.app().settings.rename_patterns, [USUAL]);
    window.press(Key::Escape);
    assert!(is_open(&window), "Escape has only closed the list");
}

#[test]
fn the_pattern_used_last_comes_back() {
    let fixture = four();
    let mut window = loaded(&fixture, 4);
    open_for_all(&mut window);
    type_valid(&mut window, "{name}-y");
    window.click("Cancel");
    open(&mut window);
    assert_eq!(pattern(&window), USUAL, "it was not used");
    type_valid(&mut window, "{name}-x");
    window.click("Rename");
    assert_eq!(window.app().settings.last_pattern, "{name}-x");
    open(&mut window);
    assert_eq!(pattern(&window), "{name}-x");
}

#[test]
fn photos_that_share_a_name_keep_sharing_it() {
    let fixture = Fixture::new();
    photo(&fixture, "a.jpg", &Exif::at(0));
    fixture.write("a.psd", "not a picture");
    let mut window = loaded(&fixture, 2);
    open_for_all(&mut window);
    type_valid(&mut window, "x-{name}");
    let mut new = names(&window);
    new.sort();
    assert_eq!(new, ["x-a.jpg", "x-a.psd"]);
    assert!(can_rename(&window));
}

#[test]
fn no_key_rates_while_the_window_is_open() {
    let fixture = four();
    let mut window = loaded(&fixture, 4);
    window.press_with(CMD, Key::A);
    // All in one frame: what follows the shortcut is not for the photos.
    let press = |key, modifiers| Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    };
    let keys = [
        press(Key::R, CMD | SHIFT),
        press(Key::Num3, Modifiers::NONE),
    ];
    window.harness.input_mut().events.extend(keys);
    window.harness.run();
    assert!(is_open(&window));
    window.press(Key::Num5);
    window.press(Key::Escape);
    assert!(is_open(&window), "Escape has only ended the typing");
    window.press(Key::Num4);
    window.press(Key::X);
    window.press_with(CMD, Key::Z);
    for name in ["a", "b", "c", "d"] {
        assert_eq!(window.rating(name), None);
    }
    window.press(Key::Escape);
    assert!(!is_open(&window));
    window.press(Key::Num2);
    assert_eq!(window.rating("a"), Some(Rating::Stars(2)));
}

const SHEET: &str = "Keyboard shortcuts";

/// Everything that a key for the photos, or for the sheet, would do. All of it
/// comes in one frame. Keys that are not let go would only repeat.
fn press_all(window: &mut Window) {
    let events = &mut window.harness.input_mut().events;
    let keys = [Key::Num3, Key::X, Key::Num6, Key::F, Key::Space].map(|key| (key, None));
    let question_mark = (Key::Questionmark, Some(Event::Text("?".into())));
    for (key, text) in keys.into_iter().chain([question_mark]) {
        let event = |pressed| Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        events.push(event(true));
        events.extend(text);
        events.push(event(false));
    }
}

/// Presses them in each of the next frames.
#[track_caller]
fn check_no_key_gets_through(window: &mut Window, when: &str) {
    for frame in 0..6 {
        press_all(window);
        window.harness.step();
        // In its first frame, a window is only measured and nothing is painted.
        let top = window.harness.ctx.memory(|memory| memory.top_modal_layer());
        let sheet = Id::unique("shortcuts");
        assert!(
            top.is_none_or(|top| top.id != sheet),
            "{when}, frame {frame}"
        );
    }
    let photos = window.app().library.photos().iter();
    let mut marks = photos.map(|photo| (photo.xmp.rating, photo.xmp.label.clone()));
    assert!(marks.all(|mark| mark == (None, None)), "{when}");
    assert!(!window.app().is_full_screen(), "{when}");
}

/// Presses the mouse button on this and lets it go, in one frame.
#[track_caller]
fn click_in_one_frame(window: &mut Window, label: &str) {
    window.harness.run_steps(30);
    let pos = window.harness.get_by_label(label).rect().center();
    window.harness.hover_at(pos);
    window.harness.run_steps(2);
    let click = [true, false].map(|pressed| Event::PointerButton {
        pos,
        button: eframe::egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
    window.harness.input_mut().events.extend(click);
}

#[test]
fn no_key_gets_through_between_the_windows() {
    let fixture = event();
    let mut window = loaded(&fixture, 6);
    window.press_with(CMD, Key::A);
    let shortcut = |key| Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: CMD | SHIFT,
    };
    let events = &mut window.harness.input_mut().events;
    events.push(shortcut(Key::R));
    check_no_key_gets_through(&mut window, "opened");
    assert!(is_open(&window));
    // As soon as the field is there, they are text.
    assert!(pattern(&window).ends_with("??"), "{}", pattern(&window));
    type_valid(&mut window, USUAL);

    // The typing ends, and the window stays.
    window.press(Key::Escape);
    check_no_key_gets_through(&mut window, "not typing");
    assert!(is_open(&window));

    click_in_one_frame(&mut window, "Camera clocks…");
    check_no_key_gets_through(&mut window, "to the clocks");
    assert!(!is_open(&window));
    window.harness.get_by_label("Apply");
    click_in_one_frame(&mut window, "Cancel");
    check_no_key_gets_through(&mut window, "back");
    assert!(is_open(&window));

    // To the clocks again, and back with Escape.
    click_in_one_frame(&mut window, "Camera clocks…");
    window.harness.run();
    let escape = Event::Key {
        key: Key::Escape,
        physical_key: Some(Key::Escape),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    window.harness.input_mut().events.push(escape);
    check_no_key_gets_through(&mut window, "back with Escape");
    assert!(is_open(&window));

    // Over both comes only the question on quitting.
    window.app().quit = culler_app::quit::Quit::AskFailed;
    check_no_key_gets_through(&mut window, "quitting");
    click_in_one_frame(&mut window, "Do not quit");
    check_no_key_gets_through(&mut window, "not quitting");
    assert!(is_open(&window));
}

#[test]
fn the_sheet_and_the_window_are_never_open_together() {
    let fixture = four();
    let mut window = loaded(&fixture, 4);
    window.press_with(CMD, Key::A);
    window.harness.event(Event::Text("?".into()));
    window.harness.run();
    window.harness.get_by_label(SHEET);
    // The keys that close the sheet are not for the window either.
    window.press_with(CMD | SHIFT, Key::R);
    window.press(Key::Escape);
    assert!(window.harness.query_by_label(SHEET).is_none());
    assert!(!is_open(&window));
    open(&mut window);
    window.harness.event(Event::Text("?".into()));
    window.harness.run();
    assert!(window.harness.query_by_label(SHEET).is_none());
    assert_eq!(pattern(&window), format!("{USUAL}?"), "it is text there");
}

#[test]
fn folders_and_nothing_are_not_renamed() {
    let fixture = four();
    fs::create_dir(fixture.path("inside")).unwrap();
    let mut window = loaded(&fixture, 4);
    window.press_with(CMD | SHIFT, Key::R);
    assert!(!is_open(&window));
    assert!(has(&window, "Select photos to rename them."));
    window.click_cell("a.jpg", Modifiers::NONE);
    window.click_cell("inside, folder", Modifiers::NONE);
    window.press_with(CMD | SHIFT, Key::R);
    assert!(!is_open(&window));
}

#[test]
fn photos_hidden_in_closed_stacks_are_named_and_can_be_included() {
    let fixture = Fixture::new();
    for (name, millis) in [("a", 0), ("b", 5000), ("c", 5200), ("d", 5400), ("e", 9000)] {
        photo(&fixture, &format!("{name}.jpg"), &Exif::at(millis));
    }
    let mut window = loaded(&fixture, 5);
    assert_eq!(window.shown(), ["a", "b", "e"]);
    open_for_all(&mut window);
    assert!(has(&window, "Rename 3 photos"));
    assert!(has(
        &window,
        "2 more are hidden in closed stacks and are not renamed."
    ));
    type_valid(&mut window, "{counter:1}-{name}");
    assert_eq!(names(&window), ["1-a.jpg", "2-b.jpg", "3-e.jpg"]);
    window.click("Include them");
    until_named(&mut window);
    assert!(has(&window, "Rename 5 photos"));
    let all = ["1-a.jpg", "2-b.jpg", "3-c.jpg", "4-d.jpg", "5-e.jpg"];
    assert_eq!(names(&window), all);
    window.click("Leave them out");
    until_named(&mut window);
    assert_eq!(names(&window).len(), 3);
}

#[test]
fn the_menu_of_a_photo_renames_what_was_highlighted() {
    let fixture = four();
    let mut window = loaded(&fixture, 4);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.click_cell("b.jpg", CMD);
    open_menu(&mut window, "b.jpg");
    window.click("Rename 2 photos… Shift+Cmd+R");
    until_named(&mut window);
    assert!(has(&window, "Rename 2 photos"));
    window.press(Key::Escape);
    window.press(Key::Escape);
    // One that is not among them is meant alone.
    open_menu(&mut window, "d.jpg");
    window.click("Rename… Shift+Cmd+R");
    until_named(&mut window);
    assert_eq!(names(&window), ["20240203_040003_d.jpg"]);
}

#[test]
fn a_warning_about_photos_that_have_been_in_lightroom() {
    let fixture = four();
    let mut window = loaded(&fixture, 4);
    open_for_all(&mut window);
    let usual = "Lightroom Classic loses track of photos renamed outside it. \
                 Rename before importing them there.";
    assert!(has(&window, usual));
    window.harness.get_by_label("Rename");
    drop(window);

    fixture.write("a.xmp", sidecar(LIGHTROOM));
    let mut window = loaded(&fixture, 4);
    open_for_all(&mut window);
    assert!(has(&window, "1 of these photos has been in Lightroom."));
    drop(window);

    fixture.write("c.xmp", sidecar(LIGHTROOM));
    let mut window = loaded(&fixture, 4);
    open_for_all(&mut window);
    let warning = "2 of these photos have been in Lightroom. Renamed here, they will be missing \
                   in its catalog and must be located one by one. Better rename them in Lightroom.";
    assert!(has(&window, warning));
    assert!(!has(&window, usual));
    assert!(can_rename(&window));
    window.click("Rename anyway");
    assert_eq!(asked(&mut window).len(), 4);
}

#[test]
fn only_photos_that_get_a_new_name_are_lost_to_lightroom() {
    let fixture = Fixture::new();
    photo(&fixture, "20240203_040000_IMG_0001.jpg", &Exif::at(0));
    photo(&fixture, "IMG_0002.jpg", &Exif::at(1000));
    for name in ["20240203_040000_IMG_0001", "IMG_0002"] {
        fixture.write(&format!("{name}.xmp"), sidecar(LIGHTROOM));
    }
    let mut window = loaded(&fixture, 2);
    open_for_all(&mut window);
    assert!(has(&window, "2 of these photos have been in Lightroom."));
    type_valid(&mut window, "{date}_{time}_{original}");
    assert!(has(&window, "1 of these photos has been in Lightroom."));
    // While nothing can be made of the pattern, the lines below stay.
    type_pattern(&mut window, "{date}_{time}_{original");
    assert!(has(&window, "1 of these photos has been in Lightroom."));
    type_valid(&mut window, "{name}");
    assert!(has(&window, "All names stay as they are."));
    assert!(!has(&window, "in Lightroom."));
    assert!(!can_rename(&window));
}

/// As a button shows it.
fn folder_name(fixture: &Fixture) -> String {
    let name = fixture.folder.path().file_name().unwrap();
    name.to_string_lossy().into_owned()
}

#[test]
fn variables_are_added_at_the_cursor() {
    let fixture = four();
    let mut window = loaded(&fixture, 4);
    open_for_all(&mut window);
    type_valid(&mut window, "é-x");
    window.press(Key::ArrowLeft);
    // Closed and opened again, the cursor is at the end.
    window.click("Cancel");
    open(&mut window);
    window.click(
        "Folder name –"
            .replace('–', &folder_name(&fixture))
            .as_str(),
    );
    assert!(pattern(&window).ends_with("{name}{folder}"));
    type_valid(&mut window, "é-x");
    window.press(Key::ArrowLeft);
    let button = "Current name a";
    window.click(button);
    assert_eq!(pattern(&window), "é-{name}x");
    // The keyboard is back in the field, after what was added.
    window.harness.event(Event::Text("_".into()));
    window.harness.run();
    until_named(&mut window);
    assert_eq!(pattern(&window), "é-{name}_x");
    assert_eq!(names(&window)[1], "é-b_x.jpg");
}

#[test]
fn a_format_replaces_the_one_in_the_pattern() {
    let fixture = four();
    let mut window = loaded(&fixture, 4);
    open_for_all(&mut window);
    window.click("Format of the capture date");
    window.click("YYYY-MM-DD 2024-02-03");
    until_named(&mut window);
    assert_eq!(pattern(&window), "{date:YYYY-MM-DD}_{time}_{name}");
    window.click("Start and digits of the counter");
    window.click("Use 0001");
    assert_eq!(
        pattern(&window),
        "{date:YYYY-MM-DD}_{time}_{name}{counter:0001}"
    );
    until_named(&mut window);
    assert_eq!(names(&window)[3], "2024-02-03_040003_d0004.jpg");
}

#[test]
fn names_that_have_the_date_already_are_pointed_out() {
    let fixture = Fixture::new();
    photo(&fixture, "20240203_040000_IMG_0001.jpg", &Exif::at(0));
    photo(&fixture, "IMG_0002.jpg", &Exif::at(1000));
    let mut window = loaded(&fixture, 2);
    open_for_all(&mut window);
    assert!(rows(&window)[0].contains("The name already begins with this date and time."));
    assert!(has(
        &window,
        "2 photos get a new name. 1 name already begins with this date and time."
    ));
    assert!(can_rename(&window));
    type_valid(&mut window, "{date}_{time}_{original}");
    assert!(has(&window, "1 photo gets a new name, 1 stays as it is."));
    window.click("Rename");
    let expected = pairs(&[("IMG_0002.jpg", "20240203_040001_IMG_0002")]);
    assert_eq!(asked(&mut window), expected);
}

#[test]
fn a_photo_alone_on_the_screen_can_be_renamed() {
    let fixture = four();
    let mut window = loaded(&fixture, 4);
    window.click_cell("c.jpg", Modifiers::NONE);
    window.press(Key::F);
    assert!(window.app().is_full_screen());
    open(&mut window);
    assert_eq!(names(&window), ["20240203_040002_c.jpg"]);
}

#[test]
fn photos_that_go_are_left_out() {
    let fixture = four();
    let mut window = loaded(&fixture, 4);
    open_for_all(&mut window);
    fs::remove_file(fixture.path("b.jpg")).unwrap();
    window.until("the change", |app| app.library.photos().len() == 3);
    until_named(&mut window);
    assert!(has(&window, "Rename 3 photos"));
    assert_eq!(names(&window).len(), 3);
}

#[test]
fn the_window_says_why_it_has_closed_when_all_photos_are_gone() {
    let fixture = four();
    let mut window = loaded(&fixture, 4);
    window.click_cell("b.jpg", Modifiers::NONE);
    window.click_cell("c.jpg", CMD);
    open(&mut window);
    for name in ["b.jpg", "c.jpg"] {
        fs::remove_file(fixture.path(name)).unwrap();
    }
    window.until("the change", |app| app.library.photos().len() == 2);
    window.harness.run_ok();
    assert!(!is_open(&window));
    assert!(has(
        &window,
        "Nothing was renamed: the photos are not in the folder any more."
    ));
}

#[test]
fn another_folder_closes_the_window() {
    let (fixture, other) = (four(), four());
    let mut window = loaded(&fixture, 4);
    open_for_all(&mut window);
    window.app().open(other.folder.path().to_owned());
    settle(&mut window, 4);
    assert!(!is_open(&window));
    assert!(!has(&window, "Nothing was renamed"));
}

#[test]
fn a_stack_that_forms_meanwhile_changes_nothing() {
    let fixture = Fixture::new();
    for (name, millis) in [("a", 0), ("d", 5000), ("e", 9000)] {
        photo(&fixture, &format!("{name}.jpg"), &Exif::at(millis));
    }
    let mut window = loaded(&fixture, 3);
    assert_eq!(window.shown(), ["a", "d", "e"]);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.click_cell("e.jpg", CMD);
    open(&mut window);
    type_valid(&mut window, "x-{name}");
    // This one goes into a closed stack with e, but was never highlighted.
    photo(&fixture, "new.jpg", &Exif::at(9400));
    window.until("the stack", |app| {
        all_read(app, 4) && app.selection.visible().len() == 3
    });
    window.harness.run_ok();
    until_named(&mut window);
    assert_eq!(names(&window), ["x-a.jpg", "x-e.jpg"]);
    assert!(has(&window, "Rename 2 photos"));
    window.click("Rename");
    let expected = pairs(&[("a.jpg", "x-a"), ("e.jpg", "x-e")]);
    assert_eq!(asked(&mut window), expected);
}

#[test]
fn one_of_two_photos_with_the_same_name() {
    let fixture = Fixture::new();
    photo(&fixture, "a.jpg", &Exif::at(0));
    fixture.write("a.psd", "not a picture");
    fixture.write("a.xmp", sidecar(r#"xmp:Rating="3""#));
    let mut window = loaded(&fixture, 2);
    window.click_cell("a.jpg, 3 stars", Modifiers::NONE);
    open(&mut window);
    type_valid(&mut window, "x-{name}");
    assert_eq!(rows(&window), ["a.jpg becomes x-a.jpg: with .xmp"]);
    window.click("Rename");
    assert_eq!(asked(&mut window), pairs(&[("a.jpg", "x-a")]));
}

#[test]
fn everything_fits_a_small_window() {
    let fixture = event();
    for name in ["c1", "f2"] {
        fixture.write(&format!("{name}.xmp"), sidecar(LIGHTROOM));
    }
    for number in 0..10 {
        let exif = canon(300 + number).lens("Some long lens 24-70 mm f/2.8 S");
        photo(&fixture, &format!("x{number}.jpg"), &exif);
    }
    let mut window = Window::new(fixture.window_config(), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    settle(&mut window, 16);
    window.press_with(CMD, Key::A);
    open(&mut window);
    type_valid(&mut window, "{date}");
    assert!(has(&window, "They are from 2 cameras."));
    assert!(rows(&window).len() >= 4, "{} rows", rows(&window).len());
    for text in [
        "Rename 16 photos",
        "Save",
        "Saved patterns",
        "Cancel",
        "Rename anyway",
        "Show only problems",
    ] {
        let rect = window.harness.get_by_label(text).rect();
        let is_inside = rect.top() >= 0.0 && rect.bottom() <= 600.0 && rect.right() <= 900.0;
        assert!(is_inside, "{text} is at {rect:?}");
    }
}

/// A sky and a ground, in another color for each number.
fn picture(number: u32) -> RgbImage {
    let hue = (number * 47 % 200) as u8;
    RgbImage::from_fn(300, 200, |x, y| {
        let light = (y * 160 / 200) as u8;
        match y > 133 {
            true => Rgb([40 + hue / 3, 90, 40 + light / 4]),
            false => Rgb([light + hue / 4, 90 + light / 2, 220 - (x / 5) as u8]),
        }
    })
}

/// `CULLER_FRAMES=<new folder> cargo test -p culler-app --test rename frames -- --ignored`
#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames() {
    let folder = PathBuf::from(std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES"));
    fs::create_dir_all(&folder).unwrap();
    for (size, scale, name) in [
        (vec2(900.0, 600.0), 1.0, "900-1x"),
        (vec2(900.0, 600.0), 2.0, "900-2x"),
        (vec2(1440.0, 900.0), 1.0, "1440-1x"),
        (vec2(1440.0, 900.0), 2.0, "1440-2x"),
    ] {
        let save = |window: &mut Window, what: &str| {
            window.harness.run_steps(30);
            std::thread::sleep(Duration::from_millis(300));
            window.harness.run_ok();
            let image = window.harness.render().unwrap();
            image
                .save(folder.join(format!("{what}-{name}.png")))
                .unwrap();
        };
        let fixture = Fixture::new();
        for number in 0..60 {
            let (exif, lens, prefix) = match number % 3 {
                0 => (fujifilm(number * 7), "XF 16-55 mm f/2.8 R LM WR", "DSCF"),
                _ => (canon(80 + number * 7), "RF 24-70mm F2.8 L IS USM", "IMG_"),
            };
            let bytes = jpeg(&picture(number), Some(exif.lens(lens).bytes()));
            let base = format!("{prefix}{:04}", 1200 + number);
            if number % 3 == 0 {
                fixture.write(&format!("{base}.JPG"), &bytes);
            } else {
                fixture.write(&format!("{base}.CR3"), &bytes);
                fixture.write(&format!("{base}.JPG"), &bytes);
                fixture.write(&format!("{base}.xmp"), sidecar(r#"xmp:Rating="3""#));
            }
        }
        let show = |fixture: &Fixture, count| {
            let mut window = Window::new(fixture.window_config(), size, scale);
            window.app().open(fixture.folder.path().to_owned());
            settle(&mut window, count);
            window.press_with(CMD, Key::A);
            window
        };
        let mut window = show(&fixture, 60);
        open(&mut window);
        save(&mut window, "1-two-cameras");
        window.click("Camera clocks…");
        correct(&mut window);
        until_named(&mut window);
        save(&mut window, "2-corrected");
        type_valid(&mut window, "{date:YYYY-MM-DD}_{lens}_{counter:001}");
        save(&mut window, "3-replaced");
        window.click("Format of the capture date");
        save(&mut window, "4-formats");
        window.press(Key::Escape);
        window.click("Start and digits of the counter");
        save(&mut window, "5-counter");
        window.press(Key::Escape);
        window.click("Save");
        window.click("Saved patterns");
        save(&mut window, "6-saved");
        window.press(Key::Escape);
        type_valid(&mut window, "{date}_{time:HHMM}");
        save(&mut window, "7-problems");
        type_valid(&mut window, "{date}_{iso}_{name}");
        save(&mut window, "10-missing");
        window.click("Show only problems");
        type_pattern(&mut window, "{date}_{tiem}_{name}");
        save(&mut window, "8-error");
        drop(window);

        for number in 0..12 {
            fixture.write(
                &format!("IMG_{}.xmp", 1201 + number * 3),
                sidecar(LIGHTROOM),
            );
        }
        let mut window = show(&fixture, 60);
        open(&mut window);
        save(&mut window, "9-lightroom");
    }
}

/// `cargo test --release -p culler-app --test rename time -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn time_of_typing_with_6000_photos() {
    let fixture = Fixture::new();
    let image = RgbImage::from_pixel(6, 4, Rgb(RED));
    for number in 0..6000_u32 {
        let exif = match number % 2 {
            0 => canon(number / 2),
            _ => fujifilm(number / 2),
        };
        fixture.write(
            &format!("{number:05}.jpg"),
            jpeg(&image, Some(exif.bytes())),
        );
        fixture.write(&format!("{number:05}.xmp"), sidecar(r#"xmp:Rating="3""#));
    }
    let mut window = loaded(&fixture, 6000);
    window.press_with(CMD, Key::A);
    let start = Instant::now();
    window.harness.key_press_modifiers(CMD | SHIFT, Key::R);
    window.harness.step();
    println!("the first frame of the window: {:?}", start.elapsed());
    until_named(&mut window);
    println!("until the first names: {:?}", start.elapsed());
    focus_field(&mut window);
    let (mut frames, mut idle, mut made) = (Vec::new(), Vec::new(), Vec::new());
    for letter in "-from-the-event-of-that-day".chars() {
        for _ in 0..5 {
            let start = Instant::now();
            window.harness.step();
            idle.push(start.elapsed());
        }
        window.harness.event(Event::Text(letter.into()));
        let start = Instant::now();
        window.harness.step();
        frames.push(start.elapsed());
        while !window.app().has_names() {
            std::thread::sleep(Duration::from_millis(1));
            window.harness.step();
        }
        made.push(start.elapsed());
    }
    assert!(can_rename(&window));
    assert!(pattern(&window).ends_with("that-day"));
    for (what, mut times) in [
        ("a frame while nothing happens", idle),
        ("the frame of a typed letter", frames),
        ("until all names are there", made),
    ] {
        times.sort();
        let (middle, worst) = (times[times.len() / 2], times[times.len() - 1]);
        println!("{what}: {middle:?}, at most {worst:?}");
    }
}
