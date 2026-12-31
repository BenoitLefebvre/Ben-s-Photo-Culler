//! The filter bar, with folders of made-up photos.

mod support;
#[path = "support/window.rs"]
mod window;

use chrono::{Days, Local, NaiveTime};
use culler_app::app::Mode;
use culler_core::{Filter, Section, SortKey, Value};
use eframe::egui::{
    Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Popup, Pos2, Rect,
    TouchPhase, accesskit::Role, pos2, vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::Window;

const STARS: fn(u8) -> Option<Rating> = |stars| Some(Rating::Stars(stars));

/// `a` has 5 stars, `b` 4 and a red label, `c` 3, `d` is rejected, `e` has
/// nothing.
fn five() -> Fixture {
    let fixture = Fixture::with(&["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg"]);
    for (name, attributes) in [
        ("a", r#"xmp:Rating="5""#),
        ("b", r#"xmp:Rating="4" xmp:Label="Red""#),
        ("c", r#"xmp:Rating="3""#),
        ("d", r#"xmp:Rating="-1""#),
    ] {
        fixture.write(&format!("{name}.xmp"), sidecar(attributes));
    }
    fixture
}

/// The window without the folders, once the last sorting is done.
fn wide(fixture: &Fixture, count: usize) -> Window {
    let mut window = fixture.loaded_window(count);
    window.app().settings.shows_folders = false;
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run();
    window
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_by_label(text).is_some()
}

/// The check boxes of the bar, from the left column to the right one, and from
/// the top.
fn options(window: &Window) -> Vec<String> {
    let bottom = quick(window, "rejected").bottom();
    boxes(window, |rect| {
        (rect.left().round() as i32, rect.top() > bottom)
    })
}

/// Those in the toolbar.
fn in_toolbar(window: &Window) -> Vec<String> {
    let bottom = quick(window, "rejected").bottom();
    boxes(window, |rect| (0, rect.top() < bottom))
}

/// Where the button in the toolbar is whose name has `text`.
#[track_caller]
fn quick(window: &Window, text: &str) -> Rect {
    let boxes = window.harness.query_all_by_role(Role::CheckBox);
    let mut found = boxes.filter(|node| {
        let label = node.accesskit_node().label().unwrap_or_default();
        label.starts_with("Show ") && label.contains(text)
    });
    let rect = found.next().expect(text).rect();
    assert!(found.next().is_none(), "{text}");
    rect
}

/// The check boxes with a number, by column, if the second part says so.
fn boxes(window: &Window, place: impl Fn(Rect) -> (i32, bool)) -> Vec<String> {
    let boxes = window.harness.query_all_by_role(Role::CheckBox);
    let mut boxes: Vec<_> = boxes
        .filter_map(|node| {
            let label = node.accesskit_node().label()?;
            let (rect, (column, is_wanted)) = (node.rect(), place(node.rect()));
            let is_option = is_wanted && label.ends_with(')');
            let place = (
                column,
                rect.top().round() as i32,
                rect.left().round() as i32,
            );
            is_option.then(|| (place, label.to_owned()))
        })
        .collect();
    boxes.sort();
    boxes.into_iter().map(|(_, label)| label).collect()
}

/// Shows the bar with these columns, high enough for all rows.
fn show_columns(window: &mut Window, sections: &[Section]) {
    let settings = &mut window.app().settings;
    let titles = sections.iter().map(|section| section.title().to_owned());
    settings.filter_columns = titles.collect();
    settings.filter_height = 360.0;
    settings.shows_filter = true;
    window.harness.run();
}

/// The options of `sections`.
fn options_of(window: &mut Window, sections: &[Section]) -> Vec<String> {
    show_columns(window, sections);
    options(window)
}

#[test]
fn ratings_and_labels_are_one_click_away_with_and_without_the_bar() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    let expected = [
        "Show photos without a rating (1)",
        "Show photos with 1 star (0)",
        "Show photos with 2 stars (0)",
        "Show photos with 3 stars (1)",
        "Show photos with 4 stars (1)",
        "Show photos with 5 stars (1)",
        "Show rejected photos (1)",
        "Show photos without a label (4)",
        "Show photos with the label Red (1)",
        "Show photos with the label Yellow (0)",
        "Show photos with the label Green (0)",
        "Show photos with the label Blue (0)",
        "Show photos with the label Purple (0)",
    ];
    for is_shown in [false, true] {
        assert_eq!(in_toolbar(&window), expected);
        assert_eq!(options(&window).is_empty(), !is_shown);
        assert_eq!(has(&window, "Showing all 5"), is_shown);
        window.click(expected[5]);
        assert_eq!(window.shown(), ["a"]);
        window.click(expected[3]);
        assert_eq!(window.shown(), ["a", "c"]);
        assert_eq!(in_toolbar(&window), expected, "of the whole folder");
        assert_eq!(has(&window, "Showing 2 of 5"), is_shown);
        window.harness.get_by_label_contains("2 of 5 photos");
        window.click(expected[4]);
        assert_eq!(window.shown(), ["a", "b", "c"]);
        window.click(expected[8]);
        assert_eq!(window.shown(), ["b"]);
        window.click(expected[8]);
        window.click(expected[4]);
        // One that no photo has cannot be checked.
        window.click(expected[2]);
        assert_eq!(window.shown(), ["a", "c"]);
        window.click(expected[3]);
        window.click(expected[5]);
        assert_eq!(window.shown().len(), 5);
        // None of these is counted there.
        window.click(expected[6]);
        window.click("More filters");
        assert_eq!(window.shown(), ["d"], "that keeps them");
        window.click(expected[6]);
    }
}

#[test]
fn the_button_of_the_bar_counts_and_names_only_what_is_checked_there() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    window.click("Show photos with 5 stars (1)");
    window.click("More filters");
    window.click("JPEG (5)");
    window.click("Not edited (5)");
    window.click("More filters, 2 checked");
    assert_eq!(window.shown(), ["a"]);
    assert!(options(&window).is_empty());
    window.harness.get_by_label("JPEG  ·  Not edited");
    window.click("More filters, 2 checked");
    assert!(!has(&window, "JPEG  ·  Not edited"), "the bar shows it");
    window.click("JPEG (5)");
    window.click("More filters, 1 checked");
}

/// The buttons at the top, but not those of the name bar and the path bar.
fn toolbar(window: &Window) -> Vec<(String, Rect)> {
    let row = quick(window, "rejected").y_range();
    let nodes = [Role::CheckBox, Role::Button, Role::ComboBox]
        .into_iter()
        .flat_map(|role| window.harness.query_all_by_role(role));
    let nodes = nodes.filter(|node| node.rect().y_range().intersects(row));
    let mut nodes: Vec<_> = nodes
        .map(|node| {
            let label = node.accesskit_node().label().unwrap_or_default();
            (label, node.rect())
        })
        .collect();
    nodes.sort_by(|(_, a), (_, b)| a.left().total_cmp(&b.left()));
    nodes
}

#[test]
fn the_smallest_window_has_room_for_every_button_in_the_toolbar() {
    let fixture = five();
    for (width, others) in [(900.0, 0), (900.0, 2), (1100.0, 2), (1440.0, 2)] {
        for (name, label) in ["To print", "Client"].iter().take(others).enumerate() {
            let label = sidecar(&format!(r#"xmp:Label="{label}""#));
            fixture.write(&format!("{}.xmp", ["d", "e"][name]), label);
        }
        let mut window = Window::new(fixture.window_config(), vec2(width, 600.0), 1.0);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the photos", |app| app.library.progress() == (5, 5));
        std::thread::sleep(Duration::from_millis(350));
        window.harness.run();
        let before = toolbar(&window);
        window.filter_by(&[
            (Section::Edits, Value::NotEdited),
            (Section::Ratings, Value::Stars(5)),
        ]);
        let after = toolbar(&window);
        // Two panels, 13 ratings and labels, the bar, the focus point, the search,
        // the stacks, the order and its menu, and the X that has just come.
        let stacks = if width < 1000.0 { 1 } else { 2 };
        assert_eq!(before.len(), 20 + stacks + others, "{before:?}");
        assert_eq!(after.len(), 21 + stacks + others, "{after:?}");
        for buttons in [&before, &after] {
            for pair in buttons.windows(2) {
                let is_apart = pair[0].1.right() <= pair[1].1.left() + 0.1;
                assert!(is_apart, "at {width}: {pair:?}");
            }
            assert!(buttons[0].1.left() >= 0.0);
            assert!(buttons.last().unwrap().1.right() <= width);
        }
        for ((name, a), (_, b)) in before.iter().zip(&after).take(14 + others) {
            assert_eq!(a, b, "{name} moved");
        }
    }
}

/// The window at this width, with nothing decoded.
fn undecoded(fixture: &Fixture, width: f32) -> (Window, Gate) {
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = Window::new(config, vec2(width, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    (window, gate)
}

/// The first button of the toolbar, and the ratings and usual labels.
fn fixed(window: &Window) -> Vec<(String, Rect)> {
    let name = |label: String| label.split(" (").next().unwrap().to_owned();
    let buttons = toolbar(window).into_iter().take(14);
    buttons.map(|(label, rect)| (name(label), rect)).collect()
}

#[test]
fn ratings_and_labels_have_the_same_place_in_every_folder() {
    let fixture = five();
    fs::create_dir(fixture.path("many")).unwrap();
    let photo = fs::read(fixture.path("a.jpg")).unwrap();
    for number in 0..1001 {
        fixture.write(&format!("many/{number:04}.jpg"), &photo);
    }
    for width in [900.0, 1200.0, 1440.0] {
        let (mut window, _gate) = undecoded(&fixture, width);
        let before = fixed(&window);
        assert_eq!(before.len(), 14);
        window.until("the photos", |app| app.selection.visible().len() == 5);
        window.until_text("Show photos with 5 stars (1)");
        assert_eq!(fixed(&window), before, "at {width}");
        window.app().go_to(fixture.path("many"));
        window.until("the photos", |app| app.selection.visible().len() == 1001);
        window.harness.run();
        assert!(has(&window, "Show photos without a rating (1,001)"));
        assert_eq!(fixed(&window), before, "at {width}");
    }
}

#[test]
fn a_label_of_another_app_moves_no_rating_and_no_usual_label() {
    let fixture = five();
    let mut width = 900.0;
    while width <= 1500.0 {
        let _ = fs::remove_file(fixture.path("e.xmp"));
        let (mut window, _gate) = undecoded(&fixture, width);
        window.until_text("Show photos with 5 stars (1)");
        let before = fixed(&window);
        let bar = window.harness.get_by_label("More filters").rect();
        fixture.write("e.xmp", sidecar(r#"xmp:Label="To print""#));
        window.until_text("Show photos with the label To print (1)");
        window.harness.run();
        assert_eq!(fixed(&window), before, "at {width}");
        if width >= 1440.0 {
            let now = window.harness.get_by_label("More filters").rect();
            assert_eq!(now, bar, "there is a place for one");
        }
        window.click("Show photos with the label To print (1)");
        assert_eq!(window.shown(), ["e"], "at {width}");
        width += 60.0;
    }
}

#[test]
fn no_button_of_the_toolbar_moves_while_a_folder_is_read() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg", "c.jpg"]);
    fixture.write("b.xmp", sidecar(r#"xmp:Rating="4" xmp:Label="Red""#));
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = fixture.window_with(config);
    let places = |window: &Window| -> Vec<Rect> {
        toolbar(window).into_iter().map(|(_, rect)| rect).collect()
    };
    let before = places(&window);
    window.until("the list", |app| app.selection.visible().len() == 3);
    assert_eq!(places(&window), before);
    for number in 0..8 {
        fixture.photo(&format!("later_{number}.jpg"), RED);
    }
    gate.open();
    let start = Instant::now();
    while window.app().library.progress() != (11, 11) {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
        assert_eq!(places(&window), before);
        std::thread::sleep(Duration::from_millis(5));
    }
    window.until_text("Show photos without a rating (10)");
    assert_eq!(places(&window), before);
}

#[test]
fn a_column_and_the_toolbar_narrow_each_other() {
    let fixture = five();
    fs::copy(fixture.path("a.jpg"), fixture.path("f.jpeg")).unwrap();
    image::GrayImage::new(60, 40)
        .save(fixture.path("g.png"))
        .unwrap();
    fixture.write("g.xmp", sidecar(r#"xmp:Rating="5""#));
    let mut window = wide(&fixture, 7);
    window.click("More filters");
    assert_eq!(
        options_of(&mut window, &[Section::FileType]),
        ["JPEG (6)", "PNG (1)"]
    );
    window.click("Show photos with 5 stars (2)");
    assert_eq!(window.shown(), ["a", "g"]);
    window.click("PNG (1)");
    assert_eq!(window.shown(), ["g"]);
    window.click("Show photos with 5 stars (2)");
    window.click("Show photos with 3 stars (1)");
    assert!(window.shown().is_empty());
}

#[test]
fn every_x_shows_all_photos_again() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    assert!(!has(&window, "Clear all filters"));
    window.click("Show photos without a rating (1)");
    assert_eq!(window.shown(), ["e"]);
    window.click("Clear all filters");
    assert_eq!(window.shown().len(), 5);
    assert!(!has(&window, "Clear all filters"));
    window.click("More filters");
    for name in ["Clear all filters", "Clear all checks"] {
        window.click("Show rejected photos (1)");
        window.click("Not edited (5)");
        assert_eq!(window.shown(), ["d"]);
        window.click(name);
        assert!(!window.app().filter.is_on(), "{name}");
        assert_eq!(window.shown().len(), 5);
    }
}

#[test]
fn a_new_rating_is_counted_and_its_photo_stays_until_the_focus_moves() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    window.filter_by(&[(Section::Ratings, Value::Stars(3))]);
    window.press(Key::ArrowRight);
    window.press(Key::Num5);
    assert_eq!(window.rating("c"), STARS(5));
    assert_eq!(window.shown(), ["c"]);
    assert!(has(&window, "Show photos with 5 stars (2)"));
    // What is checked can be unchecked, even without photos.
    window.click("Show photos with 3 stars (0)");
    assert_eq!(window.shown().len(), 5);
    window.click("Show photos with 3 stars (0)");
    assert_eq!(window.shown().len(), 5);
}

#[test]
fn the_checked_photos_go_when_the_focus_moves() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    window.filter_by(&[
        (Section::Ratings, Value::Stars(3)),
        (Section::Ratings, Value::Stars(4)),
    ]);
    window.press(Key::ArrowRight);
    window.press(Key::Num1);
    assert_eq!(window.shown(), ["b", "c"]);
    window.press(Key::ArrowRight);
    assert_eq!(window.shown(), ["c"]);
}

#[test]
fn photos_are_counted_only_when_something_has_changed() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    window.app().sort.key = SortKey::Name;
    window.filter_by(&[
        (Section::Ratings, Value::Stars(3)),
        (Section::Ratings, Value::Stars(4)),
        (Section::Ratings, Value::Stars(5)),
    ]);
    let counted = window.app().recounts();
    window.press(Key::ArrowRight);
    window.press(Key::ArrowRight);
    window.press(Key::Num1);
    assert_eq!(window.rating("b"), STARS(1));
    assert!(window.app().recounts() > counted, "for the rating");
    // Also once it is saved, which can take longer on a busy computer.
    let mut counted = 0;
    while counted != window.app().recounts() {
        counted = window.app().recounts();
        std::thread::sleep(Duration::from_millis(600));
        window.harness.run();
    }
    assert_eq!(window.shown(), ["a", "b", "c"]);
    window.press(Key::ArrowRight);
    assert_eq!(window.shown(), ["a", "c"], "the rated photo is let go");
    window.click("Ascending order. Click for descending.");
    assert_eq!(window.shown(), ["c", "a"]);
    assert_eq!(window.app().recounts(), counted);
    window.filter_by(&[(Section::Ratings, Value::Stars(5))]);
    assert_eq!(window.app().recounts(), counted + 1);
}

#[test]
fn rows_do_not_move_under_the_pointer() {
    let fixture = five();
    fixture.write("a.xmp", about(&["Cake", "Music"], "Someone"));
    fixture.write("b.xmp", about(&["Music"], ""));
    let mut window = wide(&fixture, 5);
    show_columns(&mut window, &[Section::Keywords, Section::Copyright]);
    let row = window.harness.get_by_label("Music (2)").rect();
    window.harness.hover_at(row.center());
    window.harness.run();
    fixture.write("a.xmp", about(&["Dance", "Band", "Music"], "Another"));
    // The other column is not under the pointer.
    window.until_text("Another (1)");
    let expected = [
        "Cake (0)",
        "Music (2)",
        "No keywords (3)",
        "Another (1)",
        "No copyright (4)",
    ];
    assert_eq!(options(&window), expected);
    assert_eq!(window.harness.get_by_label("Music (2)").rect(), row);
    window.harness.get_by_label("Keywords, more to list");
    window.click("Music (2)");
    assert_eq!(window.shown(), ["a", "b"]);
    assert_eq!(window.harness.get_by_label("Music (2)").rect(), row);

    window.harness.hover_at(pos2(900.0, 600.0));
    window.harness.run();
    let expected = ["Band (1)", "Dance (1)", "Music (2)", "No keywords (3)"];
    assert_eq!(options(&window)[..4], expected);
    assert!(has(&window, "Keywords"), "nothing more to list");
}

#[test]
fn a_new_label_does_not_move_what_is_under_the_pointer() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    let place = window.harness.get_by_label("More filters").rect();
    window.harness.hover_at(place.center());
    window.harness.run();
    fixture.write("e.xmp", sidecar(r#"xmp:Label="To print""#));
    window.until_text("Show photos without a label (3)");
    assert!(!has(&window, "Show photos with the label To print (1)"));
    assert_eq!(window.harness.get_by_label("More filters").rect(), place);
    window.harness.hover_at(pos2(900.0, 600.0));
    window.harness.run();
    window.click("Show photos with the label To print (1)");
    assert_eq!(window.shown(), ["e"]);
}

#[test]
fn another_folder_is_listed_at_once_and_in_its_place() {
    let fixture = many_keywords();
    fs::create_dir(fixture.path("other")).unwrap();
    let old = fixture.photo("other/f.jpg", RED);
    let old = fs::File::options().write(true).open(old).unwrap();
    old.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(86_400 * 365 + 43_200))
        .unwrap();
    let mut window = wide(&fixture, 30);
    window.app().go_to(fixture.path("other"));
    show_columns(&mut window, &[Section::DateModified]);
    window.until_text("1971-01-01 (1)");
    let row = window.harness.get_by_label("1971-01-01 (1)").rect();
    let on_rows = row.center() + vec2(0.0, 100.0);
    window.harness.hover_at(on_rows);
    window.harness.run();
    // With so many days that there is a field to find one.
    window.app().go_to(fixture.folder.path().to_owned());
    let days = |window: &Window| -> Vec<_> {
        let nodes = window.harness.query_all_by_role(Role::CheckBox);
        let day = |node: egui_kittest::Node<'_>| {
            let label = node.accesskit_node().label()?;
            label.starts_with("20").then(|| (label, node.rect().min))
        };
        nodes.filter_map(day).collect()
    };
    let start = Instant::now();
    while days(&window).is_empty() {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
    }
    let first = days(&window);
    assert!(!has(&window, "1971-01-01 (0)"));
    window.harness.run();
    assert_eq!(days(&window)[..3], first[..3]);
}

#[test]
fn rows_stay_in_place_while_a_folder_is_read() {
    let names: Vec<String> = (10..40).map(|number| format!("{number}.jpg")).collect();
    let fixture = Fixture::new();
    let image = RgbImage::from_pixel(60, 40, Rgb(RED));
    for (number, name) in names.iter().enumerate() {
        let exif = camera_exif(&format!("Camera {:02}", 30 - number), "Lens", 100);
        fixture.write(name, jpeg(&image, Some(exif)));
    }
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    config.settings.shows_filter = true;
    let mut window = fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 30);
    let header = window.harness.get_by_label("Camera, 30 to read").rect();
    window
        .harness
        .hover_at(header.center_bottom() + vec2(0.0, 60.0));
    window.harness.run();
    gate.open();
    let start = Instant::now();
    let mut seen: Vec<String> = Vec::new();
    while window.app().library.progress() != (30, 30) {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
        let cameras = |label: &String| label.starts_with("Camera ");
        let now: Vec<_> = options(&window).into_iter().filter(cameras).collect();
        assert!(now.starts_with(&seen), "{seen:?} became {now:?}");
        seen = now;
        std::thread::sleep(Duration::from_millis(5));
    }
    window.harness.hover_at(pos2(900.0, 600.0));
    window.until_text("Camera 01 (1)");
}

#[test]
fn after_a_click_in_the_bar_the_keys_are_for_the_photos() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    window.click("More filters");
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["a"]);
    let clicks = [
        "JPEG (5)",
        "Not edited (5)",
        "Keep the filter when another folder is opened",
        "Clear all checks",
    ];
    for (index, name) in clicks.into_iter().enumerate() {
        window.click(name);
        let filter = window.app().filter.clone();
        window.press(Key::ArrowRight);
        assert_eq!(window.selected(), [["b", "c", "d", "e"][index]], "{name}");
        window.press(Key::Num2);
        let rated = window.selected().remove(0);
        assert_eq!(window.rating(&rated), STARS(2), "{name}");
        window.press(Key::Space);
        assert_eq!(window.app().mode, Mode::Loupe, "{name}");
        window.press(Key::Space);
        assert_eq!(window.app().filter, filter, "{name}");
    }
    // Also after a click on what the keyboard was on, or on a title.
    window.harness.get_by_label("JPEG (5)").focus();
    window.harness.run();
    window.click("JPEG (5)");
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    window.press(Key::Space);
    window.harness.get_by_label("Camera").focus();
    window.harness.run();
    window.click("Camera");
    window.click("Move right");
    window.press(Key::ArrowLeft);
    assert_eq!(window.selected(), ["d"]);
    window.harness.get_by_label("Camera").focus();
    window.harness.run();
    window.click("Camera");
    window.click("Camera");
    window.press(Key::ArrowLeft);
    assert_eq!(window.selected(), ["c"]);

    // The button in the toolbar and the one beside it too.
    for name in ["More filters", "Clear all filters"] {
        window.app().filter = Filter::default();
        window.app().filter.toggle(Section::Edits, Value::NotEdited);
        window.app().settings.shows_filter = name == "More filters";
        window.harness.run();
        let label = match name {
            "More filters" => "More filters, 1 checked",
            name => name,
        };
        window.harness.get_by_label(label).focus();
        window.harness.run();
        window.click(label);
        assert!(!window.app().settings.shows_filter);
        window.press(Key::Space);
        assert_eq!(window.app().mode, Mode::Loupe, "{name}");
        window.press(Key::Space);
    }
}

#[test]
fn after_a_click_on_a_star_or_label_the_keys_are_for_the_photos() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    let names = [
        "Show photos with 4 stars (1)",
        "Show photos with the label Red (1)",
    ];
    for (name, stars) in names.into_iter().zip([Key::Num1, Key::Num4]) {
        // Even if the keyboard was there.
        window.harness.get_by_label(name).focus();
        window.harness.run();
        window.click(name);
        assert_eq!(window.shown(), ["b"]);
        window.press(Key::ArrowRight);
        assert_eq!(window.selected(), ["b"]);
        window.press(stars);
        window.press(Key::Space);
        assert_eq!(window.app().mode, Mode::Loupe, "{name}");
        window.press(Key::Space);
        window.click("Clear all filters");
        window.press(Key::Space);
        assert_eq!(window.app().mode, Mode::Loupe, "after the X");
        window.press(Key::Space);
    }
    assert_eq!(window.rating("b"), STARS(4));
}

#[test]
fn all_photos_can_be_selected_after_a_click_in_the_bar() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    window.click("More filters");
    window.harness.get_by_label("JPEG (5)").focus();
    window.harness.run();
    window.click("JPEG (5)");
    window
        .harness
        .key_press_modifiers(Modifiers::COMMAND, Key::A);
    window.harness.run();
    assert_eq!(window.selected(), ["a", "b", "c", "d", "e"]);
    window.click("Not edited (5)");
    window.press(Key::Escape);
    // There is nothing to leave. Neither the checks nor the photos are let go.
    assert_eq!(window.app().filter.count(), 2);
    assert!(window.app().settings.shows_filter);
    assert_eq!(window.selected().len(), 5);
    window.press(Key::ArrowRight);
    assert_eq!(window.selected().len(), 1);
}

#[test]
fn a_key_together_with_a_check_is_for_the_photo_that_was_selected() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    window.click("More filters");
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["a"]);
    let pos = window
        .harness
        .get_by_label("Show photos with 3 stars (1)")
        .rect()
        .center();
    window.harness.event(Event::PointerMoved(pos));
    window.harness.step();
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let key = Event::Key {
        key: Key::Num2,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let events = &mut window.harness.input_mut().events;
    events.extend([button(true), button(false), key]);
    window.harness.run();
    assert_eq!(window.app().filter.count(), 1);
    let ratings = ["a", "b", "c", "d", "e"].map(|name| window.rating(name));
    let expected = [STARS(2), STARS(4), STARS(3), Some(Rating::Rejected), None];
    assert_eq!(ratings, expected);
}

#[test]
fn no_key_changes_a_photo_while_a_menu_of_the_bar_is_open() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    window.press(Key::ArrowRight);
    window.click("More filters");
    for menu in ["Camera", "Add a column"] {
        window.click(menu);
        for key in [Key::Num1, Key::Num0, Key::X, Key::Num7] {
            window.press(key);
        }
        window.press(Key::Escape);
        assert!(!Popup::is_any_open(&window.harness.ctx));
        assert_eq!(window.rating("a"), STARS(5), "{menu}");
    }
    window.press(Key::Num2);
    assert_eq!(window.rating("a"), STARS(2));
}

#[test]
fn tab_reaches_every_check_box() {
    let fixture = many_keywords();
    let mut window = wide(&fixture, 30);
    show_columns(&mut window, &[Section::DateModified, Section::Keywords]);
    window.app().settings.filter_height = 200.0;
    window.harness.run();
    let mut reached = Vec::new();
    for _ in 0..120 {
        window.press(Key::Tab);
        let nodes = window.harness.query_all_by_role(Role::CheckBox);
        let focused = nodes.filter(|node| node.accesskit_node().is_focused());
        for node in focused {
            let bar = window.harness.get_by_label("Clear all checks").rect();
            assert!(node.rect().bottom() <= bar.top() + 1.0, "it is in view");
            reached.extend(node.accesskit_node().label());
        }
    }
    let has = |text: &str| reached.iter().any(|label| label.starts_with(text));
    assert!(
        has("Show photos without a rating") && has("All keywords"),
        "{reached:?}"
    );
    let days = reached.iter().filter(|label| label.starts_with("20"));
    assert_eq!(days.count(), 30);
    assert!(has("Guest 0 ") && has("Guest 40 "), "{reached:?}");
    // Space is for the check box then.
    window.press(Key::Space);
    assert_eq!(window.app().filter.count(), 1);
    assert_eq!(window.app().mode, Mode::Grid);
}

fn click_at(window: &mut Window, pos: Pos2) {
    window.harness.event(Event::PointerMoved(pos));
    window.harness.step();
    for pressed in [true, false] {
        window.harness.event(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        window.harness.step();
    }
}

fn sixty() -> Fixture {
    let names: Vec<String> = (10..70).map(|number| format!("{number}.jpg")).collect();
    Fixture::with(&names.iter().map(String::as_str).collect::<Vec<_>>())
}

/// The window without the folders. It is as high as shows the photos around 30 in
/// whole rows.
fn tall(fixture: &Fixture) -> Window {
    let mut config = fixture.window_config();
    config.settings.shows_folders = false;
    let mut window = Window::new(config, vec2(1200.0, 812.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (60, 60));
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run();
    window
}

fn scroll(window: &mut Window, at: Pos2, by: f32) {
    window.harness.event(Event::PointerMoved(at));
    window.harness.event(Event::MouseWheel {
        source: MouseWheelSource::Unknown,
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, by),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    window.harness.run();
}

/// Where the photos begin.
fn grid_top(window: &Window) -> f32 {
    let path = window
        .harness
        .get_by_label("Go to the parent folder (Cmd+Up)");
    // The margin and the line below it.
    path.rect().bottom() + 4.0
}

#[test]
fn the_grid_stays_where_it_is_when_the_bar_opens_and_closes() {
    let fixture = sixty();
    let mut window = tall(&fixture);
    let from_top = |window: &Window, name: &str| window.cell(name).rect().top() - grid_top(window);
    scroll(&mut window, pos2(600.0, 600.0), -500.0);
    let before = from_top(&window, "30.jpg");
    let top = grid_top(&window);
    window.click("More filters");
    assert!(grid_top(&window) > top + 100.0);
    assert_eq!(from_top(&window, "30.jpg"), before);
    window.click("More filters");
    assert_eq!(from_top(&window, "30.jpg"), before);

    // The focused photo stays in view, even if it was at the lower end.
    window.click_cell("26.jpg", Modifiers::NONE);
    assert!(window.cell("26.jpg").rect().bottom() > 600.0);
    for _ in 0..2 {
        window.click("More filters");
        assert_eq!(window.selected(), ["26"]);
        let cell = window.cell("26.jpg").rect();
        let is_whole = cell.top() > grid_top(&window) && cell.bottom() < 780.0;
        assert!(is_whole, "{cell:?}");
    }

    // One that was out of view is not looked for.
    scroll(&mut window, pos2(600.0, 600.0), 5000.0);
    window.click("More filters");
    window.cell("10.jpg");
}

#[test]
fn scrolling_in_the_bar_does_not_move_the_photos() {
    let fixture = sixty();
    let mut window = tall(&fixture);
    window.click("More filters");
    let place = window.cell("20.jpg").rect();
    for name in [
        "Camera",
        "JPEG (60)",
        "Show photos with 3 stars (0)",
        "Showing all 60",
    ] {
        let at = window.harness.get_by_label(name).rect().center();
        scroll(&mut window, at, -400.0);
        assert_eq!(window.cell("20.jpg").rect(), place, "{name}");
    }
}

/// On the lower edge of the bar.
fn edge(window: &Window) -> Pos2 {
    let clear = window.harness.get_by_label("Clear all checks").rect();
    pos2(300.0, clear.bottom() + 6.0)
}

fn press_at(window: &mut Window, pos: Pos2, pressed: bool) {
    window.harness.event(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
    window.harness.step();
}

/// Moves the lower edge in two steps, and calls `look` after each.
fn drag_and_look(window: &mut Window, by: f32, mut look: impl FnMut(&Window)) {
    let from = edge(window);
    window.harness.run_steps(40);
    window.harness.event(Event::PointerMoved(from));
    window.harness.step();
    press_at(window, from, true);
    for part in [0.5, 1.0] {
        let to = from + vec2(0.0, by * part);
        window.harness.event(Event::PointerMoved(to));
        window.harness.step();
        look(window);
    }
    press_at(window, from + vec2(0.0, by), false);
    window.harness.run();
}

fn drag(window: &mut Window, by: f32) {
    drag_and_look(window, by, |_| {});
}

/// Whether all of the photo is on screen.
fn is_whole(window: &Window, name: &str) -> bool {
    let harness = &window.harness;
    let cell = harness.query_by_role_and_label(Role::ListBoxOption, name);
    cell.is_some_and(|cell| {
        cell.rect().top() >= grid_top(window) - 1.0 && cell.rect().bottom() < 780.0
    })
}

#[test]
fn a_focused_photo_that_is_cut_off_does_not_go_out_of_view() {
    let fixture = sixty();
    let mut window = tall(&fixture);
    scroll(&mut window, pos2(600.0, 600.0), -500.0);
    window.click_cell("25.jpg", Modifiers::NONE);
    assert_eq!(window.selected(), ["25"]);
    let bottom = window.cell("25.jpg").rect().bottom();
    // Only its upper half is on screen.
    let by = 767.0 + window.cell("25.jpg").rect().height() / 2.0 - bottom;
    scroll(&mut window, pos2(600.0, 600.0), by);
    let middle = window.cell("25.jpg").rect().center().y;
    assert!((middle - 767.0).abs() < 1.0, "{middle}");
    window.click("More filters");
    assert!(is_whole(&window, "25.jpg"));
    window.press(Key::Num3);
    assert_eq!(window.rating("25"), STARS(3));
}

#[test]
fn dragging_the_edge_moves_the_photos_only_to_keep_the_focused_one_in_view() {
    let fixture = sixty();
    let mut window = tall(&fixture);
    scroll(&mut window, pos2(600.0, 600.0), -500.0);
    window.click("More filters");
    let from_top = |window: &Window, name: &str| window.cell(name).rect().top() - grid_top(window);
    let whole = |window: &Window| -> Vec<String> {
        let names = (10..70).map(|number| format!("{number}.jpg"));
        names.filter(|name| is_whole(window, name)).collect()
    };
    let first = whole(&window).remove(0);
    let before = from_top(&window, &first);
    for by in [60.0, -60.0] {
        drag_and_look(&mut window, by, |window| {
            assert_eq!(from_top(window, &first), before);
        });
    }
    // In the lowest row that is on screen as a whole.
    let last = whole(&window).pop().unwrap();
    window.click_cell(&last, Modifiers::NONE);
    drag_and_look(&mut window, 200.0, |window| {
        assert!(is_whole(window, &last))
    });
    assert!(window.app().settings.filter_height > 300.0);
    assert!(is_whole(&window, &last));

    // One that was out of view is not looked for.
    drag(&mut window, -200.0);
    scroll(&mut window, pos2(600.0, 600.0), 5000.0);
    drag(&mut window, 100.0);
    window.cell("10.jpg");
}

#[test]
fn the_height_can_be_dragged_within_limits() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    window.click("More filters");
    let start = edge(&window).y;
    drag(&mut window, 50.0);
    assert!((edge(&window).y - start - 50.0).abs() < 1.5);
    assert_eq!(window.app().settings.filter_height, 290.0);
    drag(&mut window, -500.0);
    assert_eq!(window.app().settings.filter_height, 170.0);
    drag(&mut window, 700.0);
    let height = window.app().settings.filter_height;
    let photos = 800.0 - 33.0 - grid_top(&window);
    assert!((height - photos).abs() < 3.0, "{height}, photos {photos}");
    drop(window);

    // It is remembered, even if a small window has no room for it.
    let mut window = Window::new(fixture.window_config(), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (5, 5));
    window.harness.run();
    assert_eq!(window.app().settings.filter_height, height);
    let photos = 600.0 - 33.0 - grid_top(&window);
    // Less the name bar and the toolbar above it.
    let bar = edge(&window).y - 44.0 - 45.0;
    assert!(bar < photos + 3.0 && bar > 200.0, "{bar}, photos {photos}");
    let below = edge(&window);
    click_at(&mut window, below);
    window.harness.run();
    assert_eq!(window.app().settings.filter_height, height, "only a drag");
}

#[test]
fn columns_can_be_changed_moved_added_and_removed() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    let columns = |window: &Window| {
        let titles = Section::ALL.map(Section::title);
        let nodes = titles.iter().filter_map(|title| {
            let node = window.harness.query_by_role_and_label(Role::Button, title);
            Some((node?.rect().left() as i32, *title))
        });
        let mut nodes: Vec<_> = nodes.collect();
        nodes.sort();
        nodes
            .into_iter()
            .map(|(_, title)| title)
            .collect::<Vec<_>>()
    };
    window.click("More filters");
    assert_eq!(
        columns(&window),
        ["Edits", "Sharpness", "File type", "Camera", "Lens", "ISO"]
    );
    window.click("Add a column");
    for title in ["Labels", "Ratings", "Camera"] {
        let offered = window.harness.query_all_by_label(title).count();
        assert_eq!(offered, usize::from(title == "Camera"), "{title}");
    }
    window.click("Orientation");
    for title in ["Edits", "Sharpness"] {
        window.click(title);
        window.click("Remove this column");
    }
    window.click("Camera");
    window.click("Move left");
    window.click("Lens");
    window.click("Date modified");
    window.click("Landscape (5)");
    window.click("JPEG (5)");
    window.click("ISO");
    window.click("Remove this column");
    let expected = ["Camera", "File type", "Date modified", "Orientation"];
    assert_eq!(columns(&window), expected);
    assert_eq!(window.app().filter.count(), 2);

    // A check never stays behind.
    window.click("Orientation");
    window.click("Remove this column");
    window.click("File type");
    window.click("Keywords");
    assert!(!window.app().filter.is_on());
    assert_eq!(window.shown().len(), 5);
    window.click("All keywords");
    window.click("Keywords");
    window.click("Remove this column");
    assert!(!window.app().filter.all_keywords);
    assert_eq!(columns(&window), ["Camera", "Date modified"]);
    window.click("Keep the filter when another folder is opened");
    drop(window);

    let mut window = wide(&fixture, 5);
    assert_eq!(columns(&window), ["Camera", "Date modified"], "still shown");
    assert!(window.app().settings.pins_filter);
    for _ in 0..2 {
        let title = columns(&window)[0];
        window.click(title);
        window.click("Remove this column");
    }
    assert!(columns(&window).is_empty());
    window.click("Add a column");
    window.click("ISO");
    assert_eq!(columns(&window), ["ISO"]);
}

#[test]
fn columns_of_a_later_version_are_kept_but_not_shown() {
    let fixture = five();
    let titles = ["Mood", "Camera", "Labels", "Camera", "ISO"].map(str::to_owned);
    let mut config = fixture.window_config();
    config.settings.filter_columns = titles.into();
    config.settings.shows_filter = true;
    let mut window = fixture.window_with(config);
    window.until("the photos", |app| app.library.progress() == (5, 5));
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run();
    assert!(has(&window, "Camera") && has(&window, "ISO") && !has(&window, "Mood"));
    window.click("ISO");
    window.click("Move left");
    window.click("Camera");
    window.click("Lens");
    let columns = &window.app().settings.filter_columns;
    assert_eq!(*columns, ["Mood", "ISO", "Labels", "Lens"]);
}

#[test]
fn many_columns_scroll_sideways() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    let all = Section::ALL.into_iter().skip(4);
    show_columns(&mut window, &all.collect::<Vec<_>>());
    let right = |window: &Window, name: &str| window.harness.get_by_label(name).rect().right();
    assert!(right(&window, "ISO") > 1200.0);
    window.harness.get_by_label("Add a column").focus();
    window.harness.run();
    assert!(
        right(&window, "Add a column") <= 1200.0,
        "Tab scrolls to it"
    );
    window.click("Add a column");
    window.click("File type");
    assert!(
        right(&window, "File type") <= 1200.0,
        "the new one is in view"
    );
}

#[test]
fn ratings_labels_and_the_bar_are_for_the_grid_only() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    window.click("More filters");
    window.click("Not edited (5)");
    window.click("Show photos with 5 stars (1)");
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    let quick = window.harness.query_by_label_contains("Show photos ");
    assert!(quick.is_none(), "a star there is the rating of the photo");
    assert!(!has(&window, "Not edited (5)"));
    window.harness.get_by_label("Clear all filters");
    window.click("More filters, 1 checked");
    window.press(Key::F);
    let quick = window.harness.query_by_label_contains("Show photos ");
    assert!(quick.is_none(), "a star there is the rating of the photo");
    assert!(!has(&window, "Not edited (5)"));
    window.press(Key::Escape);
    window.press(Key::Escape);
    assert!(has(&window, "Show photos with 5 stars (1)"));
}

/// Clicks on a star of `photo`, where no menu is.
#[track_caller]
fn click_star(window: &mut Window, photo: &str, star: &str) {
    window.harness.run_steps(40);
    let cell = window.cell(photo).rect();
    window.harness.hover_at(cell.center());
    window.harness.run();
    let star = window.harness.get_by_label(star).rect().center();
    click_at(window, star);
    window.harness.run();
}

#[test]
fn the_click_that_closes_a_menu_does_nothing_else() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.path("shoot/sub")).unwrap();
    for name in ["a", "b", "c", "d"] {
        fixture.photo(&format!("shoot/{name}.jpg"), RED);
    }
    // The first part of the path that is surely in view, wherever the computer
    // has its temporary files.
    let parent = fixture.folder.path().file_name().unwrap();
    let parent = parent.to_str().unwrap().to_owned();
    let mut window = fixture.window();
    window.app().open(fixture.path("shoot"));
    window.until("the photos", |app| app.library.progress() == (4, 4));
    window.until("the folder", |app| app.library.folders().len() == 1);
    // Counted again a moment after the last photo.
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run();
    window.press(Key::ArrowRight);
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["a"]);
    window.click("More filters");
    window.app().settings.filter_height = 170.0;
    let is_open = |window: &Window| Popup::is_any_open(&window.harness.ctx);
    type Open<'a> = &'a dyn Fn(&mut Window);
    let menus: [(&str, Open<'_>); 6] = [
        ("column", &|window: &mut Window| window.click("ISO")),
        ("new column", &|window: &mut Window| {
            window.click("Add a column")
        }),
        ("sort", &|window: &mut Window| {
            window.harness.run_steps(40);
            window.harness.get_by_role(Role::ComboBox).click();
            window.harness.run();
        }),
        ("folder in the grid", &|window: &mut Window| {
            window.right_click("sub, folder");
        }),
        ("folder in the tree", &|window: &mut Window| {
            window.harness.run_steps(40);
            let folder = window.cell("Photos");
            folder.click_secondary();
            window.harness.run();
        }),
        ("path", &|window: &mut Window| window.right_click(&parent)),
    ];
    for (name, open) in menus {
        open(&mut window);
        assert!(is_open(&window), "{name}");
        click_star(&mut window, "d.jpg", "4 stars (4)");
        assert!(!is_open(&window), "{name}");
        assert_eq!(window.rating("d"), None, "{name}");
        assert_eq!(window.selected(), ["a"], "{name}");

        open(&mut window);
        window.harness.run_steps(40);
        let folder = window.cell("sub, folder").rect().center();
        // Its own menu can cover a part of it.
        click_at(&mut window, folder - vec2(40.0, 40.0));
        window.harness.run();
        assert_eq!(window.focused_tile(), None, "{name}");
        assert_eq!(window.selected(), ["a"], "{name}");
        window.press(Key::Escape);
    }
    // Nor does it reach the folders in the tree.
    window.right_click("sub, folder");
    window.click("Open the folder Photos");
    assert!(!is_open(&window));
    window.click("Open the folder Photos");
    assert!(has(&window, "Close the folder Photos"));

    // Nor does it leave the folder by the path bar, which would clear the checks.
    let folder = window.app().settings.last_folder.clone();
    for part in [parent.as_str(), "Go to the parent folder (Cmd+Up)"] {
        window.filter_by(&[(Section::Ratings, Value::Missing)]);
        window.right_click("sub, folder");
        window.click(part);
        assert!(!is_open(&window), "{part}");
        assert_eq!(window.app().settings.last_folder, folder, "{part}");
        assert!(window.app().filter.is_on(), "{part}");
    }
    window.app().set_filter(Default::default());
    window.harness.run();

    // Nor does it change the filter.
    window.click("Show photos without a rating (4)");
    for name in [
        "Show photos without a label (4)",
        "JPEG (4)",
        "Clear all checks",
        "Clear all filters",
        "More filters",
    ] {
        window.right_click("sub, folder");
        window.click(name);
        assert!(!is_open(&window), "{name}");
        assert_eq!(window.app().filter.count(), 1, "{name}");
        assert!(window.app().settings.shows_filter, "{name}");
    }
    window.click("Clear all checks");

    // Both halves of the click in one frame.
    window.click("Camera");
    window.harness.run_steps(40);
    let name = window.cell("d.jpg").rect().center();
    window.harness.hover_at(name);
    window.harness.run();
    let click = [true, false].map(|pressed| Event::PointerButton {
        pos: name,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
    window.harness.input_mut().events.extend(click);
    window.harness.run();
    assert!(!is_open(&window));
    assert_eq!(window.selected(), ["a"]);

    // The next click counts again.
    click_star(&mut window, "d.jpg", "4 stars (4)");
    assert_eq!(window.rating("d"), STARS(4));
}

#[test]
fn a_new_filter_shows_which_photo_the_next_key_rates() {
    let names: Vec<String> = (10..70).map(|number| format!("{number}.jpg")).collect();
    let fixture = Fixture::with(&names.iter().map(String::as_str).collect::<Vec<_>>());
    for number in (10..70).filter(|number| number % 2 == 0) {
        let name = format!("{number}.xmp");
        fixture.write(&name, sidecar(r#"xmp:Rating="4""#));
    }
    let mut window = tall(&fixture);
    window.click_cell("11.jpg", Modifiers::NONE);
    for _ in 0..40 {
        window.press(Key::ArrowRight);
    }
    assert_eq!(window.selected(), ["51"]);
    window.click("More filters");
    window.click("Show photos with 4 stars (30)");
    assert_eq!(window.selected(), ["52"]);
    let cell = window.cell("52.jpg, 4 stars");
    let grid = window.harness.ctx.content_rect().shrink2(vec2(0.0, 30.0));
    assert!(grid.contains_rect(cell.rect()), "{:?}", cell.rect());
    window.press(Key::Num1);
    assert_eq!(window.rating("52"), STARS(1));
    assert_eq!(window.rating("51"), None);
}

#[test]
fn photos_that_are_not_read_yet_wait_for_checks_that_need_it() {
    let fixture = Fixture::with(&["a.jpg"]);
    let turned = RgbImage::from_pixel(60, 40, Rgb(RED));
    fixture.write("b.jpg", jpeg(&turned, Some(exif(6))));
    fixture.write("c.jpg", "not a photo");
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 3);
    window.click("More filters");
    assert_eq!(
        options_of(&mut window, &[Section::Orientation]),
        [""; 0],
        "nothing is known yet"
    );
    window.harness.get_by_label("Orientation, 3 to read");
    window.filter_by(&[(Section::Orientation, Value::Portrait)]);
    assert!(window.shown().is_empty());
    let message = "No matches yet, 3 photos left to read";
    window.harness.get_by_label(message);
    // A check that needs no reading is decided.
    window.filter_by(&[(Section::Ratings, Value::Stars(5))]);
    window.harness.get_by_label("No photos match the filter");
    window.filter_by(&[(Section::Orientation, Value::Portrait)]);
    gate.open();
    window.until("the photo", |app| app.selection.visible().len() == 1);
    assert_eq!(window.shown(), ["b"]);
    window.until("the others", |app| app.library.progress() == (3, 3));
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run();
    assert_eq!(window.shown(), ["b"]);
    window.harness.get_by_label("Orientation");
    let expected = ["Landscape (1)", "Portrait (1)", "Unknown (1)"];
    assert_eq!(options(&window), expected);
    window.filter_by(&[(Section::Orientation, Value::Square)]);
    window.harness.get_by_label("No photos match the filter");
}

#[test]
fn a_column_without_options_fills_under_the_pointer() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 2);
    show_columns(&mut window, &[Section::Orientation]);
    let header = window.harness.get_by_label("Orientation, 2 to read").rect();
    window
        .harness
        .hover_at(header.center_bottom() + vec2(0.0, 12.0));
    window.harness.run();
    gate.open();
    window.until("the photos", |app| app.library.progress() == (2, 2));
    window.until_text("Landscape (2)");
}

#[test]
fn shapes_are_those_after_rotation_and_crop() {
    let fixture = Fixture::with(&["plain.jpg", "cropped.jpg", "turned.jpg", "both.jpg"]);
    let turned = RgbImage::from_pixel(60, 40, Rgb(RED));
    fixture.write("camera.jpg", jpeg(&turned, Some(exif(6))));
    // The sidecar has the last word.
    fixture.write("back.jpg", jpeg(&turned, Some(exif(6))));
    fixture.write("back.xmp", sidecar(r#"tiff:Orientation="1""#));
    fixture.write("cropped.xmp", sidecar(CROP));
    fixture.write("turned.xmp", sidecar(r#"tiff:Orientation="8""#));
    let both = format!(r#"tiff:Orientation="6" {CROP}"#);
    fixture.write("both.xmp", sidecar(&both));
    let mut window = wide(&fixture, 6);
    let mut shown = |section, value| {
        window.filter_by(&[(section, value)]);
        window.shown()
    };
    use Section::{AspectRatio, Orientation};
    assert_eq!(
        shown(Orientation, Value::Landscape),
        ["back", "both", "plain"]
    );
    assert_eq!(
        shown(Orientation, Value::Portrait),
        ["camera", "cropped", "turned"]
    );
    assert_eq!(shown(AspectRatio, Value::Ratio(4, 3)), ["both", "cropped"]);
    let expected = ["Landscape (3)", "Portrait (3)", "4:3 (2)", "3:2 (4)"];
    assert_eq!(
        options_of(&mut window, &[Orientation, AspectRatio]),
        expected
    );
}

#[test]
fn cameras_lenses_and_iso_come_from_the_files() {
    let fixture = Fixture::with(&["none.jpg"]);
    let image = RgbImage::from_pixel(60, 40, Rgb(RED));
    for (name, camera, lens, iso) in [
        ("a", "Camera 10", "Wide lens", 1600),
        ("b", "Camera 2", "Wide lens", 200),
        ("c", "Camera 10", "Long lens", 1600),
    ] {
        let exif = camera_exif(camera, lens, iso);
        fixture.write(&format!("{name}.jpg"), jpeg(&image, Some(exif)));
    }
    let mut window = wide(&fixture, 4);
    window.click("More filters");
    let sections = [Section::Camera, Section::Lens, Section::Iso];
    let expected = [
        "Camera 2 (1)",
        "Camera 10 (2)",
        "Unknown (1)",
        "Long lens (1)",
        "Wide lens (2)",
        "Unknown (1)",
        "200 (1)",
        "1600 (2)",
        "Unknown (1)",
    ];
    assert_eq!(options_of(&mut window, &sections), expected);
    window.click("Camera 10 (2)");
    assert_eq!(window.shown(), ["a", "c"]);
    window.click("Wide lens (2)");
    assert_eq!(window.shown(), ["a"]);
    window.click("200 (1)");
    assert!(window.shown().is_empty());
}

#[test]
fn aperture_shutter_speed_and_focal_length_come_from_the_files() {
    let fixture = Fixture::with(&["none.jpg"]);
    let image = RgbImage::from_pixel(60, 40, Rgb(RED));
    for (name, aperture, shutter, focal) in [
        ("a", (28, 10), (1, 200), (235, 10)),
        ("b", (28_284, 10_000), (10, 1998), (24, 1)),
        ("c", (11, 1), (25, 10), (85, 1)),
        ("d", (95, 100), (1, 8000), (600, 1)),
        ("bulb", (0, 1), (0, 1), (0, 1)),
    ] {
        let exposure = Exposure {
            shutter: Some(shutter),
            aperture: Some(aperture),
            focal: Some(focal),
            program: (name == "bulb").then_some(9),
        };
        let exif = exposure_exif("Camera", "Lens", 100, &exposure);
        fixture.write(&format!("{name}.jpg"), jpeg(&image, Some(exif)));
    }
    let mut window = wide(&fixture, 6);
    window.click("More filters");
    // They are offered, but not shown at first.
    assert!(!has(&window, "Aperture"));
    window.click("Add a column");
    for title in ["Aperture", "Shutter speed", "Focal length"] {
        assert!(has(&window, title), "{title}");
    }
    window.click("Aperture");
    assert!(has(&window, "F2.8 (2)"));
    let columns = &window.app().settings.filter_columns;
    assert_eq!(columns.last().unwrap(), "Aperture");
    let sections = [Section::Aperture, Section::Shutter, Section::Focal];
    let expected = [
        "F0.95 (1)",
        "F2.8 (2)",
        "F11 (1)",
        "Unknown (2)",
        "1/8000 (1)",
        "1/200 (2)",
        "2.5 s (1)",
        "Bulb (1)",
        "Unknown (1)",
        "24 to 49 mm (2)",
        "50 to 99 mm (1)",
        "400 mm and longer (1)",
        "24 mm (2)",
        "85 mm (1)",
        "600 mm (1)",
        "Unknown (2)",
    ];
    assert_eq!(options_of(&mut window, &sections), expected);
    window.click("24 to 49 mm (2)");
    window.click("85 mm (1)");
    assert_eq!(window.shown(), ["a", "b", "c"]);
    window.click("1/200 (2)");
    assert_eq!(window.shown(), ["a", "b"]);
    window.click("F11 (1)");
    assert!(window.shown().is_empty());
    window.click("F2.8 (2)");
    assert_eq!(window.shown(), ["a", "b"]);
}

#[test]
fn keywords_and_copyright_come_from_the_sidecar_or_else_the_file() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg", "none.jpg"]);
    let image = RgbImage::from_pixel(60, 40, Rgb(RED));
    let mut exif = b"II*\0\x08\0\0\0\x01\0\x98\x82\x02\0\x0A\0\0\0\x1A\0\0\0\0\0\0\0".to_vec();
    exif.extend(b"From EXIF\0");
    fixture.write("c.jpg", jpeg(&image, Some(exif.clone())));
    fixture.write("d.jpg", jpeg(&image, Some(exif)));
    fixture.write("a.xmp", about(&["Cake", "Dance"], "Someone"));
    fixture.write("b.xmp", about(&["dance"], ""));
    fixture.write("d.xmp", about(&["Cake"], "Someone"));
    let mut window = wide(&fixture, 5);
    window.click("More filters");
    let sections = [Section::Keywords, Section::Copyright];
    let expected = [
        "Cake (2)",
        "Dance (2)",
        "No keywords (2)",
        "From EXIF (1)",
        "Someone (2)",
        "No copyright (2)",
    ];
    assert_eq!(options_of(&mut window, &sections), expected);
    window.click("Cake (2)");
    window.click("Dance (2)");
    assert_eq!(window.shown(), ["a", "b", "d"]);
    window.click("All keywords");
    assert_eq!(window.shown(), ["a"]);
    window.harness.get_by_label_contains("1 of 5 photos");
    window.click("Dance (2)");
    assert_eq!(window.shown(), ["a", "d"]);
    window.click("Clear all checks");
    window.click("Cake (2)");
    window.click("Dance (2)");
    assert_eq!(
        window.shown(),
        ["a", "b", "d"],
        "any of them is enough again"
    );
    window.click("Clear all checks");
    window.click("All keywords");
    window.harness.get_by_label_contains("5 photos  ·");
    let of_all = window.harness.query_by_label_contains("of 5 photos");
    assert!(of_all.is_none(), "that alone hides nothing");
}

#[test]
fn an_unreadable_sidecar_does_not_mean_no_keywords() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    fixture.write("a.xmp", "<x:xmpmeta");
    let mut window = wide(&fixture, 2);
    window.click("More filters");
    let sections = [Section::Keywords, Section::Copyright];
    let expected = [
        "No keywords (1)",
        "Unknown (1)",
        "No copyright (1)",
        "Unknown (1)",
    ];
    assert_eq!(options_of(&mut window, &sections), expected);
    window.click("No keywords (1)");
    assert_eq!(window.shown(), ["b"]);
    fixture.write("a.xmp", about(&["Cake"], "Someone"));
    window.harness.hover_at(pos2(900.0, 500.0));
    window.until_text("Cake (1)");
    window.harness.get_by_label("Someone (1)");
}

#[test]
fn color_modes_come_from_the_files() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    image::GrayImage::new(60, 40)
        .save(fixture.path("gray.png"))
        .unwrap();
    let mut window = wide(&fixture, 3);
    window.click("More filters");
    let expected = ["RGB (2)", "Grayscale (1)"];
    assert_eq!(options_of(&mut window, &[Section::ColorMode]), expected);
    window.click("Grayscale (1)");
    assert_eq!(window.shown(), ["gray"]);
}

/// 300 keywords on 30 photos of different days.
fn many_keywords() -> Fixture {
    let names: Vec<_> = (10..40).map(|number| format!("{number}.jpg")).collect();
    let fixture = Fixture::with(&names.iter().map(String::as_str).collect::<Vec<_>>());
    for (photo, name) in names.iter().enumerate() {
        let keywords: Vec<_> = (0..10)
            .map(|n| format!("Guest {}", photo * 10 + n))
            .collect();
        let keywords: Vec<_> = keywords.iter().map(String::as_str).collect();
        let file = fs::File::options().write(true).open(fixture.path(name));
        let age = Duration::from_secs(photo as u64 * 24 * 60 * 60);
        let modified = std::time::SystemTime::now() - age;
        file.unwrap().set_modified(modified).unwrap();
        fixture.write(&format!("{}.xmp", photo + 10), about(&keywords, ""));
    }
    fixture
}

#[test]
fn one_of_many_options_is_easy_to_find() {
    let fixture = many_keywords();
    let mut window = wide(&fixture, 30);
    window.press(Key::ArrowRight);
    show_columns(&mut window, &[Section::Keywords]);
    assert!(options(&window).len() < 20, "only what is in view");
    let first = window.harness.get_by_label("Guest 0 (1)").rect();
    scroll(&mut window, first.center(), -3000.0);
    assert!(!has(&window, "Guest 0 (1)"));

    let field = window.harness.get_by_role(Role::TextInput);
    field.focus();
    window.harness.run();
    for (text, key) in [("GUEST ", Key::X), ("1", Key::Num1), ("2", Key::Num2)] {
        window.harness.event(Event::Text(text.into()));
        window.press(key);
    }
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(window.rating("10"), None, "what is typed rates nothing");
    let mut expected = vec!["Guest 12 (1)".to_owned()];
    expected.extend((120..130).map(|number| format!("Guest {number} (1)")));
    let listed = options(&window);
    assert!(
        listed.len() > 5 && expected.starts_with(&listed),
        "{listed:?}"
    );
    window.click("Guest 123 (1)");
    assert_eq!(window.shown(), ["22"]);
    window.press(Key::Num3);
    assert_eq!(window.rating("22"), STARS(3), "the click ended the search");

    // One that comes later is found too.
    window.harness.hover_at(pos2(900.0, 600.0));
    fixture.write("11.xmp", about(&["Guest 1234"], ""));
    window.until_text("Guest 1234 (1)");
    assert!(!has(&window, "Guest 13 (0)"));

    // What is checked stays listed.
    window.harness.get_by_role(Role::TextInput).focus();
    window.harness.run();
    window.harness.event(Event::Text("x".into()));
    window.harness.run();
    assert_eq!(options(&window), ["Guest 123 (1)"]);
    window.press(Key::Escape);
    window.press(Key::Num4);
    assert_eq!(window.rating("22"), STARS(4), "Esc gives the keys back");
    window.click("Guest 123 (1)");
    window.harness.get_by_label("Nothing contains this text");
    window.click("More filters");
    window.click("More filters");
    window.harness.get_by_label("Guest 0 (1)");

    // The days have a field too.
    show_columns(&mut window, &[Section::DateModified]);
    let day = options(&window)[1].clone();
    window.harness.get_by_role(Role::TextInput).focus();
    window.harness.run();
    window.harness.event(Event::Text(day[..10].into()));
    window.harness.run();
    assert_eq!(options(&window), [day]);
}

#[test]
fn a_pair_is_listed_as_raw_and_as_jpeg() {
    let fixture = Fixture::with(&["pair.jpg", "single.jpg"]);
    fs::copy(fixture.path("pair.jpg"), fixture.path("pair.cr3")).unwrap();
    let mut window = wide(&fixture, 2);
    window.click("More filters");
    let expected = ["All RAW photos (1)", "CR3 (1)", "JPEG (2)"];
    assert_eq!(options_of(&mut window, &[Section::FileType]), expected);
    window.click("All RAW photos (1)");
    assert_eq!(window.shown(), ["pair"]);
}

#[test]
fn modified_days_are_those_of_the_local_calendar() {
    let fixture = Fixture::with(&["before.jpg", "after.jpg", "older.jpg"]);
    let today = Local::now().date_naive();
    let day = today.checked_sub_days(Days::new(10)).unwrap();
    let eve = day.pred_opt().unwrap();
    let midnight = day.and_time(NaiveTime::MIN).and_local_timezone(Local);
    let midnight = std::time::SystemTime::from(midnight.earliest().unwrap());
    let second = Duration::from_secs(1);
    for (name, time) in [
        ("before.jpg", midnight - second),
        ("after.jpg", midnight + second),
        ("older.jpg", midnight - 3600 * second),
    ] {
        let file = fs::File::options().write(true).open(fixture.path(name));
        file.unwrap().set_modified(time).unwrap();
    }
    let mut window = wide(&fixture, 3);
    window.click("More filters");
    let expected = [format!("{day} (1)"), format!("{eve} (2)")];
    assert_eq!(options_of(&mut window, &[Section::DateModified]), expected);
    window.click(&expected[1]);
    let mut shown = window.shown();
    shown.sort();
    assert_eq!(shown, ["before", "older"]);
}

#[test]
fn only_the_pin_keeps_the_checks_in_another_folder() {
    for is_pinned in [false, true] {
        let fixture = five();
        fs::create_dir(fixture.path("other")).unwrap();
        fixture.photo("other/f.jpg", RED);
        let mut window = wide(&fixture, 5);
        window.click("More filters");
        if is_pinned {
            window.click("Keep the filter when another folder is opened");
        }
        window.click("Show photos with 5 stars (1)");
        // The same folder with more photos is no other one.
        window.app().settings.include_subfolders = true;
        window.app().open(fixture.folder.path().to_owned());
        window.until("all photos", |app| app.library.progress() == (6, 6));
        window.until("the rating", |app| app.selection.visible().len() == 1);
        assert_eq!(window.shown(), ["a"]);

        window.app().go_to(fixture.path("other"));
        window.until("the photo", |app| app.library.progress() == (1, 1));
        std::thread::sleep(Duration::from_millis(350));
        window.harness.run();
        let expected: &[&str] = if is_pinned { &[] } else { &["f"] };
        assert_eq!(window.shown(), expected);
        assert_eq!(window.app().filter.is_on(), is_pinned);
        let listed = options(&window);
        assert_eq!(
            listed,
            [
                "Not edited (1)",
                "Sharp (0)",
                "Blurred (0)",
                "Not sure (1)",
                "JPEG (1)",
                "Unknown (1)",
                "Unknown (1)",
                "Unknown (1)"
            ]
        );
    }
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn real_photos_have_the_shape_of_their_image() {
    let samples = std::env::var_os("CULLER_SAMPLES").expect("CULLER_SAMPLES is not set");
    let fixture = Fixture::new();
    for entry in fs::read_dir(samples).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let name = path.file_name().unwrap().to_owned();
            fs::copy(&path, fixture.folder.path().join(name)).unwrap();
        }
    }
    let mut app = fixture.open();
    let ids = app.until("everything", |library| {
        let (done, all) = library.progress();
        let ids = || {
            library
                .photos()
                .iter()
                .map(|photo| photo.id)
                .collect::<Vec<_>>()
        };
        (library.is_listed() && done == all).then(ids)
    });
    assert!(!ids.is_empty());
    for id in ids {
        let (width, height) = app.library.shown_size(id);
        let image = app.grid(id);
        let ratio = |width: u32, height: u32| width as f32 / height as f32;
        let difference = ratio(width, height) / ratio(image.width, image.height) - 1.0;
        assert!(
            difference.abs() < 0.02,
            "{width} x {height}, off by {difference}"
        );
    }
}
