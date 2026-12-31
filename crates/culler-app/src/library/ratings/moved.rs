//! Ratings of photos that the app moves.
//!
//! While its files are on their way, no sidecar of a photo may be read or
//! written. So the photo is frozen first. What the user changes from then on is
//! kept as `later`. What was changed before still goes to the old place, and the
//! move has to wait for that.

use std::path::Path;

use culler_core::Photo;
use culler_xmp::Change;

use super::{Load, Ratings, Retry, Track, add, error_line, extensions, lose};
use crate::moved::Moved;

impl Ratings {
    /// Changes from now on are shown and held, until `thaw`. Those from before
    /// are saved without waiting for the metadata.
    pub fn freeze(&mut self, primary: &Path) {
        if let Some(track) = self.by_photo.get_mut(primary) {
            track.is_frozen = true;
            self.send(primary);
        }
    }

    /// Whether the files of a frozen photo can be moved: nothing from before is
    /// still to be saved, and its sidecar has been read, or cannot be. Only then
    /// is it known which one is its own.
    pub fn is_settled(&self, primary: &Path) -> bool {
        self.by_photo.get(primary).is_none_or(|track| {
            let is_read = matches!(track.load, Load::Loaded | Load::Failed);
            is_read && !track.is_held() && !track.is_sent()
        })
    }

    /// Saves what was held, where the sidecar is now.
    pub fn thaw(&mut self, primary: &Path) {
        let Some(track) = self.by_photo.get_mut(primary) else {
            return;
        };
        track.is_frozen = false;
        track.is_stale |= track.is_doubtful;
        let later = std::mem::take(&mut track.later);
        add(&mut track.held, &later);
        if track.is_stale {
            // What is known of the sidecar may be wrong. `tidy` has it read again,
            // and what is held waits for that.
        } else if track.is_held() {
            self.save_soon(primary);
        } else if track.load == Load::Failed {
            // A retry may have come and gone.
            self.load_again(primary);
        }
        self.tidy(primary);
    }

    /// Follows photos to where they are now, with all that is known and held.
    /// They stay frozen. All moves of a lot have to come at once, since photos
    /// may have swapped their names.
    pub fn relocate(&mut self, moved: &[Moved]) {
        let taken: Vec<_> = moved
            .iter()
            .map(|Moved { from, .. }| {
                let track = self.by_photo.remove(from);
                if let Some(track) = &track
                    && self.by_sidecar.get(&track.path).is_some_and(|p| p == from)
                {
                    self.by_sidecar.remove(&track.path);
                }
                (track, self.lost.remove(from))
            })
            .collect();
        for (Moved { from, to }, (track, lost)) in moved.iter().zip(taken) {
            let now = to.as_ref().map_or(from, |to| &to.primary);
            if let Some((change, reason)) = lost {
                lose(&mut self.lost, now, &change, &reason);
            }
            match (track, to) {
                (Some(track), Some(to)) => self.settle(track, to),
                (Some(track), None) => self.give_up(from, &track),
                (None, _) => {}
            }
        }
    }

    fn settle(&mut self, mut track: Track, to: &Photo) {
        let primary = &to.primary;
        // Nothing should be on its way. If it is, its result will name the old
        // place, so it is sent again.
        track.hold_all(&to.sidecar.path);
        if let Some(known) = self.by_photo.get_mut(primary) {
            // The folder scan was faster. What was changed there is newer.
            known.is_frozen |= track.is_frozen;
            let mut older = track.held;
            add(&mut older, &track.later);
            for newer in [&known.sent, &known.held, &known.later] {
                older.rating = older.rating.filter(|_| newer.rating.is_none());
                older.label = older.label.filter(|_| newer.label.is_none());
            }
            add(&mut known.held, &older);
            known.update_shown();
            return;
        }
        (track.extension, track.extensions) = extensions(to);
        let sidecar = to.sidecar.path.clone();
        track.scanned.clone_from(&sidecar);
        track.path.clone_from(&sidecar);
        track.exists |= to.sidecar.exists;
        if track.load != Load::Loaded {
            // An answer or a retry would name the old place too.
            track.load = Load::Queued;
            track.retry = Retry::Unused;
            track.is_urgent = false;
            self.to_load.push_back(primary.clone());
        }
        self.by_photo.insert(primary.clone(), track);
        let displaced = self.by_sidecar.insert(sidecar, primary.clone());
        if let Some(other) = displaced.filter(|other| other != primary) {
            self.use_own_sidecar(&other);
        }
    }

    /// Nobody knows where the photo is.
    fn give_up(&mut self, primary: &Path, track: &Track) {
        let mut change = Change::default();
        for part in [&track.sent, &track.held, &track.later] {
            add(&mut change, part);
        }
        if change != Change::default() {
            let reason = "The change was not saved, because the photo is not where it was.";
            lose(&mut self.lost, primary, &change, reason);
            self.news.errors.push(error_line(primary, reason));
            self.news.refused.push(primary.to_owned());
        }
    }
}
