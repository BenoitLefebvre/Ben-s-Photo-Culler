//! Photos that are looked at closely. Instead of an image with every pixel, an edited
//! RAW has pieces, developed from the sensor data where the user looks.
//!
//! They lie over the large developed image, have its brightness, and are shown only
//! together with the one of the same edits. See `jobs::pieces` for how they are made.

use std::sync::Arc;
use std::time::{Duration, Instant};

use culler_core::PhotoId;
use culler_image::FileStamp;
use eframe::egui::Rect;

use super::{Library, Look, Size};
use crate::jobs::{
    AT_REST, Area, Closeup, Job, MOSAIC, Piece, Problem, SHORT_OF_MEMORY, Task, Trouble, Wish,
};

/// Under which the library notes that no pieces can be made.
const PIECES: (Size, Look) = (Size::Full, Look::Developed);
/// The pixels of the largest sensors, for photos that do not say.
const MOST_PIXELS: f32 = 151e6;

/// What is there of a photo that is looked at closely.
#[derive(Default)]
pub(crate) struct Close {
    /// Which state of the photo the large image shows, if that is developed. Pieces
    /// of any other must not be drawn over it.
    pub revision: Option<u64>,
    /// Those on screen that are there.
    pub pieces: Vec<Arc<Piece>>,
    /// All of them are, and as the photo is now.
    pub is_complete: bool,
    /// So is all around it that can be, and the view rests: the neighbors are next.
    pub is_settled: bool,
    /// Only they are missing: the large image is there.
    pub is_next: bool,
    /// It is being unpacked, or has been.
    pub is_begun: bool,
    pub is_kept: bool,
    /// Why there are none for now.
    pub shortcoming: Option<String>,
    /// When to ask again, although nothing changes on screen.
    pub again: Duration,
}

/// How often a window at rest asks, so that the photo stays unpacked.
const AGAIN: Duration = Duration::from_secs(1);

impl Library {
    /// Whether this photo is shown closely in pieces, and never as an image of
    /// `Size::Full`. Before its metadata is read, that may still change.
    pub(crate) fn has_pieces(&self, id: PhotoId, look: Look) -> bool {
        let (Some(state), Some(&index)) = (self.states.get(&id), self.index.get(&id)) else {
            return false;
        };
        let can_be_made = match state.failed.get(&PIECES) {
            // It is tried again when the folder is back.
            None | Some(Problem::Away) => true,
            Some(_) => false,
        };
        state.look(look) == Look::Edited
            && state.may_be_developable(self.photos[index].kind)
            // They are shown over the large developed image.
            && ![Look::Developed, Look::Edited].iter().any(|&look| state.failed.contains_key(&(Size::Large, look)))
            && can_be_made
    }

    /// The pieces of a photo that are there, as their width and their pixels, for tests.
    #[doc(hidden)]
    pub fn pixels_of_pieces(&self, id: PhotoId) -> Vec<(u32, Vec<u8>)> {
        let images = self.tools.images();
        let pieces = images.pieces_of(id).map(|piece| &piece.image);
        pieces
            .map(|image| (image.width, image.rgb.to_vec()))
            .collect()
    }

    /// Whether its pieces have failed for good, so that the quick picture is shown
    /// closely although the large one is developed.
    pub(crate) fn lacks_pieces(&self, id: PhotoId) -> bool {
        let failed = self
            .states
            .get(&id)
            .and_then(|state| state.failed.get(&PIECES));
        failed.is_some_and(|problem| *problem != Problem::Away)
    }

    /// The pieces of a photo on screen, in averages of `by`, which is 1 or 2.
    /// `visible` is what is seen of the photo, as fractions. Asks for those that are
    /// missing if `may_ask`, or if that has begun already. Only for photos that
    /// `has_pieces`, and to be called in each frame.
    pub(crate) fn pieces(&mut self, id: PhotoId, visible: Rect, by: u32, may_ask: bool) -> Close {
        let mut close = Close {
            again: AGAIN,
            ..Close::default()
        };
        let (Some(state), Some(&index)) = (self.states.get(&id), self.index.get(&id)) else {
            return close;
        };
        let wish = Wish {
            revision: state.image_revision,
            by,
            visible,
        };
        let has_failed = state.failed.contains_key(&PIECES);
        let mut lacks_memory = false;
        if has_failed {
            let fault = self.folder_fault.clone();
            let fault = fault.unwrap_or_else(|| "the photo cannot be read now".into());
            close.shortcoming = Some(fault);
        }
        let closeup = self.closeup(id, index, may_ask && !has_failed);
        if let Some(closeup) = &closeup {
            closeup.ask(wish);
            lacks_memory = closeup.lacks_memory_for(&wish);
            close.is_begun = true;
            close.is_kept = closeup.is_kept();
            if !close.is_kept {
                self.request(id, index, Task::Keep, true);
            }
        }
        let size = closeup.as_ref().and_then(|closeup| closeup.size(&wish));
        // What is shown is of the same edits as the large image under it.
        let shown = {
            let images = self.tools.images();
            images.revision((id, Size::Large, Look::Developed))
        };
        close.revision = shown;
        close.is_next = shown == Some(wish.revision);
        let mut is_ring_due = false;
        self.change_images(|images| {
            let Some(shown) = shown else { return };
            let of_shown = Wish {
                revision: shown,
                ..wish
            };
            // Also those that were made before the photo was last unpacked.
            let Some(size) = size.or_else(|| images.size_of_pieces(id, &of_shown)) else {
                return;
            };
            let area = Area::of(size, visible, 0);
            close.pieces = images.ask_pieces(area.keys(id, &of_shown), true);
            let count = area.keys(id, &of_shown).count();
            close.is_complete = close.is_next && close.pieces.len() == count;
            let on_screen: Vec<_> = area.keys(id, &of_shown).collect();
            let around = Area::of(size, visible, 1).keys(id, &of_shown);
            let around: Vec<_> = around.filter(|key| !on_screen.contains(key)).collect();
            let missing = around.len() - images.ask_pieces(around, false).len();
            is_ring_due = close.is_complete && missing > 0;
        });
        if let Some(closeup) = &closeup {
            closeup.await_pieces(!close.is_complete && !lacks_memory && !has_failed);
            self.tools.hold_work_ahead();
        }
        let Some(closeup) = closeup.filter(|closeup| closeup.is_kept() && close.is_next) else {
            return close;
        };
        if lacks_memory {
            if !close.is_complete {
                close.shortcoming = Some("not enough memory".into());
            }
            return close;
        }
        if !closeup.has_room_around(&wish) || self.tools.queue.others_wait(id)
            // All that is on screen comes first.
            || self.tools.closeups.are_others_awaited(id)
        {
            is_ring_due = false;
        }
        if close.is_complete {
            let left = AT_REST.saturating_sub(closeup.rest());
            let rests = left.is_zero();
            close.is_settled = rests && !is_ring_due;
            is_ring_due &= rests;
            if !rests {
                close.again = left;
            }
        }
        if !close.is_complete || is_ring_due {
            self.request(id, index, Task::Pieces, true);
        }
        close
    }

    /// Makes the same view of the next or the previous photo, before anybody asks for
    /// it, and then ends its helper. Whether it is there. One at a time, and only if
    /// there is room; to be called in each frame in which the photo on screen is
    /// settled.
    pub(crate) fn pieces_ahead(&mut self, id: PhotoId, visible: Rect, by: u32) -> bool {
        let (Some(state), Some(&index)) = (self.states.get(&id), self.index.get(&id)) else {
            return false;
        };
        let wish = Wish {
            revision: state.image_revision,
            by,
            visible,
        };
        let file_revision = state.file_revision;
        let Some((width, height)) = self.framing(id).map(|framing| framing.shown_size()) else {
            return false;
        };
        let found = self.tools.closeups.get(id);
        let found = found.filter(|one| one.file_revision == file_revision);
        let size = found.as_ref().and_then(|closeup| closeup.size(&wish));
        let (mut is_next, mut missing) = (false, 0);
        self.change_images(|images| {
            let size = size.or_else(|| images.size_of_pieces(id, &wish));
            // Good enough to count them.
            let size = size.unwrap_or((width / by, height / by));
            let keys: Vec<_> = Area::of(size, visible, 0).keys(id, &wish).collect();
            let count = keys.len();
            missing = count - images.ask_pieces(keys, false).len();
            let shown = images.revision((id, Size::Large, Look::Developed));
            is_next = shown == Some(wish.revision);
        });
        if missing == 0 {
            if found.is_some_and(|one| one.is_ahead()) {
                self.tools.closeups.end(id);
            }
            return is_next;
        }
        if !is_next {
            return false;
        }
        let closeup = match found {
            Some(closeup) => closeup,
            None => {
                if self.tools.closeups.has_ahead() || self.lacks_room_ahead(id, &wish) {
                    return false;
                }
                // Never more than two unpacked photos: this one, and that on screen.
                self.tools.closeups.end_all_left();
                let bytes = self.bytes_unpacked(id) as usize;
                if !self.tools.images().has_room_for(missing, bytes) {
                    return false;
                }
                match self.closeup(id, index, true) {
                    Some(closeup) => closeup,
                    None => return false,
                }
            }
        };
        if closeup.lacks_memory_for(&wish) || !closeup.has_room_around(&wish) {
            // Other work has taken the room. Unpacked, it would only take more.
            self.tools.closeups.end(id);
            self.no_room_ahead = Some((id, wish, Instant::now()));
            return false;
        }
        closeup.ask_ahead(wish);
        let task = match closeup.is_kept() {
            true => Task::Pieces,
            false => Task::Keep,
        };
        self.request(id, index, task, true);
        false
    }

    /// Whether there was no room a moment ago for this view of a neighbor. Else the
    /// neighbor would be unpacked again and again, as the room comes and goes.
    fn lacks_room_ahead(&self, id: PhotoId, wish: &Wish) -> bool {
        self.no_room_ahead.is_some_and(|(photo, of, since)| {
            (photo, of) == (id, *wish) && since.elapsed() < SHORT_OF_MEMORY
        })
    }

    /// The user has zoomed out: the neighbors need nothing more.
    pub(crate) fn end_ahead(&self) {
        self.tools.closeups.end_ahead(&[]);
    }

    /// Whether the view that was asked for ahead is there and its helper gone, for
    /// tests.
    #[doc(hidden)]
    pub fn has_view_ahead(&self, id: PhotoId) -> bool {
        self.tools.closeups.get(id).is_none() && self.tools.images().has_pieces_ahead(id)
    }

    /// The photo in its helper, which is begun if `may_begin`.
    fn closeup(&mut self, id: PhotoId, index: usize, may_begin: bool) -> Option<Arc<Closeup>> {
        let state = self.states.get(&id)?;
        let found = self.tools.closeups.get(id);
        if let Some(found) = found.filter(|one| one.file_revision == state.file_revision) {
            return Some(found);
        }
        if !may_begin || !state.is_developable(self.photos[index].kind) {
            return None;
        }
        let source = &state.source;
        let stamp = FileStamp {
            size: source.size,
            modified: source.modified,
        };
        let kept = self.tools.decoder.kept(&source.path, stamp);
        let bytes = self.bytes_unpacked(id) as usize;
        let tools = &self.tools;
        Some(tools.look_closely(id, state.file_revision, kept, bytes))
    }

    /// Whether the large image on screen is to stay until the one with the edits of
    /// now is developed. The quick one would take its place for a moment, and with
    /// it all pieces.
    pub(super) fn keeps_developed(&self, id: PhotoId, size: Size) -> bool {
        size == Size::Large
            && self.has_pieces(id, Look::Edited)
            && (self.tools.closeups.get(id)).is_some_and(|closeup| closeup.is_asked_for())
            && {
                let images = self.tools.images();
                images.revision((id, size, Look::Developed)).is_some()
            }
    }

    /// What its helper keeps in memory, whatever is cropped: all of the sensor.
    pub(crate) fn bytes_unpacked(&self, id: PhotoId) -> f32 {
        let metadata = self
            .states
            .get(&id)
            .and_then(|state| state.metadata.as_ref());
        let (width, height) = metadata.map_or((0, 0), |metadata| metadata.dimensions);
        let pixels = width as f32 * height as f32;
        MOSAIC * if pixels > 0.0 { pixels } else { MOST_PIXELS }
    }

    /// The photo is shown, but not closely any more. It stays unpacked for a moment,
    /// and nothing more is made of it.
    pub(crate) fn leave_closeup(&self, id: PhotoId) {
        if let Some(closeup) = self.tools.closeups.get(id) {
            closeup.leave();
            self.tools.hold_work_ahead();
        }
    }

    /// Whether pieces of it are still made, for tests.
    #[doc(hidden)]
    pub fn is_looked_at_closely(&self, id: PhotoId) -> bool {
        let closeup = self.tools.closeups.get(id);
        closeup.is_some_and(|closeup| closeup.is_asked_for())
    }

    /// Nobody looks at any photo closely from now on.
    pub(crate) fn end_closeups(&mut self) {
        self.tools.closeups.end_all();
    }

    pub(super) fn apply_closeup(&mut self, job: &Job, result: Result<(), Trouble>) -> bool {
        self.tools.queue.received(job);
        let is_doubtful = self.is_doubtful(job.photo, result.is_err());
        let Some(state) = self.states.get_mut(&job.photo) else {
            return false;
        };
        let now = match job.task {
            Task::Keep => state.file_revision,
            _ => state.image_revision,
        };
        if job.revision != now {
            return false;
        }
        let problem = match result {
            Ok(()) => return true,
            Err(Trouble::Ended) => return true,
            // Not the photo's fault, but of where it was before the app moved it. The
            // helper knows the new place, and the window asks for what it shows.
            Err(_) if job.source.path != state.source.path => return true,
            // Once it has been moved, it is asked for again.
            Err(_) if is_doubtful => return false,
            Err(Trouble::NoMemory) => {
                if let Some(closeup) = self.tools.closeups.get(job.photo) {
                    closeup.note_lack_of_memory();
                }
                return true;
            }
            Err(Trouble::Changed) => {
                // It is looked at again once the folder watch has told of that.
                if let Some(watch) = &self.watch {
                    watch.rescan();
                }
                Problem::Away
            }
            Err(Trouble::Problem(problem)) => problem,
        };
        if let Problem::Decoder(reason) = &problem {
            self.decoder_fault = Some(reason.clone());
        }
        state.failed.insert(PIECES, problem);
        self.tools.closeups.end(job.photo);
        true
    }
}

#[cfg(test)]
mod tests;
