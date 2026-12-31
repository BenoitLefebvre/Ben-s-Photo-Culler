//! Following photos that the app moves.

use std::collections::{HashMap, HashSet};

use culler_core::{Photo, PhotoId};

use super::Library;
use crate::cache;
use crate::jobs::{Look, Size};
use crate::moved::{Moved, Mover};

impl Library {
    /// Gets photos ready to be moved: from now on, ratings and labels are shown
    /// but not saved. Wait with the move until they are `settled`, and take the
    /// place of each sidecar from `photos` only then.
    #[doc(hidden)]
    pub fn freeze(&mut self, ids: &[PhotoId]) {
        for id in ids {
            if let Some(&index) = self.index.get(id) {
                let primary = &self.photos[index].primary;
                self.frozen.insert(*id, primary.clone());
                self.ratings.freeze(primary);
            }
        }
        self.apply_sidecar_news();
        self.ratings.load_more();
    }

    /// Whether nothing given to these frozen photos before is still to be saved.
    /// Also answers after another folder was opened.
    #[doc(hidden)]
    pub fn settled(&self, ids: &[PhotoId]) -> bool {
        let mut frozen = ids.iter().filter_map(|id| self.frozen.get(id));
        frozen.all(|primary| self.ratings.is_settled(primary))
    }

    /// For photos that were not moved after all. Those that were are thawed when
    /// the library hears of it.
    #[doc(hidden)]
    pub fn thaw(&mut self, ids: &[PhotoId]) {
        for id in ids {
            if let Some(primary) = self.frozen.remove(id) {
                self.ratings.thaw(&primary);
            }
        }
        self.apply_sidecar_news();
        for id in ids {
            let revision = self.new_revision();
            // What was read in between may be of another file, see `follow`.
            if let (Some(state), Some(&index)) = (self.states.get_mut(id), self.index.get(id))
                && self.tools.queue.take_doubt(*id)
            {
                state.start_over(revision);
                self.ratings.await_embedded(&self.photos[index].primary);
            }
            self.fill(*id);
        }
        self.ratings.load_more();
    }

    /// For the thread that moves photos.
    #[doc(hidden)]
    pub fn mover(&self) -> Mover {
        Mover::new(self.gate.clone(), self.tools.outbox.clone())
    }

    /// Applies a lot that is done.
    pub(super) fn apply_moved(&mut self, moved: &[Moved]) {
        self.relocate(moved);
        let arrived = moved.iter().filter_map(|moved| moved.to.as_ref());
        let arrived: HashSet<_> = arrived.map(|to| &to.primary).collect();
        for primary in &arrived {
            self.ratings.thaw(primary);
        }
        self.frozen.retain(|_, primary| !arrived.contains(primary));
        self.apply_sidecar_news();
        self.ratings.load_more();
    }

    /// Follows photos to where they are now. They keep their ids, revisions and
    /// images. One that left the open folder is dropped.
    pub(super) fn relocate(&mut self, moved: &[Moved]) {
        // This goes by the old paths.
        self.apply_sidecar_news();
        self.ratings.relocate(moved);
        self.apply_sidecar_news();
        let places: HashMap<_, _> = moved.iter().map(|m| (&m.from, &m.to)).collect();
        self.frozen.retain(|_, primary| match places.get(primary) {
            Some(Some(to)) => {
                primary.clone_from(&to.primary);
                true
            }
            Some(None) => false,
            None => true,
        });
        // First all out, then all in, since photos may have swapped their names.
        let ids: Vec<_> = moved.iter().map(|m| self.ids.remove(&m.from)).collect();
        let mut gone = HashSet::new();
        let mut followed = Vec::new();
        let mut renamed = Vec::new();
        for (Moved { from, to }, id) in moved.iter().zip(ids) {
            let Some(id) = id else { continue };
            let Some(to) = to else {
                gone.insert(id);
                // In case it comes back, as for any photo that is removed.
                self.ids.entry(from.clone()).or_insert(id);
                continue;
            };
            // Also elsewhere, in case it comes back.
            let other = self.ids.insert(to.primary.clone(), id);
            // If a folder scan was faster, it has two by now.
            if let Some(other) = other.filter(|other| *other != id) {
                let is_listed = |id| self.states.contains_key(id);
                if !is_listed(&id) && is_listed(&other) {
                    self.ids.insert(to.primary.clone(), other);
                    continue;
                }
                gone.insert(other);
            }
            if self.follow(id, to, &mut renamed) {
                followed.push(id);
            }
            if !self.source(to).is_with(&to.primary) {
                gone.insert(id);
                self.ratings.unlist(&to.primary);
            }
        }
        self.tools.cache.rename(&renamed);
        self.drop_photos(&gone);
        self.sort_photos();
        for id in followed {
            self.refresh(id);
            self.fill(id);
        }
    }

    /// Whether the photo is listed.
    fn follow(&mut self, id: PhotoId, to: &Photo, renamed: &mut Vec<cache::Rename>) -> bool {
        let source = self.source(to);
        let revision = self.new_revision();
        let (Some(&index), Some(state)) = (self.index.get(&id), self.states.get_mut(&id)) else {
            return false;
        };
        let photo = &mut self.photos[index];
        let old = photo.clone();
        *photo = Photo {
            id,
            xmp: old.xmp,
            captured: old.captured,
            captured_nanos: old.captured_nanos,
            problem: old.problem,
            sidecar_problem: old.sidecar_problem,
            ..to.clone()
        };
        state.scan_warning.clone_from(&to.sidecar_problem);
        for size in [Size::Grid, Size::Large] {
            for look in [Look::Edited, Look::Original] {
                let key = |source| cache::key(source, &state.recipe, size, look);
                renamed.push(cache::Rename {
                    from: key(&state.source),
                    to: key(&source),
                    source: source.clone(),
                });
            }
        }
        self.tools.queue.relocate(id, &source);
        state.source = source;
        // What was read since the file left may be of another one that took its
        // name, or an error because there was none.
        if self.tools.queue.take_doubt(id) {
            photo.problem = None;
            state.start_over(revision);
            self.ratings.await_embedded(&to.primary);
        }
        true
    }
}
