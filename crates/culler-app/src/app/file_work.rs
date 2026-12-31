//! How work on files ended, as the status bar shows it.

use culler_core::files::Work;

use super::{CullerApp, Said};
use crate::files::{Outcome, STOPPED};
use crate::library::{Library, UndoHint};
use crate::ui::status::{count, plural};

#[derive(Default)]
pub(crate) struct FileWorkState {
    /// How the last work ended, until that is closed, undone or followed by
    /// other work.
    ended: Option<String>,
    /// When that was first shown, by the clock of the window.
    pub shown_at: Option<f64>,
    /// Of the photos being renamed, how many have been in Lightroom.
    from_lightroom: usize,
    /// The user has asked for a repair and is to be told if it does not help.
    is_repairing: bool,
}

impl FileWorkState {
    /// To be called when photos begin to be renamed.
    pub fn begun(&mut self, from_lightroom: usize) {
        self.from_lightroom = from_lightroom;
    }

    pub fn ended(&self) -> Option<&str> {
        self.ended.as_deref()
    }

    pub fn close(&mut self) {
        self.ended = None;
    }
}

impl CullerApp {
    /// To be called after each `poll` of the library.
    pub(super) fn update_file_work(&mut self) {
        if self.file_work.is_repairing && !self.library.is_repairing_files() {
            self.file_work.is_repairing = false;
            if self.library.leftover().is_some() {
                self.say(Said::Text("It could not be repaired yet.".into()));
            }
        }
        if self.library.is_working_on_files() {
            self.file_work.ended = None;
        }
        let Some(outcome) = self.library.take_outcome() else {
            return;
        };
        let from_lightroom = std::mem::take(&mut self.file_work.from_lightroom);
        self.file_work.ended = ended(&outcome);
        self.file_work.shown_at = None;
        if self.is_full_screen()
            && let Some(text) = &self.file_work.ended
        {
            // There is no status bar.
            self.say(Said::Text(text.clone()));
        }
        if outcome.is_stopped {
            // The same is told here.
            self.library.dismiss_notice();
        }
        if outcome.work == Work::Rename && !outcome.done.is_empty() && from_lightroom > 0 {
            let (number, find) = match from_lightroom {
                1 => ("1 of these photos has".to_owned(), "it under its new name"),
                many => (
                    format!("{} of these photos have", count(many)),
                    "them under their new names",
                ),
            };
            self.library.notify(format!(
                "{number} been in Lightroom. It does not find {find}. Undo repairs that."
            ));
        }
    }

    pub(crate) fn repair_files(&mut self) {
        self.library.repair_files();
        self.file_work.is_repairing = true;
    }

    /// Whether undo takes back the work whose end is shown, and not something
    /// that the user has done since.
    pub(crate) fn can_undo_file_work(&self) -> bool {
        matches!(self.library.next_undo(), Some(UndoHint::Files { .. }))
    }

    pub(crate) fn undo_file_work(&mut self) {
        if self.can_undo_file_work() {
            self.step_history("Undone", Library::undo);
        }
    }
}

/// `None` if there is nothing to say.
fn ended(outcome: &Outcome) -> Option<String> {
    let verb = match outcome.work {
        Work::Move | Work::CopyThenRemove => "moved",
        Work::Copy => "copied",
        Work::Rename => "renamed",
        Work::Trash => "moved to the Trash",
        Work::NewFolder | Work::RemoveFolder => return None,
    };
    let done: usize = outcome.done.iter().map(|done| done.unit.photos.len()).sum();
    let (waiting, failed): (Vec<_>, Vec<_>) =
        (outcome.failed.iter()).partition(|failed| outcome.is_stopped && failed.reason == STOPPED);
    let mut text = match outcome.is_stopped {
        true => {
            let all = done + failed.len() + waiting.len();
            format!(
                "Stopped. {} of {} {verb}",
                count(done),
                plural(all, "photo")
            )
        }
        false => format!("{} {verb}", plural(done, "photo")),
    };
    if !failed.is_empty() {
        text += &format!(", {} not", count(failed.len()));
    }
    Some(text + ".")
}
