//! A note for the next start about ratings that could not be saved at the end.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

use culler_xmp::{Change, Rating};

use crate::files::flush;
use crate::library::UnsavedChange;
use crate::theme::label_name;

pub struct Unsaved {
    file: PathBuf,
    /// What could not be saved, one line for each. May be empty if only the
    /// fact is known.
    lines: Option<Vec<String>>,
    removal: Option<JoinHandle<()>>,
}

impl Unsaved {
    /// Reads `file`, so not for the window's thread.
    pub fn open(file: PathBuf) -> Self {
        let text = fs::read(&file).ok();
        let lines = text.map(|text| {
            let text = String::from_utf8_lossy(&text);
            text.lines().map(str::to_owned).collect()
        });
        Self {
            file,
            lines,
            removal: None,
        }
    }

    /// What was lost at the end of the last run, until dismissed.
    pub fn lines(&self) -> Option<&[String]> {
        self.lines.as_deref()
    }

    /// The user has read it.
    pub fn dismiss(&mut self) {
        if self.lines.take().is_some() {
            let file = self.file.clone();
            self.removal = Some(thread::spawn(move || {
                let _ = fs::remove_file(file);
            }));
        }
    }

    /// To be called last. `lost` is what could not be saved now, if anything.
    /// It is added to what has not been dismissed. Returns whether it is safe there.
    pub fn close(&mut self, lost: Option<&[String]>) -> bool {
        if let Some(removal) = self.removal.take() {
            let _ = removal.join();
        }
        if let Some(lost) = lost {
            let lines = self.lines.get_or_insert_default();
            lines.extend(lost.iter().map(|line| line.replace('\n', " ")));
            if let Err(error) = write(&self.file, lines) {
                eprintln!("Ratings were not saved, and no note could be left: {error}");
                return false;
            }
        }
        true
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

fn write(file: &Path, lines: &[String]) -> std::io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut file = fs::File::create(file)?;
    file.write_all(lines.join("\n").as_bytes())?;
    flush(&file)?;
    Ok(())
}
