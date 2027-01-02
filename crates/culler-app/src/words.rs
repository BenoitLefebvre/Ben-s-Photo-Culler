//! The names that each system has for the same things.
//!
//! The texts of the app are written with those of macOS. The program for
//! another system puts its own in where a text is made, see `own`. Tests see
//! the texts as they are written, on every system, unless they ask for the
//! names as the program does.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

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

/// `text` with the names of the system. Only for what the app writes itself,
/// before the name of a file or folder is put into it: such a name can hold one
/// of these words, and must stay as it is.
pub fn own(text: &'static str) -> &'static str {
    // The few texts that there are, each kept once it was asked for.
    static KNOWN: Mutex<BTreeMap<&'static str, &'static str>> = Mutex::new(BTreeMap::new());
    if NAMES.is_empty() || !IS_ON.load(Ordering::Relaxed) {
        return text;
    }
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    known
        .entry(text)
        .or_insert_with(|| Box::leak(with(text, NAMES).into_boxed_str()))
}

/// Where deleted files go.
pub fn trash() -> &'static str {
    own("Trash")
}

/// The key for commands.
pub fn cmd() -> &'static str {
    own("Cmd")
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

    /// Texts that need no `own` where they are written.
    const KNOWN: &[(&str, &str)] = &[
        // The Mac's own hint.
        ("tree.rs", "pub const PRIVACY_HINT"),
        // Shown through `own` and `cmd` when the list of keys is drawn.
        ("shortcuts.rs", "\"Move the selected photos to the Trash\","),
        ("shortcuts.rs", "Keys::Mouse(&[\"Cmd\", \"Click\"])"),
        ("shortcuts.rs", "(modifiers.command, \"Cmd\")"),
        ("shortcuts.rs", "if cap == \"Cmd\""),
        ("photo_menu.rs", "Cmd+"),
        ("search.rs", "(Cmd+F)"),
    ];

    /// Reads the code of the app, as the tests of every system can: a text
    /// with a word that only macOS has must be made with `own` or one of its
    /// kind. A constant can only be given to it where it is used.
    #[test]
    fn no_text_is_written_with_a_word_of_macos_alone() {
        use std::path::Path;
        let mac = ["Trash", "Finder", "Cmd", "macOS"];
        let has_word = |text: &str| {
            mac.iter()
                .any(|word| with(text, &[(word, "")]).len() != text.len())
        };
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut open = vec![source];
        let (mut all, mut constants, mut faults) = (String::new(), Vec::new(), Vec::new());
        while let Some(folder) = open.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_str().unwrap().to_owned();
                // The tests, this file, and the parts of single systems, which
                // use their own words.
                let is_left_out = ["tests", "tests.rs", "words.rs", "macos", "macos.rs"]
                    .contains(&name.as_str())
                    || ["linux.rs", "windows.rs", "file.rs"].contains(&name.as_str())
                        && path.parent().unwrap().ends_with("platform");
                if is_left_out {
                    continue;
                }
                if path.is_dir() {
                    open.push(path);
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let mut before = "";
                for line in text.lines() {
                    if line.trim() == "mod tests {" {
                        break;
                    }
                    let is_comment = line.trim_start().starts_with("//");
                    // A text goes on from the line above.
                    let is_continued = before.trim_end().ends_with('\\');
                    let written = match is_continued {
                        true => line,
                        false => line.split_once('"').map_or("", |(_, written)| written),
                    };
                    if !is_comment && has_word(written) {
                        let is_known = KNOWN
                            .iter()
                            .any(|(file, part)| name == *file && line.contains(part));
                        let is_made = [line, before]
                            .iter()
                            .any(|line| line.contains("own(") || line.contains("const "));
                        if let Some((_, constant)) = line.split_once("const ")
                            && !is_known
                        {
                            constants.push(constant.split(':').next().unwrap().to_owned());
                        }
                        if !is_known && !is_made {
                            faults.push(format!("{name}: {}", line.trim()));
                        }
                    }
                    before = line;
                }
                all.push_str(&text);
            }
        }
        assert_eq!(faults, [""; 0]);
        assert!(constants.len() >= 4, "{constants:?}");
        for constant in constants {
            assert!(all.contains(&format!("own({constant})")), "{constant}");
        }
    }

    #[test]
    fn tests_see_the_texts_as_they_are_written() {
        assert_eq!(
            own("Move to Trash (Cmd+Backspace)"),
            "Move to Trash (Cmd+Backspace)"
        );
    }
}
