//! What of the ways to show photos is remembered when the app is closed.

mod support;
#[path = "support/window.rs"]
mod window;

use eframe::egui::Key;
use eframe::egui::accesskit::Toggled;
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::Window;

const FOCUS: &str = "Focus point";
const WARNINGS: &str = "Exposure warnings";
const LOOK: &str = "Original look";

#[track_caller]
fn states(window: &Window) -> [bool; 3] {
    [FOCUS, WARNINGS, LOOK].map(|name| {
        let node = window.harness.get_by_label(name);
        node.accesskit_node().toggled() == Some(Toggled::True)
    })
}

#[test]
fn the_focus_point_and_the_warnings_are_and_the_look_is_not() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let mut window = fixture.loaded_window(2);
    assert_eq!(states(&window), [false; 3]);
    for key in [Key::A, Key::W, Key::O] {
        window.press(key);
    }
    assert_eq!(states(&window), [true; 3]);
    drop(window);
    let mut window = fixture.loaded_window(2);
    assert_eq!(states(&window), [true, true, false]);
    window.click(FOCUS);
    drop(window);
    let window = fixture.loaded_window(2);
    assert_eq!(states(&window), [false, true, false]);
}

/// They are found with each image, so a start with them asks for no more.
#[test]
fn a_start_with_warnings_decodes_no_more_than_one_without() {
    let mut requests = Vec::new();
    for has_warnings in [false, true] {
        let fixture = Fixture::new();
        for number in 0..40 {
            fixture.photo(&format!("{number:02}.jpg"), RED);
        }
        let recorder = Recorder::new();
        let mut config = fixture.window_config();
        config.library.decoder = recorder.decoder();
        config.settings.shows_warnings = has_warnings;
        let mut window = fixture.window_with(config);
        window.until("the photos", |app| app.library.progress() == (40, 40));
        window.harness.run_steps(20);
        assert_eq!(states(&window), [false, has_warnings, false]);
        requests.push(recorder.requests(".jpg"));
    }
    assert_eq!(requests[0], requests[1]);
}
