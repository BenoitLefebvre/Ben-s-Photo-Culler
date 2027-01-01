//! A note for the next start about ratings that could not be saved at the end.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};

use culler_xmp::{Change, Rating};
use tempfile::NamedTempFile;

use crate::files::flush;
use crate::library::{UnsavedChange, io_reason};
use crate::numbers::count;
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
            write_beside(&self.file, self.known.clone(), lost)?.persist(&self.file)?;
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

/// How many photos the question names.
const NAMED: usize = 10;

/// `told` is what the note would say besides `lost`, and `error` is why there is none.
pub fn question(lost: &[UnsavedChange], told: &[String], error: &io::Error) -> Question {
    let mut lines: Vec<_> = lost
        .iter()
        .map(|lost| {
            let name = lost.photo.file_name().unwrap_or(lost.photo.as_os_str());
            format!("{}: {}", name.to_string_lossy(), marks_of(&lost.change))
        })
        .chain(told.iter().cloned())
        .collect();
    let more = lines.len().saturating_sub(NAMED);
    lines.truncate(NAMED);
    if more > 0 {
        lines.push(format!("and {} more", count(more)));
    }
    let list = lines.join("\n");
    let reason = lost.iter().find_map(|lost| lost.reason.as_deref());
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
    let why = match reason {
        Some(reason) => format!("{reason} {note}"),
        None => format!("They were still being saved. {note}"),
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

/// The line of the note about one photo: enough to find it and rate it again.
pub fn line(lost: &UnsavedChange) -> String {
    let reason = lost.reason.as_deref();
    format!(
        "{}: {}. {}",
        lost.photo.display(),
        marks_of(&lost.change),
        reason.unwrap_or("The app closed before this was saved.")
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
        assert!(text.contains("still being saved"), "{text}");
        // Only the fact is known.
        let text = question(&[], &[], &full).text;
        assert!(text.contains("quits now, they are lost."), "{text}");
        let told = [lines("It is in “a.xmp”.")].concat();
        let Question { title, text } = question(&[], &told, &full);
        assert_eq!(title, "Some ratings are in another sidecar");
        assert!(text.contains(&told[0]) && !text.contains("lost"), "{text}");
    }
}
