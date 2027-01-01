//! Closing the window while ratings are being saved.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::files::{How, Order};
use culler_app::moved::Mover;
use culler_app::quit::Quit;
use culler_app::unsaved::{Answer, Question};
use culler_core::files::OnClash;
use eframe::App as _;
use eframe::egui::{Key, Modifiers, ViewportCommand, ViewportEvent, ViewportId};
use egui_kittest::kittest::Queryable;
use std::cell::RefCell;
use std::sync::{Arc, Mutex};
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

fn allow(folder: &Path, is_allowed: bool) {
    let mode = if is_allowed { 0o700 } else { 0o500 };
    fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
}

/// What was asked at the end.
type Asked = Arc<Mutex<Vec<Question>>>;

/// A window whose first photo has just got three stars, which cannot be saved. Nor can
/// that be noted. At the end, `answer` is asked in place of the user, with the number of
/// the question and the folders of the photos and of the note.
fn with_lost(
    fixture: &Fixture,
    answer: impl Fn(usize, &Path, &Path) -> Answer + Send + Sync + 'static,
) -> (Window, Asked) {
    let asked = Asked::default();
    let mut config = fixture.window_config();
    let (questions, photos) = (Arc::clone(&asked), fixture.folder.path().to_owned());
    let notes = fixture.config.path().to_owned();
    config.ask_at_end = Arc::new(move |question| {
        let mut questions = questions.lock().unwrap();
        questions.push(question.clone());
        assert!(questions.len() < 5, "{question:?}");
        answer(questions.len(), &photos, &notes)
    });
    let mut window = fixture.window_with(config);
    window.until("the photos", |app| {
        let (done, all) = app.library.progress();
        done == all && all > 0
    });
    allow(fixture.folder.path(), false);
    allow(fixture.config.path(), false);
    window.press(Key::ArrowRight);
    window.press(Key::Num3);
    window.until("the error", |app| !app.library.errors().is_empty());
    (window, asked)
}

fn note(fixture: &Fixture) -> Option<String> {
    fs::read_to_string(fixture.config.path().join("unsaved.txt")).ok()
}

/// Ends the app, and lets the folders be written to again. Returns the questions.
fn end(fixture: &Fixture, mut window: Window, asked: &Asked) -> Vec<Question> {
    window.app().on_exit();
    drop(window);
    allow(fixture.folder.path(), true);
    allow(fixture.config.path(), true);
    std::mem::take(&mut asked.lock().unwrap())
}

#[test]
fn ratings_that_cannot_even_be_noted_are_told_before_the_app_ends() {
    let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
    let (window, asked) = with_lost(&fixture, |_, _, _| Answer::Quit);
    let questions = end(&fixture, window, &asked);
    let [Question { title, text }] = &questions[..] else {
        panic!("{questions:?}");
    };
    assert_eq!(title, "Some ratings could not be saved");
    assert!(text.contains("\na.jpg: 3 stars\n"), "{text}");
    assert!(!text.contains("b.jpg"), "{text}");
    assert!(text.contains("is read-only or locked. The list"), "{text}");
    assert!(
        text.ends_with("either: the app may not write there."),
        "{text}"
    );
    assert_eq!(note(&fixture), None);
    assert!(!fixture.path("a.xmp").exists());
}

#[test]
fn trying_again_at_the_end_saves_the_ratings() {
    let fixture = Fixture::with(&["a.jpg"]);
    let (window, asked) = with_lost(&fixture, |_, photos, _| {
        allow(photos, true);
        Answer::TryAgain
    });
    assert_eq!(end(&fixture, window, &asked).len(), 1);
    assert_eq!(rating_in(&fixture.path("a.xmp")), Some(Rating::Stars(3)));
    assert_eq!(note(&fixture), None, "nothing is lost");
}

#[test]
fn trying_again_at_the_end_notes_what_still_cannot_be_saved() {
    let fixture = Fixture::with(&["a.jpg"]);
    let (window, asked) = with_lost(&fixture, |_, _, notes| {
        allow(notes, true);
        Answer::TryAgain
    });
    assert_eq!(end(&fixture, window, &asked).len(), 1);
    assert!(!fixture.path("a.xmp").exists());
    let note = note(&fixture).unwrap();
    assert_eq!(note.matches("a.jpg: 3 stars").count(), 1, "{note}");
}

#[test]
fn trying_again_in_vain_asks_the_same_again() {
    let fixture = Fixture::with(&["a.jpg"]);
    let (window, asked) = with_lost(&fixture, |number, _, _| match number {
        3 => Answer::Quit,
        _ => Answer::TryAgain,
    });
    let questions = end(&fixture, window, &asked);
    assert_eq!(questions.len(), 3);
    assert!(questions.iter().all(|question| *question == questions[0]));
}

#[test]
fn without_an_answer_the_app_ends_after_a_last_attempt_at_the_note() {
    for has_room in [false, true] {
        let fixture = Fixture::with(&["a.jpg"]);
        let (window, asked) = with_lost(&fixture, move |_, _, notes| {
            allow(notes, has_room);
            Answer::Nothing
        });
        assert_eq!(end(&fixture, window, &asked).len(), 1);
        assert_eq!(note(&fixture).is_some(), has_room);
    }
}

/// The app does not know that photo any more.
#[test]
fn trying_again_finds_a_photo_of_a_folder_that_was_open_before() {
    let fixture = Fixture::with(&["a.jpg"]);
    let other = tempfile::tempdir().unwrap();
    let (mut window, asked) = with_lost(&fixture, |_, photos, _| {
        allow(photos, true);
        Answer::TryAgain
    });
    open_other(&mut window, other.path());
    assert_eq!(end(&fixture, window, &asked).len(), 1);
    assert_eq!(rating_in(&fixture.path("a.xmp")), Some(Rating::Stars(3)));
    assert_eq!(note(&fixture), None);
}

#[test]
fn a_photo_that_is_gone_is_still_told_when_tried_again() {
    let fixture = Fixture::with(&["a.jpg"]);
    let (window, asked) = with_lost(&fixture, |number, photos, _| {
        allow(photos, true);
        let _ = fs::remove_file(photos.join("a.jpg"));
        match number {
            1 => Answer::TryAgain,
            _ => Answer::Quit,
        }
    });
    let questions = end(&fixture, window, &asked);
    assert_eq!(questions.len(), 2);
    let text = &questions[1].text;
    assert!(text.contains("a.jpg: 3 stars"), "{text}");
    assert!(text.contains("moved, renamed or deleted"), "{text}");
    assert!(!fixture.path("a.xmp").exists(), "a sidecar of nothing");
}

#[test]
fn the_note_of_an_earlier_run_outlives_one_that_cannot_be_written() {
    for is_readable in [true, false] {
        let fixture = Fixture::with(&["a.jpg"]);
        let file = fixture.config.path().join("unsaved.txt");
        fs::write(&file, "of an earlier run").unwrap();
        let mode = |mode| fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
        mode(if is_readable { 0o600 } else { 0o000 });
        // There is room for a new one the second time, but not without the old one.
        let (window, asked) = with_lost(&fixture, |number, _, notes| match number {
            1 => {
                allow(notes, true);
                Answer::TryAgain
            }
            _ => Answer::Quit,
        });
        let questions = end(&fixture, window, &asked);
        mode(0o600);
        let note = note(&fixture).unwrap();
        assert!(note.starts_with("of an earlier run"), "{note}");
        assert_eq!(questions.len(), if is_readable { 1 } else { 2 });
        assert_eq!(note.contains("a.jpg: 3 stars"), is_readable, "{note}");
    }
}

#[test]
fn the_question_before_says_if_the_ratings_cannot_be_noted() {
    let said = "The app cannot list them at the next start either: the app may not write there.";
    for can_note in [false, true] {
        let fixture = Fixture::with(&["a.jpg", "b.jpg"]);
        let gate = Gate::new();
        let mut window = with_pending(&fixture, &gate, 1);
        allow(fixture.folder.path(), false);
        allow(fixture.config.path(), can_note);
        ask_to_close(&mut window);
        gate.open();
        window.until("the question", |app| app.quit == Quit::AskFailed);
        if can_note {
            window.harness.run_steps(20);
            assert!(window.harness.query_by_label_contains(said).is_none());
        } else {
            window.until_text(said);
        }
        window
            .harness
            .get_by_label_contains("If you quit, they are lost.");
        allow(fixture.folder.path(), true);
        allow(fixture.config.path(), true);
    }
}

/// Opens another folder, so that the app does not know the photos any more.
fn open_other(window: &mut Window, other: &Path) {
    window.app().open(other.to_owned());
    window.until("the other folder", |app| {
        app.library.is_listed() && app.library.photos().is_empty()
    });
}

/// Another photo with the name of the first.
fn replace(photos: &Path, has_same_size: bool) {
    let path = photos.join("a.jpg");
    let mut bytes = fs::read(&path).unwrap();
    if !has_same_size {
        bytes.extend(b"more");
    }
    let date = fs::metadata(&path).unwrap().modified().unwrap();
    fs::write(&path, bytes).unwrap();
    let file = fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(date + Duration::from_secs(u64::from(has_same_size)))
        .unwrap();
}

#[test]
fn trying_again_gives_no_rating_to_another_photo_of_the_same_name() {
    for (is_open, has_same_size) in [(true, true), (true, false), (false, true), (false, false)] {
        let fixture = Fixture::with(&["a.jpg"]);
        let other = tempfile::tempdir().unwrap();
        let (mut window, asked) = with_lost(&fixture, move |number, photos, notes| {
            if number == 1 {
                allow(photos, true);
                replace(photos, has_same_size);
            } else {
                allow(notes, true);
            }
            Answer::TryAgain
        });
        if !is_open {
            open_other(&mut window, other.path());
        }
        let questions = end(&fixture, window, &asked);
        assert!(!fixture.path("a.xmp").exists());
        assert_eq!(questions.len(), 2);
        let text = &questions[1].text;
        assert!(text.contains("a.jpg: 3 stars"), "{text}");
        assert!(text.contains("is another one by now"), "{text}");
        let note = note(&fixture).unwrap();
        assert!(note.contains("a.jpg: 3 stars"), "{note}");
    }
}

#[test]
fn trying_again_gives_no_rating_to_a_photo_that_the_app_saw_being_replaced() {
    let fixture = Fixture::with(&["a.jpg"]);
    let (mut window, asked) = with_lost(&fixture, |number, photos, _| {
        allow(photos, true);
        match number {
            1 => Answer::TryAgain,
            _ => Answer::Quit,
        }
    });
    let size = window.app().library.photos()[0].size;
    replace(fixture.folder.path(), false);
    window.app().library.refocused();
    window.until("the other photo", |app| {
        let (done, all) = app.library.progress();
        app.library.photos()[0].size != size && done == all
    });
    assert_eq!(end(&fixture, window, &asked).len(), 2);
    assert!(!fixture.path("a.xmp").exists());
}

#[test]
fn a_drive_that_is_away_when_tried_again_loses_nothing() {
    for is_open in [true, false] {
        let fixture = Fixture::with(&["a.jpg"]);
        let other = tempfile::tempdir().unwrap();
        let away = tempfile::tempdir().unwrap();
        let place = away.path().join("photos");
        let to = place.clone();
        let (mut window, asked) = with_lost(&fixture, move |number, photos, notes| {
            if number == 1 {
                allow(photos, true);
                fs::rename(photos, &to).unwrap();
            } else {
                allow(notes, true);
            }
            Answer::TryAgain
        });
        if !is_open {
            open_other(&mut window, other.path());
        }
        window.app().on_exit();
        drop(window);
        allow(fixture.config.path(), true);
        assert!(!fixture.folder.path().exists());
        fs::rename(&place, fixture.folder.path()).unwrap();
        assert_eq!(asked.lock().unwrap().len(), 2);
        assert!(!fixture.path("a.xmp").exists());
        let note = note(&fixture).unwrap();
        assert!(note.contains("a.jpg: 3 stars"), "{note}");
        assert!(note.contains("could not be reached in time"), "{note}");
    }
}
