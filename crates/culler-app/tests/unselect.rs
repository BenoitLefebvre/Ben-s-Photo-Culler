//! Cmd+A selects all photos, and Cmd+D none.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::{CullerApp, Mode};
use culler_core::{Section, Value};
use eframe::egui::{
    Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, TouchPhase, pos2, vec2,
};
use egui_kittest::kittest::Queryable;
use support::exif::Exif;
use support::*;
use window::{CMD, Window};

const NONE: Modifiers = Modifiers::NONE;
const SHIFT: Modifiers = Modifiers::SHIFT;
const NO_PHOTO: &str = "No photo selected";

fn five() -> Fixture {
    Fixture::with(&["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg"])
}

fn select(window: &mut Window, names: &[&str]) {
    let ids: Vec<_> = names.iter().map(|name| window.id(name)).collect();
    window.app().selection.click(ids[0]);
    for &id in &ids[1..] {
        window.app().selection.toggle(id);
    }
    window.harness.run();
}

fn says(window: &Window, text: &str) -> bool {
    window
        .harness
        .query_all_by_label_contains(text)
        .next()
        .is_some()
}

/// What no key may change while nothing is selected.
fn marks(window: &mut Window) -> Vec<(Option<Rating>, Option<Label>)> {
    let photos = window.app().library.photos().iter();
    photos
        .map(|photo| (photo.xmp.rating, photo.xmp.label.clone()))
        .collect()
}

#[test]
fn nothing_is_selected_and_no_key_changes_a_photo() {
    for names in [&["c"][..], &["b", "c", "d"]] {
        let fixture = five();
        let mut window = fixture.loaded_window(5);
        select(&mut window, names);
        assert!(!says(&window, NO_PHOTO));
        window.press_with(CMD, Key::D);
        assert!(window.selected().is_empty());
        assert_eq!(window.app().selection.focused(), None);
        assert!(says(&window, NO_PHOTO));
        assert!(!says(&window, " selected  ·"));
        let before = marks(&mut window);
        for (modifiers, key) in [
            (NONE, Key::Num3),
            (NONE, Key::Num6),
            (NONE, Key::X),
            (NONE, Key::Num0),
            (SHIFT, Key::X),
            (CMD, Key::Z),
            (CMD, Key::Backspace),
            (CMD | SHIFT, Key::C),
            (CMD | SHIFT, Key::R),
            (NONE, Key::Space),
            (NONE, Key::F),
            (NONE, Key::C),
        ] {
            window.press_with(modifiers, key);
            assert_eq!(marks(&mut window), before, "{key:?}");
            assert_eq!(window.app().mode, Mode::Grid, "{key:?}");
            assert!(window.selected().is_empty(), "{key:?}");
            assert_eq!(window.app().library.pending_saves(), 0, "{key:?}");
        }
        assert!(!says(&window, "Rename 1"));
        let files = fs::read_dir(fixture.folder.path()).unwrap();
        assert_eq!(files.count(), 5);
        // Once more, there is nothing to lose.
        window.press_with(CMD, Key::D);
        window.press(Key::ArrowRight);
        let next = if names.len() == 1 { "d" } else { "e" };
        assert_eq!(window.selected(), [next]);
    }
}

/// Presses all of them within one frame.
fn press_at_once(window: &mut Window, keys: &[(Modifiers, Key)]) {
    for &(modifiers, key) in keys {
        window.harness.input_mut().events.push(Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        });
    }
    window.harness.step();
}

#[test]
fn a_key_in_the_same_frame_changes_nothing_either() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    select(&mut window, &["c"]);
    let keys = [(CMD, Key::D), (NONE, Key::Num5), (NONE, Key::X)];
    press_at_once(&mut window, &keys);
    window.harness.run();
    assert_eq!(window.rating("c"), None);
    assert!(window.selected().is_empty());
}

/// Other keys are not used then, but this one only makes the next do less.
#[test]
fn it_works_also_when_the_focused_photo_has_not_been_seen_yet() {
    for is_replaced in [true, false] {
        let fixture = five();
        let mut window = fixture.loaded_window(5);
        select(&mut window, &["b"]);
        if is_replaced {
            // As when the focused photo is gone.
            let next = window.id("c");
            window.app().selection.click(next);
            press_at_once(&mut window, &[(CMD, Key::D)]);
        } else {
            let keys = [(NONE, Key::N), (NONE, Key::Num3), (CMD, Key::D)];
            press_at_once(&mut window, &keys);
        }
        assert!(window.selected().is_empty(), "{is_replaced}");
        press_at_once(&mut window, &[(NONE, Key::Num4)]);
        window.harness.run();
        assert_eq!(marks(&mut window), vec![(None, None); 5], "{is_replaced}");
        window.press(Key::ArrowRight);
        assert_eq!(window.selected(), ["d"]);
    }
}

#[test]
fn selecting_all_again_gives_the_focus_back() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    select(&mut window, &["c"]);
    window.press_with(CMD, Key::D);
    window.press_with(CMD, Key::A);
    assert_eq!(window.selected().len(), 5);
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["d"]);
}

#[test]
fn the_keys_and_clicks_that_follow_start_where_the_focus_was() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    let unselected = |window: &mut Window| {
        select(window, &["c"]);
        window.press_with(CMD, Key::D);
        assert!(window.selected().is_empty());
    };
    unselected(&mut window);
    window.press(Key::ArrowLeft);
    assert_eq!(window.selected(), ["b"]);
    unselected(&mut window);
    window.press_with(SHIFT, Key::ArrowRight);
    assert_eq!(window.selected(), ["c", "d"]);
    window.press_with(SHIFT, Key::ArrowLeft);
    window.press_with(SHIFT, Key::ArrowLeft);
    assert_eq!(window.selected(), ["b", "c"]);
    unselected(&mut window);
    window.click_cell("e.jpg", SHIFT);
    assert_eq!(window.selected(), ["c", "d", "e"]);
    unselected(&mut window);
    window.click_cell("a.jpg", CMD);
    assert_eq!(window.selected(), ["a"]);
    // The end of a range is where the focus was, not its start.
    select(&mut window, &["b"]);
    window.click_cell("d.jpg", SHIFT);
    window.press_with(CMD, Key::D);
    window.press_with(SHIFT, Key::ArrowRight);
    assert_eq!(window.selected(), ["d", "e"]);
}

#[test]
fn a_folder_loses_the_focus_and_the_arrows_go_on_from_it() {
    let fixture = five();
    for name in ["Shoot 1", "Shoot 2", "Shoot 3"] {
        fs::create_dir(fixture.path(name)).unwrap();
    }
    let mut window = fixture.loaded_window(5);
    window.until("the folders", |app| app.library.folders().len() == 3);
    window.harness.run();
    let unselected = |window: &mut Window| {
        window.click_cell("Shoot 2, folder", NONE);
        assert_eq!(window.focused_tile().as_deref(), Some("Shoot 2"));
        window.press_with(CMD, Key::D);
        assert_eq!(window.focused_tile(), None);
        assert!(window.selected().is_empty());
    };
    unselected(&mut window);
    window.press(Key::Enter);
    assert_eq!(
        window.app().library.photos().len(),
        5,
        "no folder was opened"
    );
    window.press(Key::ArrowRight);
    assert_eq!(window.focused_tile().as_deref(), Some("Shoot 3"));
    unselected(&mut window);
    window.press_with(SHIFT, Key::ArrowLeft);
    assert_eq!(window.focused_tile().as_deref(), Some("Shoot 1"));
    // What had the focus last counts.
    unselected(&mut window);
    window.click_cell("c.jpg", NONE);
    window.press_with(CMD, Key::D);
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["d"]);
    unselected(&mut window);
    window.press_with(CMD, Key::A);
    window.press_with(CMD, Key::D);
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["b"]);
}

#[test]
fn the_view_stays_where_it_is() {
    let fixture = Fixture::new();
    for number in 0..120 {
        fixture.photo(&format!("p{number:03}.jpg"), RED);
    }
    let mut window = fixture.loaded_window(120);
    select(&mut window, &["p000"]);
    window.harness.hover_at(pos2(600.0, 400.0));
    window.harness.event(Event::MouseWheel {
        source: MouseWheelSource::Unknown,
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, -1_500.0),
        phase: TouchPhase::Move,
        modifiers: NONE,
    });
    window.harness.run_ok();
    assert!(!says(&window, "p000.jpg, "));
    let places = |window: &Window| {
        let cells = window.harness.query_all_by_label_contains(".jpg");
        cells.map(|cell| cell.rect()).collect::<Vec<_>>()
    };
    let shown = |window: &Window| {
        (0..120)
            .map(|number| format!("p{number:03}.jpg"))
            .filter(|name| says(window, name))
            .collect::<Vec<_>>()
    };
    let without_details = |window: &Window| {
        let mut places = places(window);
        places.retain(|place| place.left() > 220.0 && place.right() < 900.0);
        places
    };
    let before = (without_details(&window), shown(&window));
    assert!(before.1.len() > 5 && before.0.len() > 5);
    window.press_with(CMD, Key::D);
    window.harness.run_steps(5);
    assert!(window.selected().is_empty());
    let mut after = (without_details(&window), shown(&window));
    // The details named the photo that is no longer selected.
    after.1.retain(|name| name != "p000.jpg");
    let mut names = before.1;
    names.retain(|name| name != "p000.jpg");
    assert_eq!(after, (before.0, names));
}

#[test]
fn with_one_photo_on_screen_neither_key_does_anything() {
    for key in [Key::Space, Key::F, Key::C] {
        let fixture = five();
        let mut window = fixture.loaded_window(5);
        select(&mut window, &["b", "c"]);
        window.press(key);
        window.harness.run_steps(3);
        let state = |window: &mut Window| {
            let app = window.app();
            (app.mode, app.is_full_screen(), app.selection.clone())
        };
        let before = state(&mut window);
        for all_or_none in [Key::D, Key::A] {
            window.press_with(CMD, all_or_none);
            assert_eq!(state(&mut window), before, "{key:?} {all_or_none:?}");
        }
        window.press(Key::Num3);
        assert_eq!(window.rating("c"), Some(Rating::Stars(3)));
        assert_eq!(window.rating("b"), None);
    }
}

#[test]
fn in_a_text_field_they_are_not_for_the_photos() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    select(&mut window, &["b", "c"]);
    window.press_with(CMD, Key::F);
    window.harness.event(Event::Text("jpg".into()));
    window.harness.run();
    for key in [Key::D, Key::A] {
        window.press_with(CMD, key);
        assert_eq!(window.selected(), ["b", "c"], "{key:?}");
    }
    // All of the text was selected, so this takes its place.
    window.harness.event(Event::Text("b".into()));
    window.harness.run();
    assert_eq!(window.shown(), ["b"]);
}

#[test]
fn they_wait_while_something_is_open_over_the_photos() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    select(&mut window, &["b", "c"]);
    let check = |window: &mut Window, what: &str| {
        for key in [Key::D, Key::A] {
            window.press_with(CMD, key);
            assert_eq!(window.selected(), ["b", "c"], "{what} {key:?}");
        }
    };
    window.click("Keyboard shortcuts (?)");
    check(&mut window, "sheet");
    window.press(Key::Escape);
    window.right_click("b.jpg");
    check(&mut window, "menu");
    window.press(Key::Escape);
    window.press_with(CMD | SHIFT, Key::R);
    window.harness.run_steps(3);
    check(&mut window, "rename");
    window.press(Key::Escape);
    window.press(Key::Escape);
    window.press_with(CMD, Key::D);
    assert!(window.selected().is_empty());
}

/// `a`, a burst of `b`, `c` and `d`, then `e`, and a burst of `f` and `g`.
fn bursts() -> (Fixture, Window) {
    let fixture = Fixture::new();
    for (name, millis) in [
        ("a", 0),
        ("b", 5_000),
        ("c", 5_200),
        ("d", 5_400),
        ("e", 9_000),
        ("f", 12_000),
        ("g", 12_300),
    ] {
        let image = RgbImage::from_pixel(60, 40, Rgb(RED));
        let exif = Exif::at(millis).bytes();
        let path = fixture.path(&format!("{name}.jpg"));
        fs::write(path, jpeg(&image, Some(exif))).unwrap();
        let stars = if name == "d" { 4 } else { 3 };
        if name != "e" {
            let xmp = sidecar(&format!(r#"xmp:Rating="{stars}""#));
            fixture.write(&format!("{name}.xmp"), xmp);
        }
    }
    let mut window = fixture.window();
    window.until("the stacks", |app: &mut CullerApp| {
        app.library.progress() == (7, 7) && app.selection.visible().len() == 4
    });
    window.until("the ratings", |app| {
        let mut photos = app.library.photos().iter();
        photos.all(|photo| app.library.is_read(photo.id))
    });
    std::thread::sleep(Duration::from_millis(400));
    window.harness.run_ok();
    (fixture, window)
}

#[test]
fn all_photos_are_those_that_the_status_bar_counts() {
    let (_fixture, mut window) = bursts();
    assert_eq!(window.shown(), ["a", "d", "e", "f"]);
    window.press_with(CMD, Key::A);
    assert_eq!(window.selected(), ["a", "d", "e", "f"]);
    assert!(says(
        &window,
        "4 selected, not the 3 hidden in their stacks"
    ));
    window.press_with(CMD, Key::D);
    assert!(!says(&window, "hidden in their stacks"));
    window.filter_by(&[(Section::Ratings, Value::Stars(3))]);
    window.harness.run();
    assert_eq!(window.shown(), ["a", "b", "f"]);
    window.press_with(CMD, Key::A);
    assert_eq!(window.selected(), ["a", "b", "f"]);
    assert!(says(
        &window,
        "3 selected, not the 2 hidden in their stacks"
    ));
    window.press(Key::Num1);
    let rated = ["a", "b", "c", "d", "e", "f", "g"].map(|name| match window.rating(name) {
        Some(Rating::Stars(stars)) => stars,
        _ => 0,
    });
    assert_eq!(rated, [1, 1, 3, 4, 0, 1, 3]);
}

/// Though the best of the stack is another one by now.
#[test]
fn the_arrows_go_on_from_a_closed_stack() {
    let (_fixture, mut window) = bursts();
    select(&mut window, &["d"]);
    window.press(Key::Num1);
    window.press_with(CMD, Key::D);
    assert!(window.selected().is_empty());
    window.press(Key::ArrowRight);
    assert_eq!(window.selected(), ["e"]);
    assert_eq!(window.shown(), ["a", "b", "e", "f"]);
}
