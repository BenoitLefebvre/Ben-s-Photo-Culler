//! Closing the window while ratings are being saved.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::quit::Quit;
use eframe::App as _;
use eframe::egui::{Key, Modifiers, ViewportCommand, ViewportEvent, ViewportId};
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

/// The window with the first `count` photos just rated. They are saved once the
/// gate is open, because only the decoder can tell what they say themselves.
fn with_pending(fixture: &Fixture, gate: &Gate, count: usize) -> Window {
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = fixture.window_with(config);
    window.until("the photos", |app| app.selection.visible().len() == 2);
    window.press(Key::ArrowRight);
    for _ in 1..count {
        window.press_with(Modifiers::SHIFT, Key::ArrowRight);
    }
    window.press(Key::Num3);
    assert_eq!(window.app().library.pending_saves(), count);
    window
}

#[test]
fn the_window_stays_until_everything_is_saved() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let gate = Gate::new();
    let mut window = with_pending(&fixture, &gate, 2);
    ask_to_close(&mut window);
    assert!(sent(&window, &ViewportCommand::CancelClose));
    window.harness.step();
    window.harness.get_by_label("Saving ratings…");
    window.harness.get_by_label_contains("2 photos left");
    assert!(!sent(&window, &ViewportCommand::Close));

    gate.open();
    window.until("the end", |app| app.quit == Quit::Now);
    assert!(sent(&window, &ViewportCommand::Close));
    for name in ["a.xmp", "b.xmp"] {
        assert_eq!(rating_in(&fixture.path(name)), Some(Rating::Stars(3)));
    }
    // That asks once more, and now nothing objects.
    ask_to_close(&mut window);
    assert!(!sent(&window, &ViewportCommand::CancelClose));
}

#[test]
fn a_saved_window_closes_at_once() {
    let fixture = Fixture::with(&["a.jpg"]);
    let mut window = fixture.loaded_window(1);
    ask_to_close(&mut window);
    assert!(!sent(&window, &ViewportCommand::CancelClose));
}

#[test]
fn closing_can_be_called_off() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let gate = Gate::new();
    let mut window = with_pending(&fixture, &gate, 1);
    ask_to_close(&mut window);
    window.harness.step();
    window.harness.get_by_label("Do not quit").click();
    window.harness.step();
    window.harness.step();
    assert_eq!(window.app().quit, Quit::No);
    gate.open();
    window.until("the save", |app| app.library.pending_saves() == 0);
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
    window.harness.get_by_label("Delete this list").click();
    window.harness.run();
    let note = "Some ratings were not saved";
    assert!(window.harness.query_by_label_contains(note).is_none());
    window.app().on_exit();
    drop(window);
    let mut window = fixture.loaded_window(2);
    window.harness.run();
    assert!(window.harness.query_by_label_contains(note).is_none());
}

#[test]
fn the_note_names_every_photo_and_what_it_lost() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let mut window = fixture.loaded_window(2);
    let folder = fixture.folder.path();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o500)).unwrap();
    window.press(Key::ArrowRight);
    window.press(Key::Num3);
    window.until("the error", |app| !app.library.errors().is_empty());
    window.press(Key::ArrowRight);
    window.harness.key_press(Key::Num4);
    window.harness.key_press(Key::Num6);
    window.harness.step();
    window.app().on_exit();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    let note = fs::read_to_string(fixture.config.path().join("unsaved.txt")).unwrap();
    let lines: Vec<_> = note.lines().collect();
    assert_eq!(lines.len(), 2, "{note}");
    let begins = [("a.jpg", "3 stars"), ("b.jpg", "4 stars, label Red")];
    for (line, (name, lost)) in lines.iter().zip(begins) {
        let begin = format!("{}: {lost}. ", fixture.path(name).display());
        assert!(line.starts_with(&begin), "{line}");
    }
}

#[test]
fn a_photo_still_being_saved_when_the_user_gives_up_is_in_the_note() {
    let fixture = Fixture::with(&["a.jpg"]);
    // Refused for 10 seconds, because another app may be writing it.
    fixture.write("a.xmp", "");
    let mut config = fixture.window_config();
    config.library.sidecar_retry = Duration::from_secs(3600);
    config.library.shutdown_limits = (Duration::ZERO, Duration::ZERO);
    let mut window = fixture.window_with(config);
    window.until("the photo", |app| app.library.progress() == (1, 1));
    window.press(Key::ArrowRight);
    window.press(Key::Num3);
    ask_to_close(&mut window);
    assert!(sent(&window, &ViewportCommand::CancelClose));
    window.until_text("Not everything is saved yet");
    window.harness.get_by_label("Quit anyway").click();
    window.until("the end", |app| app.quit == Quit::Now);
    window.app().on_exit();
    drop(window);

    let mut window = fixture.window();
    let line = format!(
        "{}: 3 stars. The app closed",
        fixture.path("a.jpg").display()
    );
    window.until_text(&line);
}
