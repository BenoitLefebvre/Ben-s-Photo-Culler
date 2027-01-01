//! Edited RAW photos: the picture developed from the sensor data takes the place
//! of the quick one.
//!
//! The window does not have to know of it: it asks for `Look::Edited` and gets the
//! better one of the two. Once that is there, the quick one is dropped, so that it
//! is not shown again.

use culler_core::{Photo, PhotoId};

use super::{Library, Look, Size};
use crate::jobs::Task;

impl Library {
    /// Under which looks an image can be that is shown as `look`, the best first.
    pub(super) fn looks(&self, id: PhotoId, size: Size, look: Look) -> &'static [Look] {
        let state = self.states.get(&id);
        match state.map_or(look, |state| state.look(look)) {
            Look::Original => &[Look::Original],
            // None is developed with every pixel yet.
            _ if size == Size::Full => &[Look::Edited],
            _ => &[Look::Developed, Look::Edited],
        }
    }

    /// Under which look the image is that shows the photo as it is now, if there
    /// is one in memory.
    pub(super) fn current_look(&self, id: PhotoId, size: Size, look: Look) -> Option<Look> {
        let revision = self.states.get(&id)?.image_revision;
        let looks = self.looks(id, size, look);
        let images = self.tools.images();
        let is_current = |look: &&Look| images.revision((id, size, **look)) == Some(revision);
        looks.iter().find(is_current).copied()
    }

    /// Whether `image` gives, as `Look::Edited`, the picture developed from the
    /// RAW.
    pub fn is_developed(&self, id: PhotoId, size: Size) -> bool {
        self.current_look(id, size, Look::Edited) == Some(Look::Developed)
    }

    /// The same for an image asked for under this `look`.
    pub(crate) fn is_shown_developed(&self, id: PhotoId, size: Size, look: Look) -> bool {
        self.current_look(id, size, look) == Some(Look::Developed)
    }

    /// Whether a better image is still to be developed, or may be.
    pub(crate) fn awaits_developed(&self, id: PhotoId, size: Size) -> bool {
        let (Some(state), Some(&index)) = (self.states.get(&id), self.index.get(&id)) else {
            return false;
        };
        size != Size::Full
            && state.may_be_developable(self.photos[index].kind)
            // Without a quick image, none is developed.
            && ![Look::Developed, Look::Edited].iter().any(|&look| state.failed.contains_key(&(size, look)))
            && !self.is_developed(id, size)
    }

    pub(super) fn request_developed(&mut self, id: PhotoId, index: usize, size: Size) {
        // The thumbnail of a photo in the loupe comes with its large image.
        let is_viewed = self.focused == Some(id) || self.near.contains(&id);
        if self.awaits_full && (size == Size::Large || is_viewed) {
            return;
        }
        let kind = self.photos[index].kind;
        if self.states[&id].is_developable(kind) && self.awaits_developed(id, size) {
            self.request(id, index, Task::Image(size, Look::Developed), true);
        }
    }

    /// Asks for the large developed image, also if the quick one is not in memory.
    /// False if none will come now.
    pub(crate) fn develop_large(&mut self, id: PhotoId) -> bool {
        let (Some(state), Some(&index)) = (self.states.get(&id), self.index.get(&id)) else {
            return false;
        };
        let is_coming = !self.awaits_full
            && state.is_developable(self.photos[index].kind)
            && self.awaits_developed(id, Size::Large);
        if is_coming {
            // So that it stays until it has been looked at.
            self.shown_image((id, Size::Large, Look::Developed));
            self.request_developed(id, index, Size::Large);
        }
        is_coming
    }

    /// Whether the large developed image will come, but only once the user does not wait
    /// for every pixel of a photo any more.
    pub(crate) fn is_put_off(&self, id: PhotoId) -> bool {
        let state = self.states.get(&id).zip(self.index.get(&id));
        self.awaits_full
            && state.is_some_and(|(state, &index)| state.is_developable(self.photos[index].kind))
            && self.awaits_developed(id, Size::Large)
    }

    /// Says whether the user waits for every pixel of a photo, or may do so soon.
    /// No large image is developed meanwhile, since that would hold it up for
    /// seconds, and one that has begun is given up. When this begins with another
    /// photo, it has to be called before `set_priority`. Gives whether this is
    /// news, after which images have to be asked for again.
    pub fn await_full(&mut self, awaits: bool) -> bool {
        let is_new = awaits != self.awaits_full;
        if awaits && is_new {
            self.tools.queue.drop_large_developing(&[]);
        }
        self.awaits_full = awaits;
        is_new
    }

    /// Whether the image with every pixel is not there, but may come.
    pub(crate) fn is_full_missing(&self, id: PhotoId, look: Look) -> bool {
        let Some(state) = self.states.get(&id) else {
            return false;
        };
        let has_failed = state.failed.contains_key(&(Size::Full, state.look(look)));
        !has_failed && self.current_look(id, Size::Full, look).is_none()
    }

    /// How many pictures are still to be developed, but 0 unless one of those is
    /// for a photo on screen.
    pub fn developing(&self) -> usize {
        let queue = &self.tools.queue;
        let is_awaited = |&&id: &&PhotoId| {
            [Size::Large, Size::Grid].into_iter().any(|size| {
                let task = Task::Image(size, Look::Developed);
                self.awaits_developed(id, size) && queue.contains(id, task)
            })
        };
        let on_screen = self.focused.iter().chain(&self.visible);
        let on_screen = on_screen.filter(is_awaited).count();
        if on_screen == 0 {
            return 0;
        }
        let is_to_do = |photo: &&Photo| {
            let state = self.states.get(&photo.id);
            state.is_some_and(|s| s.is_developable(photo.kind) && !s.is_developed_filled)
        };
        self.photos.iter().filter(is_to_do).count().max(on_screen)
    }

    /// Whether any work is waiting or being done. For tests.
    #[doc(hidden)]
    pub fn is_busy(&self) -> bool {
        self.tools.queue.is_busy()
    }
}

#[cfg(test)]
pub(super) mod tests;
