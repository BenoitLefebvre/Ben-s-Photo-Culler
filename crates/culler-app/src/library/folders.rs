//! Folders that the user makes, names and removes again.

use std::path::PathBuf;
use std::sync::Arc;

use culler_core::files::{OnClash, Work};

use super::Library;
use super::files::Asked;
use crate::files::{Order, Outcome, Prepared};
use crate::tree::change_list;

/// What has happened to a folder, by the user or by undo and redo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderChange {
    Made(PathBuf),
    Named { from: PathBuf, to: PathBuf },
    Removed(PathBuf),
}

impl FolderChange {
    /// Where the folder was before, and where it is now.
    pub fn ends(&self) -> (Option<&PathBuf>, Option<&PathBuf>) {
        match self {
            Self::Made(folder) => (None, Some(folder)),
            Self::Named { from, to } => (Some(from), Some(to)),
            Self::Removed(folder) => (Some(folder), None),
        }
    }
}

impl Library {
    /// Like `prepare_files`, for an order to make or name a folder. The two do
    /// not get into each other's way. The answer is in `take_prepared_folder`.
    pub fn prepare_folder(&mut self, order: Order) -> Result<(), String> {
        self.check_files()?;
        self.files.prepared_folder = None;
        self.files.asked.push_back(Asked::Folder);
        if let Some(worker) = &self.files.worker {
            worker.prepare(Vec::new(), order, OnClash::Skip);
        }
        Ok(())
    }

    /// The answer to the last `prepare_folder`, once.
    pub fn take_prepared_folder(&mut self) -> Option<Prepared> {
        self.files.prepared_folder.take()
    }

    /// The folders made, named and removed since the last call. Nobody has been
    /// told: see `follow_folder`.
    pub fn take_folder_changes(&mut self) -> Vec<FolderChange> {
        std::mem::take(&mut self.files.folder_changes)
    }

    pub(super) fn note_folders(&mut self, outcome: &Outcome) {
        let steps = outcome.done.iter().flat_map(|done| &done.unit.steps);
        let changes = steps.filter_map(|step| {
            let from = step.from.clone();
            Some(match (outcome.work, step.to.clone()) {
                (Work::NewFolder, None) => FolderChange::Made(from),
                (Work::NewFolder, Some(to)) => FolderChange::Named { from, to },
                // Under the name it had last.
                (Work::RemoveFolder, to) => FolderChange::Removed(to.unwrap_or(from)),
                _ => return None,
            })
        });
        for change in changes.collect::<Vec<_>>() {
            if let FolderChange::Named { from, to } = &change {
                self.follow_held_in(from, to);
            }
            self.files.folder_changes.push(change);
        }
    }

    /// Takes over a change in `folders` and in the corrections of clocks, before
    /// the open folder has been looked at again.
    pub fn follow_folder(&mut self, change: &FolderChange) {
        let (from, to) = change.ends();
        if let (Some(from), Some(to)) = (from, to) {
            self.clocks.rename_folder(from, to);
        }
        let parent = to.or(from).and_then(|folder| folder.parent());
        if !parent.is_some_and(|parent| self.shows(parent)) {
            return;
        }
        if self.is_listed && !self.is_recursive {
            let mut folders = self.folders.to_vec();
            change_list(&mut folders, &self.root, change);
            self.folders = Arc::from(folders);
        }
        // The system may not report it, and a look from before may be on its way.
        if let Some(watch) = &self.watch {
            watch.rescan();
        }
    }
}
