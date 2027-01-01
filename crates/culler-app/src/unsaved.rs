//! A note for the next start about ratings that could not be saved at the end.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};

use culler_xmp::{Change, Rating};
use tempfile::NamedTempFile;

use crate::files::flush;
use crate::library::{UnsavedChange, io_reason};
use crate::numbers::{count, plural};
use crate::platform;
use crate::theme::label_name;

pub struct Unsaved {
    file: PathBuf,
    known: Known,
    removal: Option<JoinHandle<()>>,
}

/// What the note of the last run says.
#[derive(Clone)]
enum Known {
    /// There is none, or the user has read it.
    Nothing,
    /// What could not be saved, one line for each. May be empty if only the fact is
    /// known.
    Lines(Vec<String>),
    /// It is there, but could not be read, so it must not be replaced.
    Unread,
}

impl Unsaved {
    /// Reads `file`, so not for the window's thread.
    pub fn open(file: PathBuf) -> Self {
        Self {
            known: read(&file).unwrap_or(Known::Unread),
            file,
            removal: None,
        }
    }

    /// What was lost at the end of the last run, until dismissed.
    pub fn lines(&self) -> Option<&[String]> {
        match &self.known {
            Known::Lines(lines) => Some(lines),
            Known::Nothing | Known::Unread => None,
        }
    }

    /// The user has read it.
    pub fn dismiss(&mut self) {
        if matches!(self.known, Known::Lines(_)) {
            self.known = Known::Nothing;
            let file = self.file.clone();
            self.removal = Some(thread::spawn(move || {
                let _ = fs::remove_file(file);
            }));
        }
    }

    /// Finds out whether `lost` could be noted now, without doing it. The answer is why
    /// not, and comes later: the disk may be slow.
    pub fn check(&self, lost: Vec<String>) -> Arc<OnceLock<Option<String>>> {
        let fault = Arc::<OnceLock<_>>::default();
        let (answer, file, known) = (Arc::clone(&fault), self.file.clone(), self.known.clone());
        thread::spawn(move || {
            let written = write_beside(&file, known, &lost);
            let _ = answer.set(written.err().map(|error| io_reason(&error)));
        });
        fault
    }

    /// To be called last, and again if it fails. `lost` is what could not be saved now,
    /// if anything. It is added to what has not been dismissed. Until it is safe there,
    /// the note stays as it was.
    pub fn close(&mut self, lost: Option<&[String]>) -> io::Result<()> {
        if let Some(removal) = self.removal.take() {
            let _ = removal.join();
        }
        if let Some(lost) = lost {
            let new = write_beside(&self.file, self.known.clone(), lost)?;
            crate::platform::file::put_in_place(new, &self.file)?;
            // So that its new name survives a power cut, where the drive can do that.
            if let Some(folder) = self.file.parent() {
                let _ = File::open(folder).and_then(|folder| flush(&folder));
            }
        }
        Ok(())
    }
}

/// What the user is asked at the very end, when there is no window any more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub title: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    TryAgain,
    Quit,
    /// Nobody was there, or the question could not be shown.
    Nothing,
}

/// Shows the question and waits for the answer, but not for good.
pub type Ask = Arc<dyn Fn(&Question) -> Answer + Send + Sync>;

/// The question as a message of the system, on the screen. Not for tests.
pub fn system_message() -> Ask {
    Arc::new(platform::ask_at_end)
}

/// How many photos the question names.
const NAMED: usize = 10;
/// How many different reasons it gives.
const REASONS: usize = 3;
/// Why something is not saved that was not given up.
const TOO_LATE: &str = "The app closed before this was saved.";

/// `told` is what the note would say besides `lost`, and `error` is why there is none.
pub fn question(lost: &[UnsavedChange], told: &[String], error: &io::Error) -> Question {
    let names = names(lost);
    let mut lines: Vec<_> = names
        .iter()
        .zip(lost)
        .map(|(name, lost)| format!("{name}: {}", marks_of(&lost.change)))
        .chain(told.iter().cloned())
        .collect();
    let more = lines.len().saturating_sub(NAMED);
    lines.truncate(NAMED);
    if more > 0 {
        lines.push(format!("and {} more", count(more)));
    }
    let list = lines.join("\n");
    let note = format!(
        "The list for the next start could not be written either: {}.",
        io_reason(error)
    );
    if lost.is_empty() && !told.is_empty() {
        return Question {
            title: "Some ratings are in another sidecar".into(),
            text: format!(
                "Ben's Photo Culler could not write this down for the next start: {}.\n\n{list}",
                io_reason(error)
            ),
        };
    }
    let why = match &reasons(lost)[..] {
        [] => note,
        [(reason, _)] => format!("{reason} {note}"),
        all => {
            let (said, rest) = all.split_at(all.len().min(REASONS));
            let said = said.iter().map(|(reason, n)| (reason.as_str(), *n));
            let rest = rest.iter().map(|(_, n)| n).sum();
            let rest = (rest > 0).then_some(("other reasons.", rest));
            let all = said.chain(rest);
            let all = all.map(|(reason, n)| format!("{}: {reason}\n", plural(n, "photo")));
            format!("{}\n{note}", all.collect::<String>())
        }
    };
    let blocks = [
        "If Ben's Photo Culler quits now, these are lost:",
        &list,
        &why,
    ];
    let blocks: Vec<_> = match lines.is_empty() {
        true => vec!["If Ben's Photo Culler quits now, they are lost.", &why],
        false => blocks.to_vec(),
    };
    Question {
        title: "Some ratings could not be saved".into(),
        text: blocks.join("\n\n"),
    }
}

/// What each photo is called: by its folder too if another one has the same name.
fn names(lost: &[UnsavedChange]) -> Vec<String> {
    let text = |path: &Path| {
        path.file_name()
            .unwrap_or(path.as_os_str())
            .display()
            .to_string()
    };
    let ways = lost.iter().map(|lost| {
        let name = text(&lost.photo);
        let folder = lost.photo.parent().unwrap_or(Path::new(""));
        let near = format!("{name} in “{}”", text(folder));
        let full = format!("{name} in “{}”", folder.display());
        [name, near, full]
    });
    let ways: Vec<_> = ways.collect();
    let mut counts = HashMap::new();
    for way in ways.iter().flatten() {
        *counts.entry(way.clone()).or_insert(0) += 1;
    }
    let only = |ways: [String; 3]| {
        let [_, _, full] = &ways;
        let full = full.clone();
        ways.into_iter()
            .find(|way| counts[way] == 1)
            .unwrap_or(full)
    };
    ways.into_iter().map(only).collect()
}

/// Each reason with the number of photos that it is for, the most common first. That
/// each names its own sidecar makes no difference.
fn reasons(lost: &[UnsavedChange]) -> Vec<(String, usize)> {
    let mut all: Vec<(String, usize)> = Vec::new();
    for lost in lost {
        let mut reason = lost.reason.clone().unwrap_or_else(|| TOO_LATE.into());
        let names = [lost.photo.file_stem(), lost.photo.file_name()];
        for name in names.into_iter().flatten() {
            reason = reason.replace(&format!("“{}.xmp”", name.display()), "the sidecar");
        }
        match all.iter_mut().find(|(known, _)| *known == reason) {
            Some((_, count)) => *count += 1,
            None => all.push((reason, 1)),
        }
    }
    all.sort_by_key(|(_, count)| Reverse(*count));
    all
}

/// The line of the note about one photo: enough to find it and rate it again.
pub fn line(lost: &UnsavedChange) -> String {
    let reason = lost.reason.as_deref();
    format!(
        "{}: {}. {}",
        lost.photo.display(),
        marks_of(&lost.change),
        reason.unwrap_or(TOO_LATE)
    )
}

pub(crate) fn marks_of(change: &Change) -> String {
    let rating = change.rating.map(|rating| match rating {
        Rating::Rejected => "rejected".to_owned(),
        Rating::Stars(0) => "no stars".to_owned(),
        Rating::Stars(1) => "1 star".to_owned(),
        Rating::Stars(stars) => format!("{stars} stars"),
    });
    let label = change.label.as_ref().map(|label| match label {
        Some(label) => format!("label {}", label_name(label)),
        None => "no label".to_owned(),
    });
    let marks: Vec<_> = rating.into_iter().chain(label).collect();
    marks.join(", ")
}

fn read(file: &Path) -> io::Result<Known> {
    match fs::read(file) {
        Ok(text) => {
            let text = String::from_utf8_lossy(&text);
            Ok(Known::Lines(text.lines().map(str::to_owned).collect()))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Known::Nothing),
        Err(error) => Err(error),
    }
}

/// The note with `lost` added, as a file beside it that is to take its place.
fn write_beside(file: &Path, known: Known, lost: &[String]) -> io::Result<NamedTempFile> {
    let known = match known {
        Known::Unread => read(file)?,
        known => known,
    };
    let mut lines = match known {
        Known::Lines(lines) => lines,
        Known::Nothing | Known::Unread => Vec::new(),
    };
    lines.extend(lost.iter().map(|line| line.replace('\n', " ")));
    let folder = file.parent().unwrap_or(file);
    fs::create_dir_all(folder)?;
    let mut new = NamedTempFile::new_in(folder)?;
    // A stand-in for a full disk.
    #[cfg(test)]
    if folder.join("disk is full").exists() {
        new.write_all(b"half of i")?;
        return Err(ErrorKind::StorageFull.into());
    }
    new.write_all(lines.join("\n").as_bytes())?;
    flush(new.as_file())?;
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lost(number: usize, reason: Option<&str>) -> UnsavedChange {
        UnsavedChange {
            photo: format!("/photos/p{number}.cr3").into(),
            change: Change {
                rating: Some(Rating::Stars(3)),
                label: None,
            },
            reason: reason.map(str::to_owned),
        }
    }

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn a_full_disk_leaves_the_earlier_note_as_it_was() {
        let folder = tempfile::tempdir().unwrap();
        let (file, full) = (
            folder.path().join("note"),
            folder.path().join("disk is full"),
        );
        fs::write(&file, "earlier").unwrap();
        fs::write(&full, "").unwrap();
        let mut note = Unsaved::open(file.clone());
        let error = note.close(Some(&lines("new"))).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::StorageFull);
        assert_eq!(fs::read_to_string(&file).unwrap(), "earlier");
        assert_eq!(
            fs::read_dir(folder.path()).unwrap().count(),
            2,
            "nothing is left"
        );
        let fault = note.check(lines("new"));
        assert_eq!(fault.wait().as_deref(), Some("the disk is full"));

        fs::remove_file(full).unwrap();
        assert_eq!(*note.check(lines("new")).wait(), None);
        assert_eq!(fs::read_to_string(&file).unwrap(), "earlier", "only asked");
        note.close(Some(&lines("new"))).unwrap();
        // The failed attempts have added nothing.
        assert_eq!(fs::read_to_string(&file).unwrap(), "earlier\nnew");
    }

    #[test]
    fn the_question_names_ten_photos_and_how_many_more() {
        let full = io::Error::from(ErrorKind::StorageFull);
        let all: Vec<_> = (0..22)
            .map(|n| lost(n, Some("The drive is full.")))
            .collect();
        let Question { title, text } = question(&all, &[], &full);
        assert_eq!(title, "Some ratings could not be saved");
        assert!(text.contains("p0.cr3: 3 stars\n"), "{text}");
        assert!(text.contains("p9.cr3: 3 stars\nand 12 more\n"), "{text}");
        assert!(!text.contains("p10") && !text.contains("/photos"), "{text}");
        assert!(text.contains("The drive is full. "), "{text}");
        assert!(text.ends_with("could not be written either: the disk is full."));
        let text = question(&all[..10], &[], &full).text;
        assert!(text.contains("p9.cr3") && !text.contains("more"), "{text}");
    }

    #[test]
    fn the_question_has_words_for_all_that_the_note_would_say() {
        let full = io::Error::from(ErrorKind::StorageFull);
        let text = question(&[lost(1, None)], &[], &full).text;
        assert!(text.contains("closed before this was saved"), "{text}");
        // Only the fact is known.
        let text = question(&[], &[], &full).text;
        assert!(text.contains("quits now, they are lost."), "{text}");
        let told = [lines("It is in “a.xmp”.")].concat();
        let Question { title, text } = question(&[], &told, &full);
        assert_eq!(title, "Some ratings are in another sidecar");
        assert!(text.contains(&told[0]) && !text.contains("lost"), "{text}");
    }

    #[test]
    fn photos_of_the_same_name_are_told_apart() {
        let full = io::Error::from(ErrorKind::StorageFull);
        let at = |photo: &str| UnsavedChange {
            photo: photo.into(),
            ..lost(0, Some("Why."))
        };
        let all = ["/one/a.jpg", "/two/a.jpg", "/two/b.jpg"].map(at);
        let text = question(&all, &[], &full).text;
        let list = "\na.jpg in “one”: 3 stars\na.jpg in “two”: 3 stars\nb.jpg: 3 stars\n";
        assert!(text.contains(list), "{text}");
        // Also their folders can have the same name.
        let all = ["/one/raw/a.jpg", "/two/raw/a.jpg", "/x/a.jpg"].map(at);
        let text = question(&all, &[], &full).text;
        let list = "\na.jpg in “/one/raw”: 3 stars\na.jpg in “/two/raw”: 3 stars\n\
                    a.jpg in “x”: 3 stars\n";
        assert!(text.contains(list), "{text}");
        // One of them is not shown.
        let mut all: Vec<_> = (1..11).map(|n| lost(n, None)).collect();
        all.insert(0, at("/one/a.jpg"));
        all.push(at("/two/a.jpg"));
        let text = question(&all, &[], &full).text;
        assert!(text.contains("a.jpg in “one”: 3 stars\n"), "{text}");
    }

    #[test]
    fn each_reason_is_said_with_how_many_photos_it_is_for() {
        let full = io::Error::from(ErrorKind::StorageFull);
        let failed = |n: usize, why: &str| {
            lost(
                n,
                Some(&format!("The change to “p{n}.xmp” was not saved: {why}.")),
            )
        };
        // The same but for the name of the sidecar.
        let same = [
            failed(1, "the drive is full"),
            failed(2, "the drive is full"),
        ];
        let text = question(&same, &[], &full).text;
        let why = "\n\nThe change to the sidecar was not saved: the drive is full. The list for";
        assert!(text.contains(why), "{text}");

        let mut all = vec![failed(0, "it is locked")];
        all.extend(same);
        all.push(lost(3, None));
        let text = question(&all, &[], &full).text;
        let why = "\n\n2 photos: The change to the sidecar was not saved: the drive is full.\n\
                   1 photo: The change to the sidecar was not saved: it is locked.\n\
                   1 photo: The app closed before this was saved.\n\nThe list for";
        assert!(text.contains(why), "{text}");
        all.extend([failed(4, "it is a link"), failed(5, "it is damaged")]);
        let text = question(&all, &[], &full).text;
        assert!(
            text.contains("\n2 photos: other reasons.\n\nThe list for"),
            "{text}"
        );
    }
}
