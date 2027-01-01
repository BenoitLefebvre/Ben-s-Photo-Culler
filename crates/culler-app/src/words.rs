//! The names that each system has for the same things.
//!
//! The texts of the app are written with those of macOS. On the way to the
//! screen, the program for another system puts its own in their place. Tests
//! see the texts as they are written, on every system.

use std::sync::atomic::{AtomicBool, Ordering};

static IS_ON: AtomicBool = AtomicBool::new(false);

/// What Windows calls it.
#[cfg(windows)]
const NAMES: &[(&str, &str)] = &[
    ("Trash", "Recycle Bin"),
    ("Finder", "File Explorer"),
    ("Cmd", "Ctrl"),
    ("macOS", "Windows"),
];
/// What Linux calls it. The Trash has its name there too.
#[cfg(all(unix, not(target_os = "macos")))]
const NAMES: &[(&str, &str)] = &[("Finder", "Files"), ("Cmd", "Ctrl"), ("macOS", "Linux")];
#[cfg(target_os = "macos")]
const NAMES: &[(&str, &str)] = &[];

/// From now on, texts are shown with the names of the system. For the program
/// itself, once, before its window opens.
pub fn use_names_of_system() {
    IS_ON.store(true, Ordering::Relaxed);
}

/// `text` as it is shown.
pub fn said(text: &str) -> String {
    match IS_ON.load(Ordering::Relaxed) {
        true => with(text, NAMES),
        false => text.to_owned(),
    }
}

/// Only whole words: a name inside another word stays.
fn with(text: &str, names: &[(&str, &str)]) -> String {
    let mut shown = text.to_owned();
    for (name, own) in names {
        let mut from = 0;
        while let Some(found) = shown[from..].find(name) {
            let (start, end) = (from + found, from + found + name.len());
            let is_word = |c: Option<char>| !c.is_some_and(char::is_alphanumeric);
            let before = shown[..start].chars().next_back();
            if is_word(before) && is_word(shown[end..].chars().next()) {
                shown.replace_range(start..end, own);
                from = start + own.len();
            } else {
                from = end;
            }
        }
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_of_another_system_take_the_place_of_whole_words() {
        let names = [
            ("Trash", "Recycle Bin"),
            ("Cmd", "Ctrl"),
            ("Finder", "File Explorer"),
        ];
        for (text, expected) in [
            ("Move to Trash…", "Move to Recycle Bin…"),
            (
                "“a.cr3” is in the Trash. Cmd+Z takes it back.",
                "“a.cr3” is in the Recycle Bin. Ctrl+Z takes it back.",
            ),
            ("Shift+Cmd+C", "Shift+Ctrl+C"),
            ("Show in Finder", "Show in File Explorer"),
            (
                "TrashCan, Trashes and Cmdlet stay",
                "TrashCan, Trashes and Cmdlet stay",
            ),
            ("Trash", "Recycle Bin"),
            ("", ""),
        ] {
            assert_eq!(with(text, &names), expected);
        }
    }

    #[test]
    fn tests_see_the_texts_as_they_are_written() {
        assert_eq!(
            said("Move to Trash (Cmd+Backspace)"),
            "Move to Trash (Cmd+Backspace)"
        );
    }
}
