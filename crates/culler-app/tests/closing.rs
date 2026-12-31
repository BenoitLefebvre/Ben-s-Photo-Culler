//! Closing the window while ratings are being saved.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::files::{How, Order};
use culler_app::moved::Mover;
use culler_app::quit::Quit;
use culler_core::files::OnClash;
use eframe::App as _;
use eframe::egui::{Key, Modifiers, ViewportCommand, ViewportEvent, ViewportId};
use egui_kittest::kittest::Queryable;
use std::cell::RefCell;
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

const BUSY: &str = "Files are still being moved";

/// The window while both photos are moved to `to`, the first with a rating just
/// given. That does not begin before the mover is dropped, which comes first.
fn while_moving(fixture: &Fixture, to: &Path) -> (Window, Mover) {
    let mut config = fixture.window_config();
    config.library.journal = Some(fixture.config.path().join("file-work.jsonl"));
    let mut window = fixture.window_with(config);
    window.until("the photos", |app| app.selection.visible().len() == 2);
    let mover = window
        .app()
        .library
        .freeze(&["a.jpg", "b.jpg"].map(|name| fixture.path(name)));
    window.press(Key::ArrowRight);
    window.press(Key::Num3);
    let library = &mut window.app().library;
    let ids: Vec<_> = library.photos().iter().map(|photo| photo.id).collect();
    let order = Order::Transfer {
        to: to.to_owned(),
        how: How::Move,
    };
    library.prepare_files(&ids, order, OnClash::Skip).unwrap();
    let plan = RefCell::new(None);
    window.until("the plan", |app| {
        *plan.borrow_mut() = app.library.take_prepared();
        plan.borrow().is_some()
    });
    let plan = plan.into_inner().unwrap().plan;
    window.app().library.run_files(plan);
    assert_eq!(window.app().library.pending_saves(), 1);
    ask_to_close(&mut window);
    assert!(sent(&window, &ViewportCommand::CancelClose));
    window.harness.step();
    window.harness.get_by_label(BUSY);
    (window, mover)
}

fn press_button(window: &mut Window, label: &str) {
    window.harness.get_by_label(label).click();
    window.harness.step();
    window.harness.step();
}

/// Each photo is at one place with its sidecar, and the rating is saved.
fn check(fixture: &Fixture, to: &Path, moved: bool) {
    let from = fixture.folder.path();
    for name in ["a.jpg", "b.jpg"] {
        assert_ne!(from.join(name).exists(), to.join(name).exists());
    }
    let at = if moved { to } else { from };
    let sidecars = ["a.xmp", "b.xmp"].map(|name| rating_in(&at.join(name)));
    let rated = sidecars.iter().flatten().collect::<Vec<_>>();
    assert_eq!(rated, [&Rating::Stars(3)]);
}

#[test]
fn work_on_files_can_be_stopped_before_the_window_closes() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let other = tempfile::tempdir().unwrap();
    let (mut window, mover) = while_moving(&fixture, other.path());
    press_button(&mut window, "Stop after this photo");
    let progress = window.app().library.file_progress();
    assert!(progress.is_none_or(|progress| progress.is_stopping));
    assert_ne!(window.app().quit, Quit::Now);
    assert_ne!(window.app().quit, Quit::No);
    drop(mover);
    window.until("the end", |app| app.quit == Quit::Now);
    assert!(sent(&window, &ViewportCommand::Close));
    check(&fixture, other.path(), false);
}

#[test]
fn the_window_can_wait_for_work_on_files() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let other = tempfile::tempdir().unwrap();
    let (mut window, mover) = while_moving(&fixture, other.path());
    press_button(&mut window, "Wait");
    assert!(window.harness.query_by_label("Wait").is_none());
    window.harness.get_by_label("Stop after this photo");
    drop(mover);
    window.until("the end", |app| app.quit == Quit::Now);
    check(&fixture, other.path(), true);
}

#[test]
fn work_that_ends_meanwhile_answers_the_question() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let other = tempfile::tempdir().unwrap();
    let (mut window, mover) = while_moving(&fixture, other.path());
    drop(mover);
    window.until("the end", |app| app.quit == Quit::Now);
    check(&fixture, other.path(), true);
}

#[test]
fn closing_during_work_on_files_can_be_called_off() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let other = tempfile::tempdir().unwrap();
    let (mut window, mover) = while_moving(&fixture, other.path());
    press_button(&mut window, "Do not quit");
    assert_eq!(window.app().quit, Quit::No);
    drop(mover);
    window.until("the end", |app| app.library.file_progress().is_none());
    window.harness.step();
    assert_eq!(window.app().quit, Quit::No);
    assert!(!sent(&window, &ViewportCommand::Close));
}

#[test]
fn photos_that_were_not_moved_are_told_before_the_window_closes() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let other = tempfile::tempdir().unwrap();
    let (mut window, mover) = while_moving(&fixture, other.path());
    press_button(&mut window, "Wait");
    fs::write(other.path().join("b.jpg"), "came just now").unwrap();
    drop(mover);
    window.until("the question", |app| app.quit == Quit::AskFailed);
    window.harness.step();
    window.harness.get_by_label("Some files could not be moved");
    assert!(
        window
            .harness
            .query_by_label("Some ratings could not be saved")
            .is_none()
    );
    press_button(&mut window, "Quit anyway");
    assert_eq!(window.app().quit, Quit::Now);
}

/// The app closes between the news that the JPEG of a pair is gone and the look into
/// the other sidecar that the RAW has now.
#[test]
fn a_rating_left_behind_on_the_way_out_is_told_at_the_next_start() {
    let fixture = Fixture::with(&["a.jpg"]);
    fixture.write("a.cr3", "raw");
    let marks = culler_xmp::Change {
        rating: Some(culler_xmp::Rating::Stars(4)),
        label: None,
    };
    let sidecar = culler_xmp::apply(None, &marks, "2026", "JPG").unwrap();
    fs::write(fixture.path("a.xmp"), sidecar).unwrap();
    let mut window = fixture.window();
    window.until("the rating", |app| {
        let photo = app.library.photos().first();
        photo.is_some_and(|photo| photo.xmp.rating == marks.rating)
    });
    fs::remove_file(fixture.path("a.jpg")).unwrap();
    window.app().library.refocused();
    window.until("the RAW alone", |app| {
        app.library.photos()[0].paired.is_empty()
    });
    assert!(window.app().library.errors().is_empty());
    window.app().on_exit();
    drop(window);

    let mut window = fixture.window();
    window.until_text("still to be found in “a.xmp”");
}
