//! The filter menu, with folders of made-up photos.

mod support;
#[path = "support/window.rs"]
mod window;

use chrono::{Days, Local, NaiveTime};
use culler_core::{Section, SortKey, Value};
use eframe::egui::{
    Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Popup, Pos2,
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

/// The window without the panels, so that the menu is over the photos, once
/// the last sorting is done.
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

/// The check boxes in the menu, from the top.
fn options(window: &Window) -> Vec<String> {
    let boxes = window.harness.query_all_by_role(Role::CheckBox);
    let mut boxes: Vec<_> = boxes
        .filter_map(|node| {
            let label = node.accesskit_node().label()?;
            let is_option = label.ends_with(')');
            is_option.then(|| (node.rect().top().round() as i32, label.to_owned()))
        })
        .collect();
    boxes.sort();
    boxes.into_iter().map(|(_, label)| label).collect()
}

/// The options of `sections`, with all others shut.
fn options_of(window: &mut Window, sections: &[Section]) -> Vec<String> {
    let open = sections.iter().map(|section| section.title().to_owned());
    window.app().settings.open_filter_sections = open.collect();
    window.harness.run();
    options(window)
}

#[test]
fn any_ratings_can_be_checked_and_the_menu_stays_open() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    window.click("Filter");
    let expected = [
        "Red (1)",
        "No label (4)",
        "5 stars (1)",
        "4 stars (1)",
        "3 stars (1)",
        "No rating (1)",
        "Rejected (1)",
        "JPEG (5)",
    ];
    assert_eq!(options(&window), expected);
    window.click("5 stars (1)");
    assert_eq!(window.shown(), ["a"]);
    window.click("3 stars (1)");
    assert_eq!(window.shown(), ["a", "c"]);
    assert_eq!(options(&window), expected, "counts are of the whole folder");
    window.click("4 stars (1)");
    assert_eq!(window.shown(), ["a", "b", "c"]);
    window.click("Red (1)");
    assert_eq!(window.shown(), ["b"]);
    window.click("Red (1)");
    window.click("4 stars (1)");
    assert_eq!(window.shown(), ["a", "c"]);
    window.press(Key::Escape);
    assert!(options(&window).is_empty());
    assert_eq!(window.shown(), ["a", "c"]);
    window.harness.get_by_label("5 stars, 3 stars");
    window.harness.get_by_label_contains("2 of 5 photos");
}

#[test]
fn every_x_shows_all_photos_again() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    assert!(!has(&window, "Clear the filter"));
    window.click("Filter");
    window.click("No rating (1)");
    assert_eq!(window.shown(), ["e"]);
    window.click("Clear all checks");
    assert_eq!(window.shown().len(), 5);
    window.click("Rejected (1)");
    window.press(Key::Escape);
    assert_eq!(window.shown(), ["d"]);
    window.click("Clear the filter");
    assert_eq!(window.shown().len(), 5);
    assert!(!has(&window, "Clear the filter"));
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
    window.click("Filter");
    let listed = options(&window);
    assert!(listed.contains(&"5 stars (2)".into()), "{listed:?}");
    assert!(listed.contains(&"3 stars (0)".into()), "{listed:?}");
    window.click("3 stars (0)");
    assert!(
        has(&window, "3 stars (0)"),
        "not while it is under the pointer"
    );
    window.press(Key::Escape);
    // Without photos and without a check, it is gone.
    window.click("Filter");
    let listed = options(&window);
    assert!(!listed.iter().any(|text| text.starts_with("3 stars")));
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
    std::thread::sleep(Duration::from_millis(400));
    window.harness.run();
    assert_eq!(window.shown(), ["a", "b", "c"]);
    let counted = window.app().recounts();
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
    let mut window = wide(&fixture, 5);
    window.click("Filter");
    let row = window.harness.get_by_label("3 stars (1)").rect();
    window.harness.hover_at(row.center());
    window.harness.run();
    fixture.write("e.xmp", sidecar(r#"xmp:Rating="2" xmp:Label="Yellow""#));
    window.until_text("No rating (0)");
    let listed = options(&window);
    let is_new = |text: &&String| text.starts_with("Yellow") || text.starts_with("2 stars");
    assert_eq!(listed.iter().find(is_new), None);
    assert_eq!(window.harness.get_by_label("3 stars (1)").rect(), row);
    window.harness.get_by_label("Ratings, more to list");
    window.click("3 stars (1)");
    assert_eq!(window.shown(), ["c"]);

    window.harness.hover_at(pos2(900.0, 500.0));
    window.harness.run();
    let expected = [
        "Red (1)",
        "Yellow (1)",
        "No label (3)",
        "5 stars (1)",
        "4 stars (1)",
        "3 stars (1)",
        "2 stars (1)",
        "No rating (0)",
        "Rejected (1)",
        "JPEG (5)",
    ];
    assert_eq!(options(&window), expected);
    assert!(has(&window, "Ratings"), "nothing more to list");
    window.press(Key::Escape);
    window.click("Filter");
    assert!(!has(&window, "No rating (0)"));
}

#[test]
fn no_key_changes_a_photo_while_the_menu_is_open() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    window.press(Key::ArrowRight);
    window.click("Filter");
    window.click("4 stars (1)");
    // The checked photo is the only one left, and is highlighted now.
    assert_eq!(window.selected(), ["b"]);
    for key in [Key::Num1, Key::Num0, Key::X, Key::Num7] {
        window.press(key);
    }
    window.press_physical(Key::Quote, Key::Num3);
    // The key comes together with the click that closes the menu.
    let below = window.harness.get_by_label("Clear all checks").rect();
    let outside = below.left_bottom() + vec2(-100.0, 60.0);
    window.harness.event(Event::PointerMoved(outside));
    window.harness.step();
    let click = [true, false].map(|pressed| Event::PointerButton {
        pos: outside,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
    let key = Event::Key {
        key: Key::Num1,
        physical_key: Some(Key::Num1),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let events = &mut window.harness.input_mut().events;
    events.extend(click);
    events.push(key);
    window.harness.run();
    assert!(options(&window).is_empty(), "it is closed");
    assert_eq!(window.rating("a"), STARS(5));
    assert_eq!(window.rating("b"), STARS(4));
    assert_eq!(window.selected(), ["b"]);
    window.press(Key::Num2);
    assert_eq!(window.rating("b"), STARS(2));
    assert_eq!(window.rating("a"), STARS(5));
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

#[test]
fn clicks_and_scrolling_in_the_menu_do_not_reach_the_photos() {
    let names: Vec<String> = (10..70).map(|number| format!("{number}.jpg")).collect();
    let fixture = Fixture::with(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let mut window = wide(&fixture, 60);
    window.press(Key::ArrowRight);
    window.click("Filter");
    let top = window.harness.get_by_label("Labels").rect();
    let bottom = window.harness.get_by_label("Clear all checks").rect();
    let photo = window.cell("15.jpg").rect();
    let before: Vec<_> = window.shown();
    // Everywhere from edge to edge, twice in a row, also between the controls.
    let mut is_over_photos = false;
    for x in [top.left() - 3.0, top.center().x, top.right() - 3.0] {
        let mut y = top.top() - 3.0;
        while y < bottom.bottom() + 3.0 {
            click_at(&mut window, pos2(x, y));
            click_at(&mut window, pos2(x, y));
            is_over_photos |= photo.top() < y;
            y += 9.0;
        }
    }
    assert!(is_over_photos);
    assert!(has(&window, "Labels"), "it is still open");
    assert_eq!(window.selected(), ["10"]);
    assert_eq!(window.app().mode, culler_app::app::Mode::Grid);
    assert!(before.iter().all(|name| window.rating(name).is_none()));

    window.app().set_filter(Default::default());
    window.harness.run();
    let place = window.cell("20.jpg").rect();
    window.harness.event(Event::PointerMoved(top.center()));
    window.harness.event(Event::MouseWheel {
        source: MouseWheelSource::Unknown,
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, -400.0),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    window.harness.run();
    assert_eq!(window.cell("20.jpg").rect(), place);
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
    let fixture = Fixture::with(&["a.jpg", "b.jpg", "c.jpg", "d.jpg"]);
    fs::create_dir(fixture.path("sub")).unwrap();
    let mut window = fixture.loaded_window(4);
    window.until("the folder", |app| app.library.folders().len() == 1);
    window.press(Key::ArrowRight);
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["a"]);
    let is_open = |window: &Window| Popup::is_any_open(&window.harness.ctx);
    type Open = fn(&mut Window);
    let menus: [(&str, Open); 5] = [
        ("filter", |window| window.click("Filter")),
        ("sort", |window| {
            window.harness.run_steps(40);
            window.harness.get_by_role(Role::ComboBox).click();
            window.harness.run();
        }),
        ("folder in the grid", |window| {
            window.right_click("sub, folder");
        }),
        ("folder in the tree", |window| {
            window.harness.run_steps(40);
            let folder = window.cell("Photos");
            folder.click_secondary();
            window.harness.run();
        }),
        ("path", |window| window.right_click("var")),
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
    for part in ["var", "Go to the parent folder (Cmd+Up)"] {
        window.filter_by(&[(Section::Ratings, Value::Missing)]);
        window.right_click("sub, folder");
        window.click(part);
        assert!(!is_open(&window), "{part}");
        assert_eq!(window.app().settings.last_folder, folder, "{part}");
        assert!(window.app().filter.is_on(), "{part}");
    }
    window.app().set_filter(Default::default());
    window.harness.run();

    // Both halves of the click in one frame.
    window.click("Filter");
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
    let mut window = wide(&fixture, 60);
    window.click_cell("11.jpg", Modifiers::NONE);
    for _ in 0..40 {
        window.press(Key::ArrowRight);
    }
    assert_eq!(window.selected(), ["51"]);
    window.click("Filter");
    window.click("4 stars (30)");
    window.press(Key::Escape);
    assert_eq!(window.selected(), ["52"]);
    let cell = window.cell("52.jpg, 4 stars");
    let grid = window.harness.ctx.content_rect().shrink2(vec2(0.0, 30.0));
    assert!(grid.contains_rect(cell.rect()), "{:?}", cell.rect());
    window.press(Key::Num1);
    assert_eq!(window.rating("52"), STARS(1));
    assert_eq!(window.rating("51"), None);
}

#[test]
fn a_long_menu_uses_the_height_of_the_window() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    let all = Section::ALL.map(|section| section.title().to_owned());
    window.app().settings.open_filter_sections = all.into();
    window.click("Filter");
    let bottom = window
        .harness
        .get_by_label("Clear all checks")
        .rect()
        .bottom();
    assert!((740.0..800.0).contains(&bottom), "{bottom} of 800");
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
    window.click("Filter");
    assert_eq!(
        options_of(&mut window, &[Section::Orientation]),
        [""; 0],
        "nothing is known yet"
    );
    window.harness.get_by_label("Orientation, 3 left to read");
    window.harness.get_by_label("Ratings");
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
fn a_section_opened_too_early_fills_under_the_pointer() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 2);
    window.click("Filter");
    window.click("Orientation, 2 left to read");
    let header = "Orientation, 2 left to read";
    let header = window.harness.get_by_label(header).rect();
    window.harness.hover_at(header.center());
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
    window.click("Filter");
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
    window.click("Filter");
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
    window.click("Filter");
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
    window.click("Filter");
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
    window.click("Filter");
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
fn one_of_many_keywords_is_easy_to_find_and_the_section_to_shut() {
    let fixture = many_keywords();
    let mut window = Window::new(fixture.window_config(), vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (30, 30));
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run();
    window.click("Filter");
    window.app().settings.open_filter_sections =
        ["Keywords", "Date modified"].map(str::to_owned).into();
    window.harness.run();
    let start = window.harness.get_by_label("Keywords").rect();
    let scroll = |window: &mut Window, by: f32| {
        window.harness.hover_at(start.center());
        window.harness.event(Event::MouseWheel {
            source: MouseWheelSource::Unknown,
            unit: MouseWheelUnit::Point,
            delta: vec2(0.0, by),
            phase: TouchPhase::Move,
            modifiers: Modifiers::NONE,
        });
        window.harness.run();
    };
    scroll(&mut window, -3000.0);
    // The header is still there, and what is below it cannot be clicked.
    let header = window.harness.get_by_label("Keywords").rect();
    let list_top = header.top();
    let field = window.harness.get_by_role(Role::TextInput).rect();
    assert!((header.bottom()..header.bottom() + 10.0).contains(&field.top()));
    assert!(list_top < start.top(), "{list_top}");
    click_at(&mut window, header.center());
    window.harness.run();
    assert!(!window.app().filter.is_on());
    assert!(!has(&window, "Guest 0 (1)"), "it is shut");
    let header = window.harness.get_by_label("Keywords").rect();
    let below = window.harness.get_by_label("Clear all checks").rect();
    assert!(header.top() >= list_top && header.bottom() < below.top());

    window.click("Keywords");
    scroll(&mut window, -3000.0);
    let field = window.harness.get_by_role(Role::TextInput);
    field.focus();
    window.harness.run();
    window.harness.event(Event::Text("GUEST 12".into()));
    window.harness.run();
    window.click("Date modified");
    let mut expected = vec!["Guest 12 (1)".to_owned()];
    expected.extend((120..130).map(|number| format!("Guest {number} (1)")));
    assert_eq!(options(&window), expected);
    let first = window.harness.get_by_label("Guest 12 (1)").rect();
    let field = window.harness.get_by_role(Role::TextInput).rect();
    assert!(first.top() >= field.bottom(), "the first one is in view");
    window.click("Guest 123 (1)");
    assert_eq!(window.shown(), ["22"]);
    // What is checked stays listed.
    window.harness.get_by_role(Role::TextInput).focus();
    window.harness.run();
    window.harness.event(Event::Text("x".into()));
    window.harness.run();
    assert_eq!(options(&window), ["Guest 123 (1)"]);
    assert_eq!(window.rating("22"), None);
    window.click("Guest 123 (1)");
    window.harness.get_by_label("Clear all checks");
    assert!(options(&window).is_empty());
    window.press(Key::Escape);
    window.click("Filter");
    assert_eq!(options(&window).len(), 300, "the text is gone");
}

#[test]
fn a_pair_is_listed_as_raw_and_as_jpeg() {
    let fixture = Fixture::with(&["pair.jpg", "single.jpg"]);
    fs::copy(fixture.path("pair.jpg"), fixture.path("pair.cr3")).unwrap();
    let mut window = wide(&fixture, 2);
    window.click("Filter");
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
    window.click("Filter");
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
        window.click("Filter");
        if is_pinned {
            window.click("Keep the filter when another folder is opened");
        }
        window.click("5 stars (1)");
        window.press(Key::Escape);
        // The same folder with more photos is no other one.
        window.app().settings.include_subfolders = true;
        window.app().open(fixture.folder.path().to_owned());
        window.until("all photos", |app| app.library.progress() == (6, 6));
        window.until("the rating", |app| app.selection.visible().len() == 1);
        assert_eq!(window.shown(), ["a"]);

        window.app().go_to(fixture.path("other"));
        window.until("the photo", |app| app.library.progress() == (1, 1));
        window.harness.run();
        let expected: &[&str] = if is_pinned { &[] } else { &["f"] };
        assert_eq!(window.shown(), expected);
        assert_eq!(window.app().filter.is_on(), is_pinned);
        window.click("Filter");
        assert_eq!(has(&window, "5 stars (0)"), is_pinned);
    }
}

#[test]
fn open_sections_and_the_pin_are_remembered() {
    let fixture = five();
    let mut window = wide(&fixture, 5);
    window.click("Filter");
    assert!(has(&window, "5 stars (1)") && !has(&window, "Not edited (5)"));
    window.click("5 stars (1)");
    window.click("Ratings");
    assert!(!has(&window, "5 stars (1)"));
    window.harness.get_by_label("Ratings, 1 checked");
    window.click("Edits");
    assert!(has(&window, "Not edited (5)"));
    window.click("Keep the filter when another folder is opened");
    window.press(Key::Escape);
    drop(window);

    let mut window = wide(&fixture, 5);
    window.click("Filter");
    assert!(has(&window, "Not edited (5)") && has(&window, "JPEG (5)"));
    assert!(!has(&window, "5 stars (1)"));
    window
        .harness
        .get_by_label("Clear the filter when another folder is opened");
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
