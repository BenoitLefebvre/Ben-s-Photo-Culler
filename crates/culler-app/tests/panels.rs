//! `P` hides both side panels and brings them back.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::Mode;
use eframe::egui::{Event, Key, Modifiers, Rect, pos2, vec2};
use egui_kittest::kittest::Queryable;
use support::*;
use window::{CMD, Window};

const NONE: Modifiers = Modifiers::NONE;

fn five() -> Fixture {
    Fixture::with(&["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg"])
}

/// Whether the folders and the details are shown, by the settings and on screen.
#[track_caller]
fn panels(window: &mut Window) -> (bool, bool) {
    window.harness.run_steps(12);
    let mut nodes = window.harness.query_all_by_label("Include subfolders");
    let has_folders = nodes.next().is_some();
    drop(nodes);
    let settings = &window.app().settings;
    assert_eq!(has_folders, settings.shows_folders);
    (settings.shows_folders, settings.shows_details)
}

#[test]
fn both_go_and_come_back() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.click_cell("b.jpg", NONE);
    assert_eq!(panels(&mut window), (true, true));
    for _ in 0..2 {
        window.press(Key::P);
        assert_eq!(panels(&mut window), (false, false));
        window.press(Key::P);
        assert_eq!(panels(&mut window), (true, true));
    }
    assert_eq!(window.selected(), ["b"]);
    assert_eq!(window.app().library.pending_saves(), 0);
}

#[test]
fn only_what_it_hid_comes_back() {
    let fixture = five();
    for (hide, left) in [
        ("Hide the folders", (false, true)),
        ("Hide the details", (true, false)),
    ] {
        let mut window = fixture.loaded_window(5);
        window.app().settings.shows_folders = true;
        window.app().settings.shows_details = true;
        window.click(hide);
        assert_eq!(panels(&mut window), left);
        window.press(Key::P);
        assert_eq!(panels(&mut window), (false, false));
        window.press(Key::P);
        assert_eq!(panels(&mut window), left);
    }
}

#[test]
fn if_both_are_hidden_by_their_buttons_both_come() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.click("Hide the folders");
    window.click("Hide the details");
    window.press(Key::P);
    assert_eq!(panels(&mut window), (true, true));
    // What the key hid before no longer counts once a button was used.
    window.click("Hide the folders");
    window.press(Key::P);
    window.click("Show the folders");
    assert_eq!(panels(&mut window), (true, false));
    window.click("Hide the folders");
    window.press(Key::P);
    assert_eq!(panels(&mut window), (true, true));
}

#[test]
fn it_is_saved_and_after_a_restart_both_come_back() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.click("Hide the folders");
    window.press(Key::P);
    assert_eq!(panels(&mut window), (false, false));
    drop(window);
    let mut window = fixture.loaded_window(5);
    assert_eq!(panels(&mut window), (false, false));
    window.press(Key::P);
    assert_eq!(panels(&mut window), (true, true));
}

#[test]
fn it_works_in_the_loupe_and_while_comparing_but_not_in_full_screen() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.click_cell("a.jpg", NONE);
    window.click_cell("b.jpg", CMD);
    for (key, mode) in [(Key::C, Mode::Compare), (Key::Space, Mode::Loupe)] {
        window.press(key);
        assert_eq!(window.app().mode, mode);
        window.press(Key::P);
        assert_eq!(panels(&mut window), (false, false));
        window.press(Key::P);
        assert_eq!(panels(&mut window), (true, true));
        window.press(key);
    }
    window.press(Key::F);
    assert!(window.app().is_full_screen());
    window.press(Key::P);
    window.harness.run_steps(12);
    window.press(Key::F);
    assert_eq!(panels(&mut window), (true, true));
}

#[test]
fn it_waits_while_something_is_typed_or_open() {
    let fixture = five();
    let mut window = fixture.loaded_window(5);
    window.click_cell("b.jpg", NONE);
    window.press_with(CMD, Key::F);
    window.press(Key::P);
    assert_eq!(panels(&mut window), (true, true));
    window.press(Key::Escape);
    window.press(Key::Escape);
    window.right_click("c.jpg");
    window.press(Key::P);
    window.press(Key::Escape);
    window.click("Keyboard shortcuts (?)");
    window.press(Key::P);
    window.press(Key::Escape);
    assert_eq!(panels(&mut window), (true, true));
    window.press(Key::P);
    assert_eq!(panels(&mut window), (false, false));
}

#[test]
fn the_highlighted_photo_stays_in_view() {
    let fixture = Fixture::new();
    for number in 0..150 {
        fixture.photo(&format!("p{number:03}.jpg"), RED);
    }
    let mut window = Window::new(fixture.window_config(), vec2(1100.0, 700.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        app.library.progress() == (150, 150) && app.selection.visible().len() == 150
    });
    window.app().settings.thumbnail_size = 130.0;
    let id = window.id("p100");
    window.app().selection.click(id);
    for _ in 0..8 {
        window.press(Key::ArrowRight);
    }
    window.press(Key::ArrowUp);
    let name = window.selected()[0].clone() + ".jpg";
    // The pointer is at another photo, far from it.
    for at in [pos2(500.0, 200.0), pos2(500.0, 620.0)] {
        window.harness.event(Event::PointerMoved(at));
        window.harness.run_steps(3);
        for _ in 0..2 {
            window.press(Key::P);
            window.harness.run_steps(12);
            let cell = window.cell(&name).rect();
            let grid = Rect::from_min_max(pos2(0.0, 118.0), pos2(1100.0, 668.0));
            assert!(grid.contains_rect(cell), "{cell:?} {at:?}");
        }
    }
}
