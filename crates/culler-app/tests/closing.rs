//! Closing the window while ratings are being saved.

mod support;
#[path = "support/window.rs"]
mod window;

use std::sync::atomic::{AtomicUsize, Ordering};

use culler_app::quit::Quit;
use eframe::App as _;
use eframe::egui::{Key, ViewportCommand, ViewportEvent, ViewportId};
use egui_kittest::kittest::Queryable;
use support::*;
use window::Window;

/// Draws a frame in which the window is asked to close.
fn ask_to_close(window: &mut Window) {
    let viewports = &mut window.harness.input_mut().viewports;
    let root = viewports.get_mut(&ViewportId::ROOT).unwrap();
    root.events.push(ViewportEvent::Close);
    window.harness.step();
    let viewports = &mut window.harness.input_mut().viewports;
    viewports.get_mut(&ViewportId::ROOT).unwrap().events.clear();
}

fn sent(window: &Window, command: &ViewportCommand) -> bool {
    let output = &window.harness.output().viewport_output[&ViewportId::ROOT];
    output.commands.contains(command)
}

fn with_pending(fixture: &Fixture, pending: &Arc<AtomicUsize>) -> Window {
    let count = Arc::clone(pending);
    let mut config = fixture.window_config();
    config.pending_saves = Arc::new(move |_| count.load(Ordering::SeqCst));
    fixture.window_with(config)
}

#[test]
fn the_window_stays_until_everything_is_saved() {
    let fixture = Fixture::with(&["a.jpg"]);
    let pending = Arc::new(AtomicUsize::new(2));
    let mut window = with_pending(&fixture, &pending);
    window.harness.step();
    ask_to_close(&mut window);
    assert!(sent(&window, &ViewportCommand::CancelClose));
    window.harness.step();
    window.harness.get_by_label("Saving ratings…");
    window.harness.get_by_label_contains("2 photos left");
    assert!(!sent(&window, &ViewportCommand::Close));

    pending.store(0, Ordering::SeqCst);
    window.harness.step();
    assert!(sent(&window, &ViewportCommand::Close));
    // That asks once more, and now nothing objects.
    ask_to_close(&mut window);
    assert!(!sent(&window, &ViewportCommand::CancelClose));
}

#[test]
fn a_saved_window_closes_at_once() {
    let fixture = Fixture::with(&["a.jpg"]);
    let mut window = with_pending(&fixture, &Arc::default());
    window.harness.step();
    ask_to_close(&mut window);
    assert!(!sent(&window, &ViewportCommand::CancelClose));
}

#[test]
fn closing_can_be_called_off() {
    let fixture = Fixture::with(&["a.jpg"]);
    let pending = Arc::new(AtomicUsize::new(1));
    let mut window = with_pending(&fixture, &pending);
    window.harness.step();
    ask_to_close(&mut window);
    window.harness.step();
    window.harness.get_by_label("Do not quit").click();
    window.harness.step();
    window.harness.step();
    assert_eq!(window.app().quit, Quit::No);
    pending.store(0, Ordering::SeqCst);
    window.harness.step();
    assert!(!sent(&window, &ViewportCommand::Close));
}

#[test]
fn ratings_lost_on_the_way_out_are_reported_at_the_next_start() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let mut window = fixture.loaded_window(2);
    window.press(Key::ArrowRight);
    let folder = fixture.folder.path();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
    // The app is ended before the window hears that this fails.
    window.harness.key_press(Key::Num3);
    window.harness.step();
    window.app().on_exit();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    drop(window);

    let mut window = fixture.window();
    window.until_text("Some ratings were not saved");
    window.harness.get_by_label_contains("a.xmp");
    window.harness.get_by_label("Dismiss").click();
    window.harness.run();
    let note = "Some ratings were not saved";
    assert!(window.harness.query_by_label_contains(note).is_none());
    window.app().on_exit();
    drop(window);
    let mut window = fixture.loaded_window(2);
    window.harness.run();
    assert!(window.harness.query_by_label_contains(note).is_none());
}
