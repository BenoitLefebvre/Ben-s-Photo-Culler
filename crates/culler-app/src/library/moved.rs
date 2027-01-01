//! Following photos that the app moves.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use culler_core::{Photo, PhotoId, composed_path};

use super::Library;
use super::ratings::{Follow, Ratings, follow};
use crate::cache;
use crate::jobs::{Look, Size};
use crate::moved::{Gate, Moved, Mover, lock};
use crate::watch::Changes;

/// The main files of photos before and after one lot of moves, in which they may
/// have swapped their names. `None` for those that are gone.
pub(crate) type Places = HashMap<PathBuf, Option<PathBuf>>;

impl Library {
    /// Where photos have gone since the last call, the first lot first. Also those
    /// of a folder that is no longer open.
    pub(crate) fn take_places(&mut self) -> Vec<Places> {
        std::mem::take(&mut self.places)
    }

    /// The photos that have become part of a RAW in the list since the last call, each
    /// with that.
    pub(crate) fn take_heirs(&mut self) -> Vec<(PhotoId, PhotoId)> {
        std::mem::take(&mut self.heirs)
    }

    /// Whether this photo is still to be moved, so that its path is about to be
    /// wrong, or is already.
    pub(crate) fn is_to_move(&self, primary: &Path) -> bool {
        self.frozen.contains_key(primary) || self.is_planned(primary)
    }

    /// No work on files begins with these main files until this is called without
    /// them.
    pub(crate) fn keep_in_place(&mut self, files: Vec<Arc<[PathBuf]>>) {
        let is_less = files.len() < self.in_use.len();
        self.in_use = files;
        if is_less {
            self.settle_files();
        }
    }

    /// Whether photos of this mover are to stay in place for now.
    pub(super) fn is_in_use(&self, mover: &Mover) -> bool {
        let mut files = self.in_use.iter().flat_map(|files| files.iter());
        files.any(|file| {
            let movers = self.frozen.get(file);
            movers.is_some_and(|movers| movers.contains(&mover.number()))
        })
    }

    /// Gets the photos with these main files ready to be moved: from now on,
    /// ratings and labels are shown but not saved, until each was moved or the
    /// mover is dropped. That also holds for photos of a folder that is not open,
    /// should it be opened meanwhile.
    ///
    /// Wait with the move until they are `settled`, and take the place of each
    /// photo and sidecar from `photos` only then.
    #[doc(hidden)]
    pub fn freeze(&mut self, photos: &[PathBuf]) -> Mover {
        self.stop_looking_for_held();
        self.last_mover += 1;
        let number = self.last_mover;
        let new = photos.iter().filter(|it| !self.frozen.contains_key(*it));
        let new = new.filter_map(|primary| self.ids.get(primary).copied());
        self.tools.queue.note_begun(&new.collect());
        for primary in photos {
            self.frozen.entry(primary.clone()).or_default().push(number);
            self.ratings.freeze(primary);
        }
        self.apply_sidecar_news();
        self.ratings.load_more();
        Mover::new(number, self.shared.clone(), self.tools.outbox.clone())
    }

    /// Whether the photos of this mover can be moved: nothing given to them
    /// before is still to be saved, and no other mover comes first. Also answers
    /// after another folder was opened.
    #[doc(hidden)]
    pub fn settled(&self, mover: &Mover) -> bool {
        self.frozen.iter().all(|(primary, movers)| {
            !movers.contains(&mover.number())
                || movers.first() == Some(&mover.number()) && self.ratings.is_settled(primary)
        })
    }

    /// Whether a mover has photos that are listed with this folder, or lie above
    /// or below it.
    pub(super) fn moves_in(&self, mover: u64, folder: &Path) -> bool {
        self.frozen.iter().any(|(primary, movers)| {
            let its_folder = primary.parent().unwrap_or(primary);
            movers.contains(&mover)
                && (its_folder.starts_with(folder) || folder.starts_with(its_folder))
        })
    }

    /// The photos that this mover has not moved are saved again.
    pub(super) fn thaw(&mut self, mover: u64) {
        let photos = self.frozen.iter();
        let photos = photos.filter(|(_, movers)| movers.contains(&mover));
        let photos: Vec<_> = photos.map(|(primary, _)| primary.clone()).collect();
        self.release(mover, &photos);
        self.apply_sidecar_news();
        // What was read in between may be of another file, see `follow`.
        let (mut doubted, mut places) = (HashMap::new(), HashSet::new());
        for primary in &photos {
            let revision = self.new_revision();
            if let Some(&id) = self.ids.get(primary)
                && self.tools.queue.take_doubt(id)
            {
                self.tools.queue.keep_from(id, revision);
                doubted.insert(id, revision);
                places.insert(primary.clone());
            }
        }
        if !places.is_empty() {
            self.tools.cache.remove_photos(&places);
        }
        for primary in &photos {
            let Some(&id) = self.ids.get(primary) else {
                continue;
            };
            if let Some(state) = self.states.get_mut(&id)
                && let Some(&revision) = doubted.get(&id)
            {
                state.start_over(revision);
                self.tools.closeups.end(id);
                self.ratings.await_embedded(primary);
            }
            self.fill(id);
        }
        self.ratings.load_more();
    }

    /// Thaws those of these photos that no other mover waits for.
    fn release(&mut self, mover: u64, photos: &[PathBuf]) {
        for primary in photos {
            let Some(movers) = self.frozen.get_mut(primary) else {
                continue;
            };
            movers.retain(|other| *other != mover);
            if movers.is_empty() {
                self.frozen.remove(primary);
                match self.joined.remove(primary) {
                    Some(raw) => self.absorb(primary, &raw, primary),
                    None => self.ratings.thaw(primary),
                }
            }
        }
        if self.frozen.is_empty() {
            self.respelled.clear();
        }
    }

    /// These main files as they are listed: a drive can do that with accents in
    /// another form. The mover may name them as they are given.
    pub(super) fn as_listed(&mut self, photos: Vec<PathBuf>) -> Vec<PathBuf> {
        let is_known = |path: &PathBuf| self.ratings.get(path).is_some();
        if photos.iter().all(is_known) {
            return photos;
        }
        let known = self.ratings.photos();
        let known: HashMap<_, _> = known.map(|path| (composed_path(path), path)).collect();
        let mut respelled = Vec::new();
        let listed = photos
            .into_iter()
            .map(|path| match known.get(&composed_path(&path)) {
                Some(&now) if *now != path && !is_known(&path) => {
                    respelled.push((path, now.clone()));
                    now.clone()
                }
                _ => path,
            });
        let listed = listed.collect();
        self.respelled.extend(respelled);
        listed
    }

    /// For what a scan found of JPEG and HEIF files that belong to a RAW now. If there
    /// is only one, that is still the same photo for the user, and it keeps its id
    /// and history. Returns the others, whose ratings are for the RAW once that is
    /// listed. Those that wait for their mover may still leave without it.
    pub(super) fn join_before(&mut self, changes: &mut Changes) -> Vec<(PathBuf, PathBuf)> {
        let joined = std::mem::take(&mut changes.joined);
        if joined.is_empty() {
            return joined;
        }
        let mut counts: HashMap<&Path, usize> = HashMap::new();
        for (_, raw) in &joined {
            *counts.entry(raw).or_default() += 1;
        }
        let added: HashMap<_, _> = (changes.added.iter())
            .map(|photo| (photo.primary.as_path(), photo))
            .collect();
        let mut left = Vec::new();
        let mut followed = Vec::new();
        for (part, raw) in &joined {
            let id = self.ids.get(raw);
            let is_new = !id.is_some_and(|id| self.states.contains_key(id));
            let found = added.get(raw.as_path());
            if self.frozen.contains_key(part) {
                self.joined.insert(part.clone(), raw.clone());
            } else if let Some(&photo) = found.filter(|_| is_new && counts[raw.as_path()] == 1) {
                followed.push(Moved {
                    from: part.clone(),
                    to: Some(photo.clone()),
                });
            } else {
                left.push((part.clone(), raw.clone()));
            }
        }
        if !followed.is_empty() {
            let parts: HashSet<_> = followed.iter().map(|moved| &moved.from).collect();
            changes.removed.retain(|path| !parts.contains(path));
            self.relocate(&followed, false);
            for to in followed.iter().filter_map(|moved| moved.to.as_ref()) {
                self.ratings.reload(&to.primary);
                if let Some(&id) = self.ids.get(&to.primary) {
                    self.note_again(|again| again.add_changed(id));
                }
            }
        }
        left
    }

    /// Gives what is pending for a photo to the RAW that it belongs to now. If that is
    /// not possible, the user is told. `now` is its own path by now.
    pub(super) fn absorb(&mut self, part: &Path, raw: &Path, now: &Path) {
        if let (Some(part), Some(&raw)) = (self.ids.remove(part), self.ids.get(raw)) {
            self.heirs.push((part, raw));
        }
        self.ratings.absorb(part, raw, now);
        // What waits is for the note now, as if the user had given it to the RAW.
        let listed = self.ids.get(raw).and_then(|id| self.index.get(id));
        if let Some(&index) = listed {
            let photo = &self.photos[index];
            self.ratings.note_waiting(raw, (photo.size, photo.modified));
        }
        self.apply_sidecar_news();
    }

    /// A scan has found photos that wait for their mover under other paths: a
    /// drive can list accents in another form than the app has given them.
    pub(super) fn note_respelled(&mut self, moved: &[Moved]) {
        for Moved { from, to } in moved {
            let Some(to) = to.as_ref().filter(|_| self.frozen.contains_key(from)) else {
                continue;
            };
            let mut known = self.respelled.iter();
            let first = known.find(|(_, now)| *now == from);
            let first = first.map_or(from, |(first, _)| first).clone();
            self.respelled.insert(first, to.primary.clone());
        }
    }

    /// Applies a lot that is done. All in it are saved again but those in `kept`.
    pub(super) fn apply_moved(
        &mut self,
        mover: u64,
        gate: &Arc<Gate>,
        moved: &[Moved],
        kept: &[PathBuf],
    ) {
        let mut found = moved.to_vec();
        for Moved { from, .. } in &mut found {
            if let Some(now) = self.respelled.remove(from) {
                *from = now;
            }
        }
        self.follow_held(&found);
        let mut lot = Lot {
            library: self,
            renewed: Vec::new(),
        };
        follow(&mut lot, found);
        for id in lot.renewed {
            self.refresh(id);
            self.fill(id);
        }
        // The scan did not wait for a lot that was begun in another folder. And a
        // photo that was given up may still be there.
        let is_current = Arc::ptr_eq(gate, &lock(&self.shared).gate);
        let is_unsure = !is_current || moved.iter().any(|m| m.to.is_none());
        if let Some(watch) = self.watch.as_ref().filter(|_| is_unsure) {
            watch.rescan();
        }
        let arrived = moved.iter().filter_map(|moved| moved.to.as_ref());
        let arrived: Vec<_> = arrived.map(|to| to.primary.clone()).collect();
        // A folder opened before the move may have made the store read a sidecar in
        // the middle of it, which could be missing or that of another photo.
        for primary in &arrived {
            self.ratings.reload(primary);
        }
        let done = arrived.into_iter().filter(|now| !kept.contains(now));
        let done: Vec<_> = done.collect();
        self.release(mover, &done);
        self.apply_sidecar_news();
        self.ratings.load_more();
    }

    /// Follows photos to where they are now. They keep their ids, revisions and
    /// images. One that left the open folder is dropped.
    pub(super) fn relocate(&mut self, moved: &[Moved], by_app: bool) {
        let places = moved.iter().map(|Moved { from, to }| {
            let to = to.as_ref().map(|to| to.primary.clone());
            (from.clone(), to)
        });
        self.places.push(places.collect());
        for Moved { from, to } in moved {
            // It has left the RAW, or gone with it.
            self.joined.remove(from);
            if let Some(to) = to {
                let raws = self.joined.values_mut().filter(|raw| *raw == from);
                raws.for_each(|raw| raw.clone_from(&to.primary));
            }
        }
        // This goes by the old paths.
        self.apply_sidecar_news();
        self.ratings.relocate(moved, by_app);
        self.apply_sidecar_news();
        // First all out, then all in, since photos may have swapped their names.
        let frozen: Vec<_> = moved.iter().map(|m| self.frozen.remove(&m.from)).collect();
        for (Moved { to, .. }, movers) in moved.iter().zip(frozen) {
            if let (Some(to), Some(movers)) = (to, movers) {
                let known = self.frozen.entry(to.primary.clone()).or_default();
                known.extend(movers);
            }
        }
        let ids: Vec<_> = moved.iter().map(|m| self.ids.remove(&m.from)).collect();
        let mut gone = HashSet::new();
        let mut followed = Vec::new();
        let mut renamed = Vec::new();
        for (Moved { to, .. }, id) in moved.iter().zip(ids) {
            let Some(id) = id else { continue };
            let Some(to) = to else {
                // What is there later may be another photo, so it gets a new id.
                gone.insert(id);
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
                self.ratings.unlist(&to.primary, false);
            }
        }
        self.tools.cache.rename(&renamed);
        self.drop_photos(&gone);
        self.is_unsorted = true;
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
        // Another app may have changed it just before the move. The folder watch
        // will not notice, since it is told of the photo as it is now.
        let is_same = (old.size, old.modified) == (to.size, to.modified);
        for size in [Size::Grid, Size::Large] {
            for look in [Look::Edited, Look::Original, Look::Developed] {
                if !is_same {
                    continue;
                }
                let key = |source| cache::key(source, &state.recipe, size, look);
                renamed.push(cache::Rename {
                    from: key(&state.source),
                    to: key(&source),
                    source: source.clone(),
                });
            }
        }
        self.tools.queue.relocate(id, &source);
        self.tools.closeups.moved_to(id, source.path.clone());
        state.source = source;
        // What was read since the file left may be of another one that took its
        // name, or an error because there was none.
        if self.tools.queue.take_doubt(id) || !is_same {
            photo.problem = None;
            state.start_over(revision);
            self.tools.closeups.end(id);
            self.ratings.await_embedded(&to.primary);
        }
        true
    }
}

/// A lot that the library follows, and the photos to be looked at again after that.
struct Lot<'a> {
    library: &'a mut Library,
    renewed: Vec<PhotoId>,
}

impl Follow for Lot<'_> {
    fn ratings(&mut self) -> &mut Ratings {
        &mut self.library.ratings
    }

    fn relocate(&mut self, moved: &[Moved]) {
        self.library.relocate(moved, true);
    }

    fn join(&mut self, from: &Path, to: &Photo, now: &Path) {
        let library = &mut *self.library;
        let id = library.ids.get(from).copied();
        library.drop_photos(&id.into_iter().collect());
        let movers = library.frozen.remove(from).unwrap_or_default();
        if !movers.is_empty() {
            let known = library.frozen.entry(to.primary.clone()).or_default();
            known.extend(movers);
        }
        if let Some(&id) = library.ids.get(&to.primary) {
            // The folder watch knows the pair by now, and says nothing.
            library.update(id, to.clone());
            self.renewed.push(id);
        }
        library.absorb(from, &to.primary, now);
    }
}
