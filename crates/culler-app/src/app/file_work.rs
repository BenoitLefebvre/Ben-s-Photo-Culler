//! How work on files ended, as the status bar shows it.

use std::path::{Path, PathBuf};

use culler_core::files::Work;

use super::new_folder::is_for_folder;
use super::{CullerApp, Said};
use crate::command::Command;
use crate::files::{HAS_NO_TRASH, NO_TRASH, Outcome, STOPPED};
use crate::tree::name;
use crate::ui::status::{count, plural};

#[derive(Default)]
pub(crate) struct FileWorkState {
    /// How the last work ended, until that is closed, undone or followed by
    /// other work.
    ended: Option<String>,
    /// That work in the history, if it has done anything.
    number: Option<u64>,
    /// When that was first shown, by the clock of the window.
    pub shown_at: Option<f64>,
    /// Of the photos being renamed, how many have been in Lightroom.
    from_lightroom: usize,
    /// The names of the photos that it has not done.
    pub not_done: Vec<String>,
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
        if let Some(progress) = self.library.file_progress() {
            self.file_work.ended = None;
            // The photos that stayed are still among the errors.
            if !is_for_folder(progress.work) {
                self.file_work.not_done.clear();
            }
        }
        let Some(outcome) = self.library.take_outcome() else {
            return;
        };
        if is_for_folder(outcome.work) {
            self.file_work.ended = None;
            return;
        }
        let from_lightroom = std::mem::take(&mut self.file_work.from_lightroom);
        self.file_work.ended = ended(&outcome);
        let left = left(&outcome.left);
        let failed = outcome.failed.iter();
        self.file_work.not_done = failed.map(|failed| name(&failed.photo)).collect();
        self.file_work.number = self.library.last_done();
        self.file_work.shown_at = None;
        if self.is_full_screen()
            && let Some(text) = &self.file_work.ended
        {
            // There is no status bar.
            let text = [Some(text.clone()), left.clone()];
            let text: Vec<String> = text.into_iter().flatten().collect();
            self.say(Said::Text(text.join(" ")));
        }
        if outcome.is_stopped {
            // The same is told here.
            self.library.dismiss_notice();
        }
        if let Some(left) = left {
            let said = self.library.notice().map(|said| format!("{said} "));
            self.library.notify(said.unwrap_or_default() + &left);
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

    /// Shows the photos of the work that was cut off, or else the note about it.
    pub(crate) fn show_leftover(&mut self) {
        let mut files = self.library.leftover_photos().to_vec();
        if files.is_empty() {
            files.extend(self.library.note_folder().map(Path::to_owned));
        }
        self.open_in.show_any(files);
    }

    pub(crate) fn repair_files(&mut self) {
        self.library.repair_files();
        self.file_work.is_repairing = true;
    }

    /// The errors without what `leftover` says too.
    pub(crate) fn other_errors(&self) -> impl Iterator<Item = &String> {
        let leftover = self.library.leftover().unwrap_or_default();
        let errors = self.library.errors().iter();
        errors.filter(|line| !leftover.contains(line))
    }

    /// Whether undo takes back the work whose end is shown, and not something
    /// from before it or that the user has done since.
    pub(crate) fn can_undo_file_work(&self) -> bool {
        let number = self.file_work.number;
        number.is_some_and(|number| self.library.is_next_undo(number))
    }

    pub(crate) fn undo_file_work(&mut self) {
        if self.can_undo_file_work() {
            self.run(Command::Undo);
        }
    }
}

/// What to say of files that a move has left behind, if there are any.
fn left(files: &[PathBuf]) -> Option<String> {
    let is_video = |file: &&PathBuf| {
        let extension = file.extension().unwrap_or_default();
        extension.eq_ignore_ascii_case("mov")
    };
    let (videos, others): (Vec<_>, Vec<_>) = files.iter().partition(is_video);
    let such_as = |files: &[&PathBuf]| match files {
        [one] => format!(": “{}”.", name(one)),
        _ => format!(", such as “{}”.", name(files[0])),
    };
    let mut lines = Vec::new();
    if !videos.is_empty() {
        let photos = plural(videos.len(), "Live Photo");
        let end = such_as(&videos);
        lines.push(format!(
            "The video of {photos} stayed in the old folder{end}"
        ));
    }
    if !others.is_empty() {
        let files = plural(others.len(), "file");
        let their = if others.len() == 1 { "its" } else { "their" };
        let end = such_as(&others);
        lines.push(format!(
            "{files} stayed in the old folder, because two photos have {their} name{end}"
        ));
    }
    (!lines.is_empty()).then(|| lines.join(" "))
}

/// `None` if there is nothing to say.
fn ended(outcome: &Outcome) -> Option<String> {
    let verb = match outcome.work {
        Work::Move | Work::CopyThenRemove => "moved",
        Work::Copy => "copied",
        Work::Rename => "renamed",
        Work::Trash => crate::words::own("moved to the Trash"),
        Work::NewFolder | Work::RemoveFolder => return None,
    };
    let has_no_trash = outcome
        .failed
        .iter()
        .any(|it| it.reason == crate::words::own(HAS_NO_TRASH));
    if outcome.done.is_empty() && has_no_trash {
        return Some(format!(
            "{} Nothing was deleted.",
            crate::words::own(NO_TRASH)
        ));
    }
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
        false if done + failed.len() == 0 => format!("Nothing had to be {verb}"),
        false if failed.is_empty() => format!("{} {verb}", plural(done, "photo")),
        false => {
            let all = plural(done + failed.len(), "photo");
            format!("{} of {all} {verb}", count(done))
        }
    };
    text += match failed.len() {
        0 => ".".to_owned(),
        1 => ". 1 was not.".to_owned(),
        many => format!(". {} were not.", count(many)),
    }
    .as_str();
    Some(text)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use culler_core::files::OnClash;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;
    use crate::app::tests::config_in;
    use crate::files::{Moment, Order, Tools};

    #[test]
    fn a_ring_of_names_says_that_it_stops_after_the_last() {
        let folder = tempfile::tempdir().unwrap();
        let inside = folder.path().join("in");
        std::fs::create_dir(&inside).unwrap();
        // Only a long one says how far it is.
        const COUNT: usize = 100;
        let name = |n: usize| format!("p{:02}", n % COUNT);
        for n in 0..COUNT {
            std::fs::write(inside.join(name(n) + ".jpg"), name(n)).unwrap();
        }
        let config = config_in(folder.path());
        let mut harness = Harness::builder()
            .with_size([1200.0, 800.0])
            .build_eframe(|cc| CullerApp::new(&cc.egui_ctx, config));
        // Holds on before the first step until the button was clicked.
        let goes_on = Arc::<AtomicBool>::default();
        let waits_for = Arc::clone(&goes_on);
        let start = Instant::now();
        let is_late = move || start.elapsed() > Duration::from_secs(60);
        let hook = move |moment, _: &Path| {
            while moment == Moment::Step && !waits_for.load(Ordering::SeqCst) && !is_late() {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        };
        let tools = Tools {
            hook: Box::new(hook),
            ..Tools::default()
        };
        let journal = folder.path().join("journal");
        harness.state_mut().library.work_with(journal, tools);
        harness.state_mut().open(inside.clone());
        let until = |harness: &mut Harness<'_, CullerApp>,
                     what: &mut dyn FnMut(&mut CullerApp) -> bool| {
            while !what(harness.state_mut()) {
                assert!(!is_late());
                harness.step();
                std::thread::sleep(Duration::from_millis(1));
            }
            harness.step();
        };
        until(&mut harness, &mut |app| app.library.photos().len() == COUNT);
        let library = &mut harness.state_mut().library;
        let mut photos = library.photos().to_vec();
        photos.sort_by(|a, b| a.primary.cmp(&b.primary));
        let ids: Vec<_> = photos.iter().map(|photo| photo.id).collect();
        let names = ids.iter().zip(1..);
        let ring = names.map(|(id, next)| (*id, name(next))).collect();
        let order = Order::Rename(ring);
        library.prepare_files(&ids, order, OnClash::Skip).unwrap();
        until(&mut harness, &mut |app| {
            let prepared = app.library.take_prepared();
            let is_ready = prepared.is_some();
            if let Some(prepared) = prepared {
                app.library.run_files(prepared.plan);
            }
            is_ready
        });
        until(&mut harness, &mut |app| {
            let progress = app.library.file_progress();
            progress.is_some_and(|progress| !progress.can_stop)
        });
        harness.get_by_label("Stop").click();
        harness.step();
        harness.step();
        harness.get_by_label("Stops after the last…");
        goes_on.store(true, Ordering::SeqCst);
        until(&mut harness, &mut |app| !app.library.is_working_on_files());
        harness.get_by_label("100 photos renamed.");
        assert_eq!(std::fs::read(inside.join("p01.jpg")).unwrap(), b"p00");
    }
}
