//! The texts as the program shows them: with the names that the system has for
//! things, and with the names of files as they are. In a program of its own,
//! since the names are switched on for all of it.

mod support;
#[path = "support/window.rs"]
mod window;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use culler_app::files::{NO_TRASH, TrashCan};
use culler_app::words;
use eframe::egui::accesskit::Role;
use eframe::egui::{Event, Key, Modifiers, PointerButton, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::{CMD, Window};

/// What another system calls things, and this one does not.
#[cfg(windows)]
const FOREIGN: &[&str] = &["Trash", "Finder", "Cmd", "macOS", "Files"];
#[cfg(target_os = "linux")]
const FOREIGN: &[&str] = &["Finder", "Cmd", "macOS", "Recycle Bin", "File Explorer"];
#[cfg(target_os = "macos")]
const FOREIGN: &[&str] = &["Recycle Bin", "File Explorer", "Ctrl"];

/// Photos of the user, called like things of a system.
const PHOTOS: [&str; 3] = ["Trash-01.jpg", "Cmd Finder.jpg", "macOS.jpg"];

/// Everything that the window says now.
fn texts(window: &Window) -> Vec<String> {
    let all = window.harness.query_all_by_label_contains("");
    let texts = all.filter_map(|node| {
        let node = node.accesskit_node();
        node.label().or(node.value())
    });
    texts.collect()
}

/// Fails if a text has a word of another system. The names of the photos do
/// not count: they stay as they are.
#[track_caller]
fn check(window: &Window, at: &str) -> String {
    let texts = texts(window);
    for text in &texts {
        let mut own = text.clone();
        for name in PHOTOS {
            own = own
                .replace(name, "")
                .replace(name.trim_end_matches(".jpg"), "");
        }
        for word in FOREIGN {
            let is_there = own.match_indices(word).any(|(start, _)| {
                let is_end = |c: Option<char>| !c.is_some_and(char::is_alphanumeric);
                let before = own[..start].chars().next_back();
                is_end(before) && is_end(own[start + word.len()..].chars().next())
            });
            assert!(!is_there, "{at}: “{word}” in “{text}”");
        }
    }
    texts.join("\n")
}

/// Waits until the button can be clicked, then clicks it.
#[track_caller]
fn click_button(window: &mut Window, name: &str) {
    let start = std::time::Instant::now();
    let is_ready = |window: &Window| {
        let button = window.harness.query_by_role_and_label(Role::Button, name);
        button.is_some_and(|button| !button.accesskit_node().is_disabled())
    };
    while !is_ready(window) {
        assert!(start.elapsed().as_secs() < 60, "{name} stays off");
        window.harness.step();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    window.harness.run_steps(30);
    window
        .harness
        .get_by_role_and_label(Role::Button, name)
        .click();
    window.harness.run_steps(3);
}

#[test]
fn every_text_has_the_words_of_this_system_and_names_stay() {
    words::use_names_of_system();
    let trash = words::trash();
    let fixture = Fixture::with(&PHOTOS);
    let bin = tempfile::tempdir().unwrap();
    let has_trash = Arc::new(AtomicBool::new(false));
    let mut config = fixture.window_config();
    config.library.journal = Some(fixture.config.path().join("file-work.jsonl"));
    let (place, is_there) = (bin.path().to_owned(), Arc::clone(&has_trash));
    config.library.trash = TrashCan::new(move |file| {
        if !is_there.load(Ordering::SeqCst) {
            return Err(NO_TRASH.to_owned());
        }
        let place = place.join(file.file_name().unwrap());
        std::fs::rename(file, &place).unwrap();
        Ok(place)
    });
    let mut window = Window::new(config, vec2(1100.0, 700.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        app.library.progress() == (PHOTOS.len(), PHOTOS.len())
    });
    window.harness.run_steps(6);
    let said = check(&window, "the photos");
    for name in PHOTOS {
        assert!(said.contains(name), "{name} is not in: {said}");
    }

    // The message over the photos.
    window.app().selection.clear();
    window.press_with(CMD, Key::Backspace);
    window.harness.run_steps(3);
    let said = check(&window, "nothing selected");
    assert!(
        said.contains(&format!("move them to the {trash}.")),
        "{said}"
    );

    // The question, with the names of the photos.
    window.press_with(CMD, Key::A);
    window.press_with(CMD, Key::Backspace);
    window.harness.run_steps(5);
    assert!(window.app().is_file_dialog_open());
    let said = check(&window, "the question");
    assert!(said.contains(&format!("to the {trash}?")), "{said}");

    // A drive without one: the notice, and the list of what stayed.
    let button = format!("Move to {trash}");
    click_button(&mut window, &button);
    window.until("the end", |app| {
        !app.is_file_dialog_open() && !app.library.is_working_on_files()
    });
    window.harness.run_steps(6);
    let said = check(&window, "no Trash");
    assert!(
        said.contains(&format!("This drive has no {trash}.")),
        "{said}"
    );

    has_trash.store(true, Ordering::SeqCst);
    window.press_with(CMD, Key::A);
    window.press_with(CMD, Key::Backspace);
    window.harness.run_steps(5);
    click_button(&mut window, &button);
    window.until("the end", |app| {
        !app.is_file_dialog_open() && !app.library.is_working_on_files()
    });
    window.harness.run_steps(6);
    let said = check(&window, "in the Trash");
    assert!(said.contains(&format!("moved to the {trash}.")), "{said}");

    // The list of the keys.
    let at = window.harness.get_by_label("Keyboard shortcuts (?)").rect();
    window.harness.hover_at(at.center());
    window.harness.run_steps(2);
    for pressed in [true, false] {
        window.harness.event(Event::PointerButton {
            pos: at.center(),
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        window.harness.run_steps(2);
    }
    window.harness.run_steps(4);
    let said = check(&window, "the keys");
    assert!(said.contains("Add a photo or take it out"), "{said}");
    assert!(said.contains(words::cmd()), "{said}");
}
