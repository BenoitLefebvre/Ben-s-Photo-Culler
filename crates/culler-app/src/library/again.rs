//! Reading the open folder again because the user asks for it.
//!
//! This goes the way of `refocused`, and also tries again what that gives up. It
//! ends once the scan has answered, and the sidecars and the photos that could not
//! be read before have been read.

use std::collections::HashSet;

use culler_core::PhotoId;

use super::Library;
use super::apply::Tries;
use crate::jobs::Finished;

/// What was different in the open folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub new: usize,
    pub changed: usize,
    pub gone: usize,
    /// Folders in it came or went.
    pub has_other_folders: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    /// Files are being moved.
    Waiting,
    Scanning,
    /// The scan is over, what it asked for is not.
    Reading,
}

pub(super) struct Again {
    stage: Stage,
    new: HashSet<PhotoId>,
    changed: HashSet<PhotoId>,
    gone: HashSet<PhotoId>,
    has_other_folders: bool,
    /// Photos that could not be read before.
    retried: HashSet<PhotoId>,
}

impl Again {
    pub fn add_new(&mut self, id: PhotoId) {
        match self.gone.remove(&id) {
            true => self.changed.insert(id),
            false => self.new.insert(id),
        };
    }

    pub fn add_changed(&mut self, id: PhotoId) {
        self.changed.insert(id);
    }

    pub fn add_gone(&mut self, id: PhotoId) {
        // Nobody was told of one that came only now.
        if !self.new.remove(&id) {
            self.gone.insert(id);
        }
    }

    /// `part` is a file of `raw` now. That is one photo that is different, and neither a
    /// new one nor one that is gone.
    pub fn add_joined(&mut self, part: PhotoId, raw: PhotoId) {
        // Unless nobody was told of `part` either.
        if !self.new.remove(&part) {
            self.new.remove(&raw);
            self.changed.insert(raw);
        }
    }

    pub fn note_folders(&mut self) {
        self.has_other_folders = true;
    }

    pub fn add_retried(&mut self, id: PhotoId) {
        self.retried.insert(id);
    }

    /// The photo is not waited for: whether it can be read is for a later scan.
    pub fn give_up(&mut self, id: PhotoId) {
        self.retried.remove(&id);
    }
}

impl Library {
    /// Looks for all that is different in the open folder, and reads the sidecars
    /// and what could not be read before. `take_found` has the result. Work on files
    /// comes first. False if there is no folder or this has not ended yet.
    pub fn read_again(&mut self) -> bool {
        if self.root.as_os_str().is_empty() || self.again.is_some() {
            return false;
        }
        self.found = None;
        self.again = Some(Again {
            stage: Stage::Waiting,
            new: HashSet::new(),
            changed: HashSet::new(),
            gone: HashSet::new(),
            has_other_folders: false,
            retried: HashSet::new(),
        });
        self.step_again();
        true
    }

    pub fn is_reading_again(&self) -> bool {
        self.again.is_some()
    }

    /// What `read_again` has found, once. Nothing if the folder cannot be read, as
    /// `folder_fault` then says.
    pub fn take_found(&mut self) -> Option<Found> {
        self.found.take()
    }

    /// The scan for `read_again` is over, and what it found is applied.
    pub(super) fn end_scan(&mut self, opened: u64) -> bool {
        if let Some(again) = self.again.as_mut().filter(|_| opened == self.opened) {
            again.stage = Stage::Reading;
        }
        false
    }

    /// Goes on with `read_again` if what it waits for is over.
    pub(super) fn step_again(&mut self) {
        match self.again.as_ref().map(|again| again.stage) {
            Some(Stage::Waiting) if !self.is_working_on_files() => self.scan_again(),
            Some(Stage::Reading) => self.end_again(),
            _ => {}
        }
    }

    fn scan_again(&mut self) {
        let Some(watch) = &self.watch else {
            // The first scan is still to come, once cut off work is put right.
            self.again = None;
            self.catch_up(Tries::All);
            return;
        };
        let (opened, outbox) = (self.opened, self.tools.outbox.clone());
        watch.rescan_then(move || outbox.send(Finished::Scanned { opened }));
        if let Some(again) = &mut self.again {
            again.stage = Stage::Scanning;
        }
        self.catch_up(Tries::All);
    }

    fn end_again(&mut self) {
        if self.folder_fault.is_some() {
            self.again = None;
            return;
        }
        let Some(again) = &self.again else { return };
        let states = &self.states;
        let is_read = |id: &PhotoId| {
            let state = states.get(id);
            state.is_none_or(|state| state.read.is_some() && state.is_filled)
        };
        if self.ratings.is_loading() || !again.retried.iter().all(is_read) {
            return;
        }
        let Some(mut again) = self.again.take() else {
            return;
        };
        let is_well = |id: &PhotoId| {
            let state = states.get(id);
            state.is_some_and(|it| it.read == Some(Ok(())) && !it.has_own_problem())
        };
        again
            .changed
            .extend(again.retried.into_iter().filter(is_well));
        let is_old = |id: &&PhotoId| !again.new.contains(id) && !again.gone.contains(id);
        self.found = Some(Found {
            new: again.new.len(),
            changed: again.changed.iter().filter(is_old).count(),
            gone: again.gone.len(),
            has_other_folders: again.has_other_folders,
        });
    }
}
