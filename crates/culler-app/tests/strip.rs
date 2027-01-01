//! The filmstrip: the highlighted photo fills the space, and the thumbnails stand
//! in one row below it.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::{Config, Mode};
use culler_app::command::Command;
use culler_app::settings::View;
use culler_core::{Section, Value};
use eframe::egui::accesskit::Role;
use eframe::egui::{
    Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, Rect, TouchPhase,
    Vec2, vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use support::exif::Exif;
use support::*;
use window::{CMD, Window};

const STRIP: &str = "Filmstrip";
const GALLERY: &str = "Gallery";
const ONLY: &str = "Thumbnails only";
const NOTHING: &str = "No photo is selected";

/// Photos large enough to be zoomed, called p000 and so on.
fn photos(count: usize) -> Fixture {
    let fixture = Fixture::new();
    let image = jpeg(&RgbImage::from_pixel(1800, 1200, Rgb(RED)), None);
    for n in 0..count {
        fixture.write(&format!("p{n:03}.jpg"), &image);
    }
    fixture
}

/// Small ones.
fn many(count: usize) -> Fixture {
    let fixture = Fixture::new();
    let image = jpeg(&RgbImage::from_pixel(8, 8, Rgb(RED)), None);
    for n in 0..count {
        fixture.write(&format!("p{n:03}.jpg"), &image);
    }
    fixture
}

/// a, then a burst of s0 to s3, then z. The best of the burst is s1.
fn burst() -> Fixture {
    let fixture = Fixture::new();
    let image = RgbImage::from_pixel(60, 40, Rgb(RED));
    let times = [
        ("a", 0),
        ("s0", 9000),
        ("s1", 9200),
        ("s2", 9400),
        ("s3", 9600),
        ("z", 30_000),
    ];
    for (name, millis) in times {
        let bytes = jpeg(&image, Some(Exif::at(millis).bytes()));
        fixture.write(&format!("{name}.jpg"), bytes);
    }
    fixture.write("s1.xmp", sidecar(r#"xmp:Rating="4""#));
    fixture
}

fn stacked(fixture: &Fixture) -> Window {
    let mut window = fixture.window();
    window.until("the stack", |app| {
        app.library.progress() == (6, 6) && app.selection.visible().len() == 3
    });
    settle(&mut window);
    window
}

/// Until the last sorting is done.
fn settle(window: &mut Window) {
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run_steps(6);
}

/// The strip, which highlights the first photo.
fn strip(fixture: &Fixture, count: usize) -> Window {
    let mut window = fixture.loaded_window(count);
    settle(&mut window);
    window.click(STRIP);
    assert_eq!(window.selected().len(), 1);
    window
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_all_by_label_contains(text).count() > 0
}

fn cells(window: &Window) -> Vec<(String, Rect)> {
    let cells = window.harness.query_all_by_role(Role::ListBoxOption);
    let named = cells.map(|cell| (cell.accesskit_node().label().unwrap(), cell.rect()));
    // Not the folders in the panel.
    named.filter(|(name, _)| name.contains(".jpg")).collect()
}

fn cell(window: &Window, name: &str) -> Rect {
    let start = format!("{name}.");
    let cells = cells(window);
    let found = cells.iter().find(|(label, _)| label.starts_with(&start));
    found.unwrap_or_else(|| panic!("no {name} in {cells:?}")).1
}

/// The large photo: its name and where it is.
fn large(window: &Window) -> Option<(String, Rect)> {
    let images = window.harness.query_all_by_role(Role::Image);
    let named = images.map(|it| (it.accesskit_node().label().unwrap_or_default(), it.rect()));
    named
        .filter_map(|(name, rect)| Some((name.strip_prefix("Photo ")?.to_owned(), rect)))
        .next()
}

#[track_caller]
fn assert_large(window: &Window, name: &str) {
    let shown = large(window).map(|(name, _)| name);
    assert_eq!(shown.as_deref(), Some(format!("{name}.jpg").as_str()));
}

#[track_caller]
fn assert_in_view(window: &Window, name: &str) {
    let (cell, room) = (cell(window, name), large(window).unwrap().1);
    let is_inside = cell.left() >= room.left() && cell.right() <= room.right();
    assert!(is_inside, "{name}: {cell:?} {room:?}");
}

fn wheel(window: &mut Window, at: Pos2, unit: MouseWheelUnit, delta: Vec2) {
    window.harness.hover_at(at);
    window.harness.step();
    window.harness.event(Event::MouseWheel {
        unit,
        delta,
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source: MouseWheelSource::Unknown,
    });
    window.harness.run_steps(12);
}

/// All of them in one frame.
fn keys(window: &mut Window, keys: &[Key]) {
    for &key in keys {
        for pressed in [true, false] {
            window.harness.input_mut().events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
        }
    }
    window.harness.step();
}

#[test]
fn the_highlighted_photo_is_large_above_one_row_of_thumbnails() {
    let fixture = photos(5);
    let mut window = strip(&fixture, 5);
    assert_eq!(window.app().settings.view, View::Filmstrip);
    assert_large(&window, "p000");
    let photo = large(&window).unwrap().1;
    let all = cells(&window);
    assert!(all.len() >= 4, "{all:?}");
    for (name, rect) in &all {
        assert_eq!(rect.top(), all[0].1.top(), "{name}");
        assert!(rect.top() >= photo.bottom(), "{name}");
    }
    for pair in all.windows(2) {
        assert!(pair[1].1.left() > pair[0].1.right());
    }
    assert!(photo.height() > 2.0 * all[0].1.height());
    // It is a place to be: the filters are still there.
    assert!(has(&window, "Add a group"));

    window.press(Key::ArrowRight);
    assert_large(&window, "p001");
    window.press(Key::ArrowLeft);
    window.press(Key::ArrowDown);
    assert_large(&window, "p001");
    window.click_cell("p003.jpg", Modifiers::NONE);
    assert_large(&window, "p003");
    window.press_with(Modifiers::SHIFT, Key::ArrowLeft);
    assert_eq!(window.selected(), ["p002", "p003"]);
    window.press(Key::Num2);
    for (name, stars) in [("p001", None), ("p002", Some(2)), ("p003", Some(2))] {
        assert_eq!(window.rating(name), stars.map(Rating::Stars), "{name}");
    }
}

#[test]
fn the_view_is_remembered() {
    let fixture = photos(2);
    let mut window = strip(&fixture, 2);
    window.until("the settings", |app| {
        app.settings.view == View::Filmstrip && fixture.settings_file().is_file()
    });
    let start = Instant::now();
    while !fs::read_to_string(fixture.settings_file()).is_ok_and(|text| text.contains(STRIP)) {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(window);
    let mut window = fixture.loaded_window(2);
    assert_eq!(window.app().settings.view, View::Filmstrip);
    assert_large(&window, "p000");
}

#[test]
fn loupe_full_screen_and_compare_have_no_strip_and_lead_back_to_it() {
    let fixture = photos(4);
    let mut window = strip(&fixture, 4);
    window.press_with(Modifiers::SHIFT, Key::ArrowRight);
    for (key, mode) in [
        (Key::Space, Mode::Loupe),
        (Key::F, Mode::Loupe),
        (Key::C, Mode::Compare),
    ] {
        window.press(key);
        assert_eq!(window.app().mode, mode, "{key:?}");
        assert!(cells(&window).is_empty(), "{key:?}");
        window.press(key);
        assert_eq!(window.app().mode, Mode::Grid);
        assert_large(&window, "p001");
        assert_eq!(cells(&window).len(), 4);
    }
    window.click_cell("p002.jpg", Modifiers::NONE);
    window.press(Key::Space);
    // Either view can be chosen from there, and the photo stays.
    window.click(GALLERY);
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(large(&window), None);
    assert_eq!(window.selected(), ["p002"]);
    window.press(Key::Space);
    window.click(STRIP);
    assert_large(&window, "p002");
}

#[test]
fn the_large_photo_works_as_in_the_loupe() {
    let fixture = photos(3);
    let mut window = strip(&fixture, 3);
    // The next one is made ready too.
    window.until("the large images", |app| {
        let ids = app.selection.visible()[..2].to_vec();
        let is_there = |id| app.library.has_image(id, Size::Large, Look::Edited);
        ids.into_iter().all(is_there) && app.loupe_view().is_some()
    });
    window.harness.run();
    let is_fit = |window: &mut Window| window.app().loupe_view().unwrap().is_fit();
    assert!(is_fit(&mut window));
    window.press(Key::Z);
    assert!(!is_fit(&mut window));
    assert!(has(&window, "Zoomed area"));
    window.press(Key::Z);
    assert!(is_fit(&mut window));
    let middle = large(&window).unwrap().1.center();
    wheel(&mut window, middle, MouseWheelUnit::Line, vec2(0.0, 2.0));
    assert!(!is_fit(&mut window));
    // What is said for a moment stands on the photo.
    window.press(Key::Z);
    window.harness.run_steps(8);
    window.harness.hover_at(middle);
    for pressed in [true, false] {
        window.harness.event(Event::PointerButton {
            pos: middle,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        window.harness.step();
    }
    assert!(!is_fit(&mut window), "a click zooms in");
    window.press(Key::ArrowRight);
    assert_large(&window, "p001");
    window.press(Key::W);
    assert!(has(&window, "Pure white"));
    // Nothing of it is left in the gallery.
    window.click(GALLERY);
    assert!(window.app().loupe_view().is_none());
    assert_eq!(window.app().loupe_textures(), 0);
}

#[test]
fn the_wheel_scrolls_the_strip_and_zooms_only_over_the_photo() {
    let fixture = photos(30);
    let mut window = strip(&fixture, 30);
    window.until("the size", |app| app.loupe_view().is_some());
    let before = cell(&window, "p001");
    for delta in [vec2(0.0, -150.0), vec2(-150.0, 0.0)] {
        let left = cell(&window, "p002").left();
        wheel(&mut window, before.center(), MouseWheelUnit::Point, delta);
        let moved = left - cell(&window, "p002").left();
        assert!(moved > 100.0, "{delta:?}: {moved}");
    }
    assert!(window.app().loupe_view().unwrap().is_fit());
    assert_large(&window, "p000");
    assert_eq!(window.selected(), ["p000"]);
    // A key is for the highlighted photo, which comes back into view.
    window.press(Key::Num3);
    assert_eq!(window.rating("p000"), Some(Rating::Stars(3)));
    assert_in_view(&window, "p000");
}

#[test]
fn a_key_counts_only_for_a_photo_that_has_been_drawn() {
    let fixture = photos(4);
    let mut window = strip(&fixture, 4);
    keys(&mut window, &[Key::ArrowRight, Key::Num5]);
    assert_eq!(window.selected(), ["p001"]);
    window.harness.run_steps(2);
    assert!(has(&window, "came too early"));
    for name in ["p000", "p001"] {
        assert_eq!(window.rating(name), None, "{name}");
    }
    keys(&mut window, &[Key::Num5]);
    assert_eq!(window.rating("p001"), Some(Rating::Stars(5)));
    // Going on after a rating is no other thing.
    window.app().settings.auto_advance = true;
    keys(&mut window, &[Key::Num4, Key::Num3]);
    assert_eq!(window.rating("p001"), Some(Rating::Stars(4)));
    assert_eq!(window.rating("p002"), None);
    assert_large(&window, "p002");
}

#[test]
fn only_thumbnails_near_the_visible_ones_are_asked_for() {
    let fixture = many(120);
    // Without the gallery before it.
    let mut config = fixture.window_config();
    config.settings.view = View::Filmstrip;
    let mut window = fixture.window_with(config);
    window.until("the photos", |app| app.library.progress() == (120, 120));
    settle(&mut window);
    for _ in 0..3 {
        window.press(Key::ArrowRight);
    }
    // Gone past, and what was drawn is there.
    let room = large(&window).unwrap().1.x_range();
    let cells = cells(&window);
    let is_in_view = |(_, cell): &&(String, Rect)| cell.x_range().intersects(room);
    let on_screen = cells.iter().filter(is_in_view).count();
    assert!((3..10).contains(&on_screen), "{on_screen}");
    window.until("the images", |app| {
        let ids = app.selection.visible().to_vec();
        let is_there = |id| app.library.has_image(id, Size::Grid, Look::Edited);
        ids.into_iter().take(on_screen).all(is_there)
    });
    window.harness.run_steps(6);
    let ids = window.app().selection.visible().to_vec();
    let library = &mut window.app().library;
    let mut count = |size| {
        let is_there = |id: &&PhotoId| {
            library.has_image(**id, size, Look::Edited)
                || library.is_on_its_way(**id, size, Look::Edited)
        };
        ids.iter().filter(is_there).count()
    };
    let (small, large) = (count(Size::Grid), count(Size::Large));
    assert!(small <= on_screen + 1, "{small} of {on_screen}");
    // The photo, those gone past, and the next one.
    assert!(large <= 5, "{large}");
}

#[test]
fn every_photo_of_a_closed_stack_is_in_the_strip() {
    let fixture = burst();
    let mut window = stacked(&fixture);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.click(STRIP);
    assert_eq!(window.shown(), ["a", "s0", "s1", "s2", "s3", "z"]);
    for name in ["s0", "s1", "s2"] {
        window.press(Key::ArrowRight);
        assert_large(&window, name);
        assert_eq!(window.selected(), [name]);
    }
    assert!(has(&window, "Photo 3 of 4 in this burst"));
    // Nothing is hidden, so nothing says so, and no number opens anything.
    assert!(!has(&window, "hidden in"));
    assert!(!has(&window, "the stack of 4"));
    let all = window.harness.get_by_label("Open all stacks");
    assert!(all.accesskit_node().is_disabled());
    window.press(Key::Space);
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    assert_large(&window, "s3");
    // The stack is still closed in the gallery, and shows the highlighted photo.
    window.click(GALLERY);
    assert_eq!(window.shown(), ["a", "s3", "z"]);
    assert_eq!(window.selected(), ["s3"]);
    // With several of it selected, it opens, so that they stay so.
    window.click(STRIP);
    window.press_with(Modifiers::SHIFT, Key::ArrowLeft);
    assert_eq!(window.selected(), ["s2", "s3"]);
    window.click(GALLERY);
    assert_eq!(window.selected(), ["s2", "s3"]);
    assert_eq!(window.shown(), ["a", "s0", "s1", "s2", "s3", "z"]);
}

#[test]
fn the_stack_keys_say_what_they_do_out_of_sight() {
    let fixture = burst();
    let mut window = stacked(&fixture);
    window.click(STRIP);
    window.click_cell("s2.jpg, photo 3 of 4 in an open stack", Modifiers::NONE);
    window.press(Key::G);
    assert!(has(&window, "The gallery now shows all 4 photos"));
    window.press(Key::G);
    assert!(has(&window, "The gallery now shows one of the 4 photos"));
    // All of the stack is laid out here, so the rest of it can be rejected.
    window.press_with(Modifiers::SHIFT, Key::X);
    for name in ["s0", "s1", "s3"] {
        assert_eq!(window.rating(name), Some(Rating::Rejected), "{name}");
    }
    for name in ["a", "s2", "z"] {
        assert_eq!(window.rating(name), None, "{name}");
    }
}

#[test]
fn the_highlight_goes_where_it_goes_in_the_gallery() {
    let highlights = |view: &str| {
        let fixture = many(12);
        for n in [2, 3, 7, 8] {
            fixture.write(&format!("p{n:03}.xmp"), sidecar(r#"xmp:Rating="2""#));
        }
        let mut window = fixture.loaded_window(12);
        settle(&mut window);
        window.click(view);
        let mut seen = Vec::new();
        let mut look = |window: &mut Window| {
            window.harness.run_steps(6);
            let selected = window.selected();
            if view == STRIP {
                let shown = large(window).map(|(name, _)| name.replace(".jpg", ""));
                let focused = window.app().selection.focused();
                let focused = focused.and_then(|id| window.app().photo(id));
                let focused = focused.map(|photo| photo.primary.file_stem().unwrap().to_owned());
                assert_eq!(shown, focused.map(|name| name.into_string().unwrap()));
            }
            seen.push(selected);
        };
        window.click_cell("p004.jpg", Modifiers::NONE);
        look(&mut window);
        window.filter_by(&[(Section::Ratings, Value::Stars(2))]);
        look(&mut window);
        // It stays where it is although it does not pass any more.
        window.press(Key::Num1);
        look(&mut window);
        window.press(Key::ArrowRight);
        look(&mut window);
        window.filter_by(&[]);
        look(&mut window);
        window.click("Ascending order. Click for descending.");
        window.harness.run_steps(3);
        look(&mut window);
        // It is moved away, and one comes.
        let name = window.selected().remove(0);
        fs::remove_file(fixture.path(&format!("{name}.jpg"))).unwrap();
        window.app().library.refocused();
        window.until("the photo to go", |app| app.library.photos().len() == 11);
        look(&mut window);
        fs::copy(fixture.path("p000.jpg"), fixture.path("p0005.jpg")).unwrap();
        window.app().library.refocused();
        window.until("the new photo", |app| app.library.progress() == (12, 12));
        look(&mut window);
        window.press_with(CMD, Key::F);
        window.harness.event(Event::Text("p010".into()));
        window.harness.run_steps(3);
        look(&mut window);
        seen
    };
    let expected = highlights(GALLERY);
    assert_eq!(highlights(STRIP), expected);
    assert!(
        expected.iter().all(|names| names.len() == 1),
        "{expected:?}"
    );
}

#[test]
fn a_change_of_the_view_keeps_what_is_highlighted_and_in_view() {
    let fixture = many(200);
    let mut window = fixture.loaded_window(200);
    settle(&mut window);
    window.click_cell("p000.jpg", Modifiers::NONE);
    for _ in 0..15 {
        window.press(Key::ArrowDown);
    }
    window.press_with(Modifiers::SHIFT, Key::ArrowRight);
    let selected = window.selected();
    let name = selected[1].clone();
    let place = cell(&window, &name);
    for _ in 0..2 {
        window.click(STRIP);
        assert_eq!(window.selected(), selected);
        assert_large(&window, &name);
        assert_in_view(&window, &name);
        window.click(GALLERY);
        assert_eq!(window.selected(), selected);
        let now = cell(&window, &name);
        assert!(
            now.top() > 60.0 && now.bottom() < 770.0,
            "{now:?} {place:?}"
        );
    }
    // With nothing highlighted, the first one in view is.
    window.press_with(CMD, Key::D);
    let up = window
        .harness
        .get_by_label("Go to the parent folder (Cmd+Up)");
    let top = up.rect().bottom();
    let shown = cells(&window);
    let first = shown.iter().find(|(_, cell)| cell.top() >= top).unwrap();
    assert_ne!(first.0, "p000.jpg");
    window.click(STRIP);
    let first = first.0.trim_end_matches(".jpg");
    assert_eq!(window.selected(), [first]);
    assert_large(&window, first);
    assert_in_view(&window, first);
    // Unless the user wants none.
    window.press_with(CMD, Key::D);
    window.harness.run_steps(3);
    assert!(has(&window, NOTHING));
    window.click(GALLERY);
    assert!(window.selected().is_empty());
    assert_ne!(cells(&window)[0].0, "p000.jpg");
}

#[test]
fn the_highlight_stays_in_view_when_the_strip_changes() {
    let fixture = many(60);
    let mut window = strip(&fixture, 60);
    for _ in 0..20 {
        window.press(Key::ArrowRight);
    }
    let name = window.selected().remove(0);
    assert_in_view(&window, &name);
    window.click(ONLY);
    assert_in_view(&window, &name);
    window.app().settings.details_width = 500.0;
    window.app().settings.folders_width = 400.0;
    window.harness.run_steps(3);
    assert_in_view(&window, &name);
    window.click(ONLY);
    assert_in_view(&window, &name);
}

#[test]
fn the_slider_is_for_the_view_that_is_shown() {
    let fixture = photos(3);
    let mut window = strip(&fixture, 3);
    let gallery = window.app().settings.thumbnail_size;
    let small = cell(&window, "p000");
    let slider = window.harness.get_by_label("Size of the thumbnails").rect();
    let at = slider.right_center() - vec2(3.0, 0.0);
    window.harness.hover_at(at);
    for pressed in [true, false] {
        window.harness.event(Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        window.harness.step();
    }
    window.harness.run_steps(3);
    assert!(cell(&window, "p000").width() > small.width() + 40.0);
    assert_eq!(window.app().settings.thumbnail_size, gallery);
    assert!(window.app().settings.strip_size > 200.0);
    // The photo has always more room than the strip.
    window.app().settings.strip_size = 300.0;
    window.harness.set_size(vec2(900.0, 600.0));
    window.harness.run_steps(4);
    let photo = large(&window).unwrap().1;
    assert!(
        photo.height() >= cell(&window, "p000").height(),
        "{photo:?}"
    );
}

#[test]
fn a_photo_is_dragged_from_the_strip_to_a_folder() {
    let fixture = photos(3);
    fs::create_dir(fixture.path("Out")).unwrap();
    let mut config = fixture.window_config();
    config.library.journal = Some(fixture.config.path().join("file-work.jsonl"));
    let mut window = fixture.window_with(config);
    window.until("the photos", |app| {
        app.library.progress() == (3, 3) && app.selection.visible().len() == 3
    });
    settle(&mut window);
    window.click(STRIP);
    window.click("Open the folder Photos");
    let is_there = |window: &Window| {
        let rows = window.harness.query_all_by_role(Role::ListBoxOption);
        rows.into_iter()
            .any(|row| row.accesskit_node().label().as_deref() == Some("Out"))
    };
    let start = Instant::now();
    while !is_there(&window) {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    settle(&mut window);
    window.click_cell("p001.jpg", Modifiers::NONE);
    let from = cell(&window, "p001").center();
    let to = window
        .harness
        .get_by_role_and_label(Role::ListBoxOption, "Out")
        .rect()
        .center();
    let button = |window: &mut Window, pos, pressed| {
        window.harness.event(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        window.harness.step();
    };
    window.harness.hover_at(from);
    button(&mut window, from, true);
    window.harness.hover_at(from - vec2(30.0, 30.0));
    window.harness.run_steps(2);
    window.harness.hover_at(to);
    window.harness.run_steps(3);
    button(&mut window, to, false);
    window.until("the move", |app| app.library.photos().len() == 2);
    assert!(fixture.path("Out/p001.jpg").is_file());
    // The next one is highlighted, as in the gallery.
    window.harness.run_steps(3);
    assert_large(&window, "p002");
}

#[test]
fn without_photos_it_says_the_same_as_the_gallery() {
    let fixture = photos(2);
    fs::create_dir_all(fixture.path("Empty/Deep/Er")).unwrap();
    let mut window = strip(&fixture, 2);
    window.filter_by(&[(Section::Ratings, Value::Stars(5))]);
    window.harness.run_steps(3);
    assert!(has(&window, "No photos match the filter"));
    assert_eq!(large(&window), None);
    window.press(Key::Num3);
    window.click("Clear filter");
    window.harness.run_steps(3);
    for name in ["p000", "p001"] {
        assert_eq!(window.rating(name), None);
    }
    assert!(has(&window, NOTHING));
    assert_eq!(cells(&window).len(), 2);
    assert!(window.tiles().is_empty());

    window.app().open(fixture.path("Empty/Deep/Er"));
    window.until_text("There are no photos and no folders in “Er”");
    // Only folders, which are not in the strip.
    window.app().open(fixture.path("Empty"));
    window.until_text("There are no photos in “Empty”, only folders.");
    assert!(cells(&window).is_empty());
    window.press_with(CMD, Key::ArrowUp);
    window.until("the photos", |app| app.selection.visible().len() == 2);
    settle(&mut window);
    // The folder that was left is not highlighted, since it is not there.
    assert_eq!(window.app().focused_folder(), None);
    assert_large(&window, "p000");
    window.click(GALLERY);
    assert_eq!(window.tiles(), ["Empty"]);
}

#[test]
fn a_highlighted_folder_is_given_up_with_the_gallery() {
    let fixture = photos(2);
    fs::create_dir(fixture.path("Out")).unwrap();
    let mut window = fixture.loaded_window(2);
    settle(&mut window);
    window.press(Key::ArrowRight);
    assert!(window.app().focused_folder().is_some());
    window.click(STRIP);
    assert_eq!(window.app().focused_folder(), None);
    assert_large(&window, "p000");
    // Return would open it.
    window.press(Key::Enter);
    window.press(Key::ArrowRight);
    assert_large(&window, "p001");
    window.press(Key::ArrowLeft);
    window.press(Key::ArrowLeft);
    assert_large(&window, "p000");
    window.app().run(Command::NextUnreviewed);
    window.harness.run_steps(2);
    assert_large(&window, "p001");
}

fn in_strip(fixture: &Fixture) -> Config {
    let mut config = fixture.window_config();
    config.settings.view = View::Filmstrip;
    config
}

#[test]
fn a_folder_just_opened_shows_its_first_photo() {
    let fixture = Fixture::new();
    let image = RgbImage::from_pixel(60, 40, Rgb(RED));
    // c was taken first, which is known only when it is read.
    for (name, millis) in [("a", 9000), ("b", 6000), ("c", 3000)] {
        let bytes = jpeg(&image, Some(Exif::at(millis).bytes()));
        fixture.write(&format!("{name}.jpg"), bytes);
    }
    fs::create_dir(fixture.path("More")).unwrap();
    for name in ["More/d", "More/e", "More/f"] {
        fixture.write(&format!("{name}.jpg"), jpeg(&image, None));
    }
    fixture.write("More/e.xmp", sidecar(r#"xmp:Rating="2""#));
    let mut window = fixture.window_with(in_strip(&fixture));
    window.until("the photos", |app| app.library.progress() == (3, 3));
    settle(&mut window);
    assert_eq!(window.shown(), ["c", "b", "a"]);
    assert_eq!(window.selected(), ["c"]);
    assert_large(&window, "c");

    // Of those that pass the filter, if that is kept.
    window.filter_by(&[(Section::Ratings, Value::Stars(2))]);
    window.app().settings.pins_filter = true;
    window.app().open(fixture.path("More"));
    window.until("the photos", |app| app.library.progress() == (3, 3));
    settle(&mut window);
    assert_eq!(window.selected(), ["e"]);
    assert_large(&window, "e");
    window.press(Key::Num4);
    assert_eq!(window.rating("e"), Some(Rating::Stars(4)));

    // The gallery highlights none by itself.
    window.click(GALLERY);
    window.app().settings.pins_filter = false;
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (3, 3));
    settle(&mut window);
    assert!(window.selected().is_empty());
}

/// The folder is not completely loaded, as no photo is before `gate` opens.
fn half_loaded(fixture: &Fixture, gate: &Gate) -> Window {
    let mut config = in_strip(fixture);
    config.library.decoder = gate.decoder();
    let mut window = fixture.window_with(config);
    window.until("the photo", |app| app.selection.visible().len() == 1);
    settle(&mut window);
    let (done, all) = window.app().library.progress();
    assert!(done < all);
    window
}

fn add(fixture: &Fixture, window: &mut Window, name: &str) {
    let image = jpeg(&RgbImage::from_pixel(8, 8, Rgb(RED)), None);
    fixture.write(&format!("{name}.jpg"), image);
    window.app().library.refocused();
}

fn until_count(window: &mut Window, count: usize) {
    window.until("the new photo", |app| {
        app.selection.visible().len() == count
    });
    window.harness.run_steps(3);
}

#[test]
fn the_first_photo_may_change_only_until_something_is_pressed() {
    let fixture = Fixture::with(&["m.jpg"]);
    let gate = Gate::new();
    let mut window = half_loaded(&fixture, &gate);
    assert_eq!(window.selected(), ["m"]);
    add(&fixture, &mut window, "k");
    until_count(&mut window, 2);
    assert_eq!(window.selected(), ["k"]);
    assert_large(&window, "k");

    // The key and the news come in one frame: it is for the photo that was drawn.
    add(&fixture, &mut window, "h");
    std::thread::sleep(Duration::from_millis(600));
    keys(&mut window, &[Key::Num3]);
    until_count(&mut window, 3);
    assert_eq!(window.shown(), ["h", "k", "m"]);
    assert_eq!(window.selected(), ["k"]);
    assert_eq!(window.rating("k"), Some(Rating::Stars(3)));
    for name in ["h", "m"] {
        assert_eq!(window.rating(name), None, "{name}");
    }
}

#[test]
fn a_click_anywhere_or_the_wheel_ends_it_too() {
    for uses_wheel in [false, true] {
        let fixture = Fixture::with(&["m.jpg"]);
        let gate = Gate::new();
        let mut window = half_loaded(&fixture, &gate);
        if uses_wheel {
            let at = cell(&window, "m").center();
            wheel(&mut window, at, MouseWheelUnit::Point, vec2(0.0, -10.0));
        } else {
            window.click("Hide the details");
        }
        add(&fixture, &mut window, "k");
        until_count(&mut window, 2);
        assert_eq!(window.selected(), ["m"], "{uses_wheel}");
    }
}

#[test]
fn nothing_is_highlighted_again_after_the_user_wanted_nothing() {
    let fixture = Fixture::with(&["m.jpg"]);
    let gate = Gate::new();
    let mut window = half_loaded(&fixture, &gate);
    assert_eq!(window.selected(), ["m"]);
    window.press_with(CMD, Key::D);
    window.harness.run_steps(2);
    assert!(has(&window, NOTHING));
    add(&fixture, &mut window, "k");
    until_count(&mut window, 2);
    assert!(window.selected().is_empty());
    assert!(has(&window, NOTHING));
}

#[test]
fn stacks_that_open_on_the_way_to_the_gallery_are_told() {
    let fixture = burst();
    let mut window = stacked(&fixture);
    window.click(STRIP);
    window.click_cell("s2.jpg, photo 3 of 4 in an open stack", Modifiers::NONE);
    window.click(GALLERY);
    assert_eq!(window.shown(), ["a", "s2", "z"]);
    assert!(!has(&window, "Opened"), "it stays closed");
    window.click(STRIP);
    window.press_with(CMD, Key::A);
    window.click(GALLERY);
    window.harness.run_steps(2);
    assert_eq!(window.shown().len(), 6);
    let text = "Opened 1 stack, because several of its photos are selected.";
    assert!(has(&window, text));
}

/// Then the work on a burst is done. In the gallery, the stack is still there.
#[test]
fn after_the_last_photo_of_a_burst_the_highlight_goes_on() {
    for (view, is_loupe, expected) in [
        (STRIP, false, "z"),
        (STRIP, true, "z"),
        (GALLERY, true, "z"),
        (GALLERY, false, "another of the stack"),
    ] {
        let fixture = burst();
        let mut window = stacked(&fixture);
        window.click(STRIP);
        window.click_cell("s3.jpg, photo 4 of 4 in an open stack", Modifiers::NONE);
        window.click(view);
        if is_loupe {
            window.press(Key::Space);
            assert_eq!(window.app().mode, Mode::Loupe);
        }
        assert_eq!(window.selected(), ["s3"]);
        fs::remove_file(fixture.path("s3.jpg")).unwrap();
        window.app().library.refocused();
        window.until("the photo to go", |app| app.library.photos().len() == 5);
        window.harness.run_steps(6);
        let selected = window.selected();
        if expected == "z" {
            assert_eq!(selected, ["z"], "{view} {is_loupe}");
        } else {
            assert!(selected[0].starts_with('s'), "{selected:?}");
        }
    }
}
