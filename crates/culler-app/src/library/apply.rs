//! How the library takes in finished work, and what it asks for next.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use culler_core::{CameraKey, Correction, FileKind, Photo, PhotoId, Reading, Sidecar};
use culler_develop::{Geometry, is_developed, output_size};
use culler_image::{Metadata, Sharpness};
use culler_xmp::{Develop, XmpData, merge};

use super::Library;
use super::again::Again;
use super::clocks::set_time;
use crate::files::FileEvent;
use crate::jobs::{Finished, Job, Look, Made, Problem, Recipe, Size, Source, Task};
use crate::watch::Changes;

/// Whether RAW photos of this camera can be developed. `culler_develop` goes by
/// the model alone, and this has the make before it.
fn is_developed_name(camera: &str) -> bool {
    let model = camera.split_once(' ').map_or(camera, |(_, model)| model);
    is_developed(model)
}

/// What `Library` knows about a photo besides [`Photo`].
pub(super) struct State {
    pub source: Arc<Source>,
    pub(super) file_revision: u64,
    pub image_revision: u64,
    pub recipe: Arc<Recipe>,
    /// The sidecar has been loaded, or could not be.
    pub is_answered: bool,
    /// Not the same as `is_answered`: the photo may have changed to another
    /// sidecar since.
    pub sidecar: Sidecar,
    /// Of the current or, until it is read again, the previous file.
    pub metadata: Option<Arc<Metadata>>,
    /// See `Library::shown_size`. Kept, as the grid asks for that of every photo.
    pub shown_size: (u32, u32),
    /// The camera and its own time, as last read.
    pub reading: Reading,
    /// Whether the metadata of the current file has been read, or why not.
    pub read: Option<Result<(), Problem>>,
    /// The same for the sharpness.
    pub sharpness: Option<Result<Sharpness, Problem>>,
    /// Images of the current revision that could not be made.
    pub failed: HashMap<(Size, Look), Problem>,
    /// What was tried again after a passing problem with the current file.
    retried: HashSet<Task>,
    /// The thumbnail has been made, or cannot be, or there was no room for it.
    pub is_filled: bool,
    /// The same for the one developed from the RAW.
    pub is_developed_filled: bool,
    /// The current file cannot be developed from the RAW, whatever the edits.
    is_undevelopable: bool,
    /// Some image of the current file could be made.
    is_shown: bool,
    /// The warning of the folder scan.
    pub scan_warning: Option<String>,
}

/// Which failures are tried again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Tries {
    /// Those that were not the photo's fault.
    Faultless,
    /// Also those that may have been, but only once for each task.
    Once,
    All,
}

impl State {
    /// To be called after each change of `metadata` or `recipe`.
    pub(super) fn update_size(&mut self) {
        self.shown_size = self.metadata.as_ref().map_or((0, 0), |metadata| {
            let geometry = Geometry {
                orientation: self.recipe.orientation.unwrap_or(metadata.orientation),
                crop: self.recipe.develop.as_ref().and_then(|all| all.crop),
            };
            output_size(metadata.dimensions, &geometry)
        });
    }

    /// Whether it is known how the image has to look.
    fn is_ready(&self, kind: FileKind, has_edits: bool) -> bool {
        let extension = self.source.path.extension();
        let is_dng = extension.is_some_and(|e| e.eq_ignore_ascii_case("dng"));
        let can_embed_edits = kind != FileKind::Raw || is_dng;
        self.is_answered && (has_edits || !can_embed_edits || self.read.is_some())
    }

    /// The same image serves both looks if there is nothing to develop.
    pub(super) fn look(&self, look: Look) -> Look {
        match self.recipe.params {
            Some(_) => look,
            None => Look::Original,
        }
    }

    /// Whether the edits are worth developing the RAW, which is possible as far as
    /// is known. That needs the metadata.
    pub(super) fn is_developable(&self, kind: FileKind) -> bool {
        self.has_raw_edits(kind)
            && self.read == Some(Ok(()))
            && (self.metadata.as_ref()).is_some_and(|metadata| is_developed_name(&metadata.camera))
    }

    /// The same, but it may not be known yet.
    pub(super) fn may_be_developable(&self, kind: FileKind) -> bool {
        self.is_developable(kind) || (self.has_raw_edits(kind) && self.read.is_none())
    }

    fn has_raw_edits(&self, kind: FileKind) -> bool {
        kind == FileKind::Raw && self.recipe.params.is_some() && !self.is_undevelopable
    }

    /// The photo has to be read and decoded again. Until then, the earlier image
    /// and metadata stay.
    pub(super) fn start_over(&mut self, revision: u64) {
        self.file_revision = revision;
        self.image_revision = revision;
        self.read = None;
        self.sharpness = None;
        self.retried.clear();
        self.failed.clear();
        self.is_filled = false;
        self.is_developed_filled = false;
        self.is_undevelopable = false;
        self.is_shown = false;
    }

    /// Whether the file or its thumbnail could not be read for a reason that may be
    /// the photo's.
    pub(super) fn has_own_problem(&self) -> bool {
        let is_own = |it: &Problem| matches!(it, Problem::Photo(_) | Problem::Passing(_));
        // Without a developed one, the photo is shown all the same.
        let mut failed = (self.failed.iter()).filter(|((_, look), _)| *look != Look::Developed);
        matches!(&self.read, Some(Err(problem)) if is_own(problem))
            || failed.any(|((size, _), problem)| *size == Size::Grid && is_own(problem))
    }

    /// Forgets failures, so that the work is done again.
    fn retry(&mut self, tries: Tries) {
        let retried = &mut self.retried;
        let mut is_final = |task, problem: &Problem| match problem {
            Problem::Photo(_) => tries != Tries::All,
            Problem::Passing(_) => match tries {
                Tries::Faultless => true,
                Tries::Once => !retried.insert(task),
                Tries::All => false,
            },
            Problem::Decoder(_) | Problem::Away => false,
        };
        self.read
            .take_if(|r| r.as_ref().is_err_and(|p| !is_final(Task::Metadata, p)));
        self.sharpness
            .take_if(|s| s.as_ref().is_err_and(|p| !is_final(Task::Sharpness, p)));
        let (is_filled, is_developed_filled) = (&mut self.is_filled, &mut self.is_developed_filled);
        self.failed.retain(|&(size, look), problem| {
            let stays = is_final(Task::Image(size, look), problem);
            match look {
                Look::Developed => *is_developed_filled &= stays,
                _ => *is_filled &= stays,
            }
            stays
        });
    }
}

impl Library {
    /// Applies what still matters while shutting down. False if a change was
    /// given up.
    pub(super) fn apply_last(&mut self, finished: Finished) -> bool {
        if let Finished::Files(event) = finished {
            // How it ended is told. Ratings have to go where a repair puts the
            // photos.
            let given_up = |library: &Self| {
                let unsaved = library.ratings.unsaved();
                unsaved
                    .iter()
                    .filter(|change| change.reason.is_some())
                    .count()
            };
            let before = given_up(self);
            if let FileEvent::Finished(_)
            | FileEvent::Repairing { .. }
            | FileEvent::Repaired { .. } = event
            {
                self.apply_file_event(event);
            }
            return given_up(self) <= before;
        }
        let before = self.errors.len();
        if matches!(
            finished,
            Finished::Sidecar(_)
                | Finished::RetrySidecar(..)
                | Finished::Moved { .. }
                | Finished::Thaw(_)
        ) {
            self.apply(finished);
            self.settle_repair();
        }
        self.errors.len() == before
    }

    pub(super) fn apply(&mut self, finished: Finished) -> bool {
        match finished {
            Finished::Metadata { job, result } => self.apply_metadata(&job, result),
            Finished::Image {
                job,
                result,
                decoded,
            } => self.apply_image(&job, result, decoded),
            Finished::Sharpness { job, result } => self.apply_sharpness(&job, result),
            Finished::Closeup { job, result } => self.apply_closeup(&job, result),
            Finished::Folder { opened, found } => {
                if opened != self.opened {
                    return false;
                }
                match found {
                    Ok(mut changes) => {
                        if let Some(folders) = changes.folders.take() {
                            if self.is_listed && *folders != *self.folders {
                                self.note_again(Again::note_folders);
                            }
                            self.folders = folders.into();
                        }
                        self.apply_changes(changes);
                        self.is_listed = true;
                    }
                    Err(problem) => self.folder_fault = Some(problem),
                }
                true
            }
            Finished::Scanned { opened } => self.end_scan(opened),
            Finished::Moved {
                mover,
                gate,
                moved,
                kept,
            } => {
                self.note_moved(mover, &moved);
                self.apply_moved(mover, &gate, &moved, &kept);
                true
            }
            Finished::Thaw(mover) => {
                self.thaw(mover);
                false
            }
            Finished::Files(event) => self.apply_file_event(event),
            Finished::Sidecar(event) => {
                self.ratings.handle(event);
                self.apply_sidecar_news()
            }
            Finished::RetrySidecar(primary, number) => {
                self.ratings.retry(&primary, number);
                false
            }
            Finished::Held(event) => {
                self.apply_held(event);
                true
            }
        }
    }

    pub(super) fn apply_sidecar_news(&mut self) -> bool {
        let news = self.ratings.take_news();
        let has_changed = !news.changed.is_empty() || !news.errors.is_empty();
        self.errors.extend(news.errors);
        let id = |primary: &PathBuf| self.ids.get(primary).copied();
        self.refused.extend(news.refused.iter().filter_map(id));
        for (primary, values) in news.learned {
            if let Some(id) = id(&primary) {
                let known = self.learned.entry(id).or_default();
                known.rating = values.rating.or(known.rating);
                known.label = values.label.or(known.label.take());
            }
        }
        if let Some(again) = &mut self.again {
            // Not one that is gone, and was kept for a change that waits.
            let reread = news.reread.iter().filter_map(id);
            let reread = reread.filter(|id| self.states.contains_key(id));
            reread.for_each(|id| again.add_changed(id));
        }
        for primary in news.changed {
            if let Some(&id) = self.ids.get(&primary) {
                self.refresh(id);
                self.fill(id);
            }
        }
        has_changed
    }

    /// Tells undo what `apply_sidecar_news` has gathered. That takes a walk
    /// through the whole history, so it is done once for all of it.
    pub(super) fn update_history(&mut self) {
        if self.learned.is_empty() && self.refused.is_empty() {
            return;
        }
        #[cfg(test)]
        {
            self.history_updates += 1;
        }
        self.undo.learn(&std::mem::take(&mut self.learned));
        self.undo.forget(&std::mem::take(&mut self.refused));
    }

    fn apply_metadata(
        &mut self,
        job: &Job,
        result: Result<(Arc<Metadata>, Option<XmpData>), Problem>,
    ) -> bool {
        self.tools.queue.received(job);
        let is_doubtful = self.is_doubtful(job.photo, result.is_err());
        let current = self.states.get_mut(&job.photo);
        let Some(state) = current.filter(|state| state.file_revision == job.revision) else {
            return false;
        };
        if job.source.path != state.source.path {
            return self.ask_again(job.photo);
        }
        // Its files may be on their way. Then this is asked for again.
        if is_doubtful {
            return false;
        }
        let photo = &mut self.photos[self.index[&job.photo]];
        match &result {
            Ok((_, embedded)) => self.ratings.set_embedded(&photo.primary, embedded.clone()),
            Err(Problem::Photo(_)) => self.ratings.set_embedded(&photo.primary, None),
            Err(Problem::Passing(_) | Problem::Decoder(_) | Problem::Away) => {
                self.ratings.embedded_is_unreadable(&photo.primary);
            }
        }
        match result {
            // The folder watch has not noticed yet, or the folder is back. It
            // does not count, so it is asked for again.
            Err(Problem::Away) if self.folder_fault.is_none() => {
                self.apply_sidecar_news();
                self.note_again(|again| again.give_up(job.photo));
                return false;
            }
            Ok((metadata, _)) => {
                // `refresh` corrects the time.
                state.reading = Reading {
                    camera: CameraKey::new(&metadata.camera, metadata.serial_number()),
                    own: metadata.captured,
                    nanos: metadata.captured_nanos,
                    correction: Correction::NONE,
                };
                state.metadata = Some(metadata);
                state.update_size();
                state.read = Some(Ok(()));
                self.decoder_works();
            }
            Err(problem) => {
                if let Problem::Decoder(reason) = &problem {
                    self.decoder_fault = Some(reason.clone());
                } else if problem != Problem::Away {
                    state.metadata = None;
                    state.update_size();
                }
                state.read = Some(Err(problem));
            }
        }
        self.apply_sidecar_news();
        self.refresh(job.photo);
        self.fill(job.photo);
        true
    }

    fn apply_image(&mut self, job: &Job, result: Result<Made, Problem>, decoded: bool) -> bool {
        self.tools.queue.received(job);
        let Task::Image(size, look) = job.task else {
            return false;
        };
        let is_doubtful = self.is_doubtful(job.photo, result.is_err());
        if let Ok(Made::Pixels { image, facts, look }) = &result {
            let state = self.states.get(&job.photo);
            let is_right = !is_doubtful
                && state.is_some_and(|state| {
                    state.image_revision == job.revision && state.source.path == job.source.path
                });
            // At once, so that nobody takes its room in between.
            self.change_images(|images| {
                images.arrived(facts.bytes_with(image));
                let key = |look| (job.photo, size, look);
                let developed = images.revision(key(Look::Developed));
                // The better one takes the place of the other, or that would be
                // shown again if this one had to go.
                let is_late = *look == Look::Edited && developed == Some(job.revision);
                if is_right && !is_late {
                    match look {
                        Look::Developed => images.remove(key(Look::Edited)),
                        // That one is of older edits.
                        Look::Edited => images.remove(key(Look::Developed)),
                        Look::Original => {}
                    }
                    images.insert(key(*look), Arc::clone(image), facts.clone(), job.revision);
                    if size == Size::Large {
                        // Those of older edits were shown over the older one.
                        images.retain_pieces(|key| {
                            key.photo != job.photo || key.revision == job.revision
                        });
                    }
                }
            });
        }
        let current = self.states.get_mut(&job.photo);
        let Some(state) = current.filter(|state| state.image_revision == job.revision) else {
            return false;
        };
        if job.source.path != state.source.path {
            return self.ask_again(job.photo);
        }
        if (result == Err(Problem::Away) && self.folder_fault.is_none()) || is_doubtful {
            // As for metadata.
            if !is_doubtful {
                self.note_again(|again| again.give_up(job.photo));
            }
            return false;
        }
        let photo = &mut self.photos[self.index[&job.photo]];
        match look {
            // The large one brings the thumbnail.
            Look::Developed => {
                let is_made = matches!(result, Ok(Made::Pixels { .. } | Made::Unseen));
                state.is_developed_filled |= job.fill || (size == Size::Large && is_made);
            }
            _ => state.is_filled |= job.fill,
        }
        match result {
            Ok(Made::Skipped) => {}
            Ok(Made::NotDevelopable) => state.is_undevelopable = true,
            Ok(_) => {
                state.is_shown = true;
                photo.problem = None;
                if decoded {
                    self.decoder_works();
                }
            }
            Err(problem) => {
                match &problem {
                    // A photo with a thumbnail can be shown after all.
                    Problem::Photo(reason) | Problem::Passing(reason)
                        if !state.is_shown && size != Size::Full && look != Look::Developed =>
                    {
                        photo.problem = Some(reason.clone());
                    }
                    Problem::Decoder(reason) => self.decoder_fault = Some(reason.clone()),
                    _ => {}
                }
                state.failed.insert((size, look), problem);
            }
        }
        true
    }

    /// Whether a result may be that of another file, or of none, because the app
    /// is moving the photo.
    pub(super) fn is_doubtful(&self, id: PhotoId, has_failed: bool) -> bool {
        let Some(&index) = self.index.get(&id) else {
            return false;
        };
        self.frozen.contains_key(&self.photos[index].primary)
            && (has_failed || self.tools.queue.is_doubtful(id))
    }

    /// For a result from where the photo was before the app moved it. By then,
    /// another photo may have had that name.
    pub(super) fn ask_again(&mut self, id: PhotoId) -> bool {
        self.fill(id);
        // The window asks for what it shows.
        true
    }

    pub(super) fn decoder_works(&mut self) {
        if self.decoder_fault.take().is_some() {
            self.retry_failed(Tries::Faultless);
        }
    }

    /// To be told what `read_again` counts, if it is at work.
    pub(super) fn note_again(&mut self, note: impl FnOnce(&mut Again)) {
        if let Some(again) = &mut self.again {
            note(again);
        }
    }

    /// Tries again what failed.
    pub(super) fn retry_failed(&mut self, tries: Tries) {
        let ids: Vec<_> = self.photos.iter().map(|photo| photo.id).collect();
        for (index, id) in ids.into_iter().enumerate() {
            if let Some(state) = self.states.get_mut(&id) {
                if tries == Tries::All
                    && state.has_own_problem()
                    && let Some(again) = &mut self.again
                {
                    again.add_retried(id);
                }
                state.retry(tries);
                if state.read.is_none() {
                    self.ratings.await_embedded(&self.photos[index].primary);
                }
            }
            self.fill(id);
        }
    }

    fn apply_changes(&mut self, mut changes: Changes) {
        self.folder_fault = None;
        // A photo dropped a moment ago can be back.
        self.finish_list();
        if !changes.moved.is_empty() {
            self.note_respelled(&changes.moved);
            self.relocate(&changes.moved, false);
            for to in changes.moved.iter().filter_map(|moved| moved.to.as_ref()) {
                self.ratings.reload(&to.primary);
            }
        }
        let joined = self.join_before(&mut changes);
        for (raw, part) in &changes.parted {
            self.ratings.part(raw, part);
        }
        // The app may have moved a photo to where a scan then finds it anew.
        let known = changes.added.extract_if(.., |photo| {
            let id = self.ids.get(&photo.primary);
            id.is_some_and(|id| self.states.contains_key(id))
        });
        changes.changed.extend(known);
        // And none may be missing for good because the two do not agree.
        let ids = &self.ids;
        let states = &self.states;
        let unknown = changes.changed.extract_if(.., |photo| {
            let id = ids.get(&photo.primary);
            !id.is_some_and(|id| states.contains_key(id))
        });
        changes.added.extend(unknown);
        if !changes.removed.is_empty() {
            let removed: HashSet<_> = changes.removed.iter().collect();
            let ids = removed.iter().filter_map(|p| self.ids.get(*p).copied());
            let ids: HashSet<PhotoId> = ids.collect();
            let parts: HashSet<_> = joined.iter().map(|(part, _)| part).collect();
            let as_parts: HashSet<_> = parts.iter().filter_map(|p| self.ids.get(*p)).collect();
            let listed = ids.iter().filter(|id| self.states.contains_key(id));
            for &id in listed.filter(|id| !as_parts.contains(id)) {
                if let Some(again) = &mut self.again {
                    again.add_gone(id);
                }
            }
            self.drop_photos(&ids);
            for primary in &changes.removed {
                if !parts.contains(primary) {
                    self.ratings.unlist(primary, true);
                }
            }
            // The indices are needed below, and an id can come back.
            self.finish_list();
        }
        let mut refreshed: Vec<PhotoId> = Vec::new();
        self.is_unsorted |= !changes.added.is_empty();
        for mut photo in changes.added {
            let next_id = &mut self.next_id;
            photo.id = *self.ids.entry(photo.primary.clone()).or_insert_with(|| {
                *next_id += 1;
                PhotoId(*next_id - 1)
            });
            let revision = self.new_revision();
            let state = State {
                source: self.source(&photo),
                file_revision: revision,
                image_revision: revision,
                recipe: Arc::default(),
                is_answered: false,
                sidecar: Sidecar::Awaited,
                metadata: None,
                shown_size: (0, 0),
                reading: Reading::default(),
                read: None,
                sharpness: None,
                failed: HashMap::new(),
                retried: HashSet::new(),
                is_filled: false,
                is_developed_filled: false,
                is_undevelopable: false,
                is_shown: false,
                scan_warning: photo.sidecar_problem.take(),
            };
            self.states.insert(photo.id, state);
            // The first listing is no news.
            if self.is_listed
                && let Some(again) = &mut self.again
            {
                again.add_new(photo.id);
            }
            self.ratings.list(photo.id, &photo);
            if self.frozen.contains_key(&photo.primary) {
                self.ratings.freeze(&photo.primary);
            }
            self.ratings.await_embedded(&photo.primary);
            refreshed.push(photo.id);
            self.joined.remove(&photo.primary);
            self.photos.push(photo);
        }
        self.finish_list();
        for (part, raw) in joined {
            if let (Some(&part), Some(&raw)) = (self.ids.get(&part), self.ids.get(&raw)) {
                self.note_again(|again| again.add_joined(part, raw));
            }
            self.absorb(&part, &raw, &part);
        }
        for photo in changes.changed {
            if let Some(&id) = self.ids.get(&photo.primary) {
                self.update(id, photo);
                refreshed.push(id);
            }
        }
        for primary in &changes.touched {
            self.ratings.reload(primary);
        }
        self.apply_sidecar_news();
        for id in refreshed {
            self.refresh(id);
            self.fill(id);
        }
        if changes.returned {
            self.look_for_held();
            self.ratings.reload_failed();
            self.retry_failed(Tries::Faultless);
        }
    }

    /// Takes photos off the list. `finish_list` has to follow.
    pub(super) fn drop_photos(&mut self, ids: &HashSet<PhotoId>) {
        for id in ids {
            self.states.remove(id);
            self.tools.queue.forget(*id);
            self.tools.closeups.end(*id);
        }
        self.is_unsorted |= !ids.is_empty();
    }

    /// Puts the list in order after photos came, went or moved. Until then, those
    /// without a state are still in it. That takes a walk through the whole list,
    /// so it is done once for all of them.
    pub(super) fn finish_list(&mut self) {
        if !std::mem::take(&mut self.is_unsorted) {
            return;
        }
        #[cfg(test)]
        {
            self.sorts += 1;
        }
        let states = &self.states;
        self.photos.retain(|photo| states.contains_key(&photo.id));
        self.change_images(|images| {
            images.retain(|(id, ..)| states.contains_key(&id));
            images.retain_pieces(|key| states.contains_key(&key.photo));
        });
        self.photos.sort_by(|a, b| a.primary.cmp(&b.primary));
        let ids = self.photos.iter().map(|photo| photo.id);
        self.index = ids.zip(0..).collect();
    }

    /// Applies what a scan found about a photo that is already listed.
    pub(super) fn update(&mut self, id: PhotoId, found: Photo) {
        let source = self.source(&found);
        let revision = self.new_revision();
        let (Some(&index), Some(state)) = (self.index.get(&id), self.states.get_mut(&id)) else {
            return;
        };
        self.ratings.list(id, &found);
        state.scan_warning = found.sidecar_problem;
        let photo = &mut self.photos[index];
        // That it has a sidecar now can be the app's own work. What is in that counts.
        let is_other = source != state.source
            || (&photo.paired, photo.paired_size) != (&found.paired, found.paired_size);
        if let Some(again) = self.again.as_mut().filter(|_| is_other) {
            again.add_changed(id);
        }
        photo.paired = found.paired;
        photo.shared_sidecar = found.shared_sidecar;
        photo.paired_size = found.paired_size;
        photo.created = found.created;
        photo.modified_day = found.modified_day;
        if source != state.source || found.problem.is_some() {
            photo.size = found.size;
            photo.modified = found.modified;
            photo.problem = found.problem;
            state.source = source;
            state.start_over(revision);
            // Else it would count once the photo is moved. While it is being moved,
            // what was found can be another photo with its name.
            if !self.frozen.contains_key(&photo.primary) {
                self.tools.queue.take_doubt(id);
            }
            self.tools.closeups.end(id);
            self.ratings.await_embedded(&photo.primary);
        }
    }

    pub(super) fn source(&self, photo: &Photo) -> Arc<Source> {
        Arc::new(Source {
            path: photo.primary.clone(),
            root: Arc::clone(&self.root),
            is_recursive: self.is_recursive,
            size: photo.size,
            modified: photo.modified,
        })
    }

    pub(super) fn new_revision(&mut self) -> u64 {
        self.last_revision += 1;
        self.last_revision
    }

    /// Updates what follows from the sidecar and the embedded XMP.
    pub(super) fn refresh(&mut self, id: PhotoId) {
        let revision = self.new_revision();
        let (Some(&index), Some(state)) = (self.index.get(&id), self.states.get_mut(&id)) else {
            return;
        };
        let photo = &mut self.photos[index];
        set_time(photo, &mut state.reading, &self.clocks);
        let Some(track) = self.ratings.get(&photo.primary) else {
            return;
        };
        photo.xmp = merge(Some(track.shown.clone()), track.embedded.clone());
        photo.sidecar.exists = track.exists;
        photo.sidecar.path.clone_from(&track.path);
        state.is_answered = track.is_answered;
        state.sidecar = match (&track.confirmed, track.is_unreadable) {
            (Some(_), _) => Sidecar::Known,
            (None, true) => Sidecar::Unreadable,
            (None, false) => Sidecar::Awaited,
        };
        let warning = track.problem.as_ref().or(state.scan_warning.as_ref());
        photo.sidecar_problem = warning.cloned();

        let orientation = track.shown.orientation;
        if orientation != state.recipe.orientation || photo.xmp.develop != state.recipe.develop {
            let crop = |develop: &Option<Develop>| develop.as_ref().and_then(|all| all.crop);
            let has_moved = orientation != state.recipe.orientation
                || crop(&photo.xmp.develop) != crop(&state.recipe.develop);
            state.recipe = Arc::new(Recipe::new(orientation, photo.xmp.develop.clone()));
            state.update_size();
            state.image_revision = revision;
            state.failed.clear();
            state.is_filled = false;
            state.is_developed_filled = false;
            if has_moved {
                // They would lie elsewhere now.
                self.change_images(|images| images.retain_pieces(|key| key.photo != id));
            }
        }
        self.spare_unrejected(id);
    }

    /// Makes thumbnails again that had to go for an image with every pixel.
    pub(super) fn refill(&mut self) {
        let missing = self.tools.cache.take_missing();
        let here = missing
            .iter()
            .filter(|source| Arc::ptr_eq(&source.root, &self.root));
        let ids: HashSet<_> = here
            .filter_map(|source| self.ids.get(&source.path))
            .collect();
        for id in ids.into_iter().copied().collect::<Vec<_>>() {
            if let Some(state) = self.states.get_mut(&id) {
                state.is_filled = false;
                state.is_developed_filled = false;
                self.fill(id);
            }
        }
    }

    /// Queues what every photo needs, whether it is on screen or not: the
    /// metadata, the thumbnail, also as developed from the RAW, and the sharpness
    /// if somebody wants to know. The last two come after all quick work of the
    /// folder.
    pub(super) fn fill(&mut self, id: PhotoId) {
        let (Some(&index), Some(state)) = (self.index.get(&id), self.states.get(&id)) else {
            return;
        };
        let look = state.look(Look::Edited);
        let is_filled = state.is_filled;
        let is_developing =
            state.is_developable(self.photos[index].kind) && !state.is_developed_filled;
        if state.read.is_none() {
            self.request(id, index, Task::Metadata, false);
        }
        if !is_filled {
            self.request(id, index, Task::Image(Size::Grid, look), false);
        }
        if is_developing {
            self.request(id, index, Task::Image(Size::Grid, Look::Developed), false);
        }
        self.measure(id);
    }

    /// Queues a job. An image that is not ready to be made gets its sidecar or
    /// metadata sooner instead, if somebody waits for it.
    pub(super) fn request(&mut self, id: PhotoId, index: usize, task: Task, is_wanted: bool) {
        let (photo, state) = (&self.photos[index], &self.states[&id]);
        let mut task = task;
        if let Task::Image(..) = task {
            let track = self.ratings.get(&photo.primary);
            let has_edits = track.is_some_and(|track| track.shown.develop.is_some());
            if !state.is_ready(photo.kind, has_edits) {
                if !is_wanted {
                    return;
                }
                self.ratings.hurry(&photo.primary);
                if state.read.is_some() {
                    return;
                }
                task = Task::Metadata;
            }
        }
        let job = Job {
            photo: id,
            task,
            revision: match task {
                Task::Metadata | Task::Sharpness | Task::Keep => state.file_revision,
                Task::Image(..) | Task::Pieces => state.image_revision,
            },
            fill: match task {
                Task::Metadata | Task::Sharpness => true,
                Task::Keep | Task::Pieces => false,
                Task::Image(size, look) => {
                    let is_shown = [state.look(Look::Edited), Look::Developed].contains(&look);
                    size == Size::Grid && is_shown
                }
            },
            source: Arc::clone(&state.source),
            recipe: Arc::clone(&state.recipe),
            needs: 0,
            dimensions: state
                .metadata
                .as_ref()
                .filter(|_| state.read == Some(Ok(())))
                .map(|metadata| metadata.dimensions)
                .filter(|&(width, height)| width > 0 && height > 0),
        };
        self.tools.queue.put(job, is_wanted);
    }
}
