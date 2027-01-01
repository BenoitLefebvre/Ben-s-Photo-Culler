//! How a photo is cropped and turned, for finding a point of it on screen.

use std::sync::Arc;

use culler_core::PhotoId;
use culler_develop::{Geometry, map_area};
use culler_image::{FocusArea, PixelBuf};

use super::{Library, Look, Origin, Size};
use crate::clipping::Marks;
use crate::jobs::Task;
use crate::zoom::Framing;

/// Where the camera focused, in the photo as shown.
#[derive(Debug, Clone, PartialEq)]
pub enum Focus {
    /// The file has not been read yet.
    Unread,
    NotRecorded,
    /// The same, for a camera whose way of recording it is not known.
    UnknownCamera,
    /// All of it is outside of the crop.
    CroppedAway,
    /// As fractions of the photo as shown. At least one.
    At(Vec<FocusArea>),
}

/// The cameras for which `culler_image` reads it.
fn is_known_to_record_focus(camera: &str) -> bool {
    let camera = camera.to_ascii_lowercase();
    ["canon eos", "fujifilm"]
        .iter()
        .any(|start| camera.starts_with(start))
}

impl Library {
    pub fn focus(&self, id: PhotoId) -> Focus {
        if !self.has_metadata_answer(id) {
            return Focus::Unread;
        }
        let (Some(metadata), Some(framing)) = (self.known(id), self.framing(id)) else {
            return Focus::NotRecorded;
        };
        if metadata.focus.is_empty() {
            return match is_known_to_record_focus(&metadata.camera) {
                true => Focus::NotRecorded,
                false => Focus::UnknownCamera,
            };
        }
        let geometry = Geometry {
            orientation: framing.orientation,
            crop: framing.crop,
        };
        let shown = |area| map_area(framing.stored, &geometry, area);
        let areas: Vec<_> = metadata.focus.iter().filter_map(shown).collect();
        match areas.is_empty() {
            true => Focus::CroppedAway,
            false => Focus::At(areas),
        }
    }

    /// What is pure white and pure black in a photo before edits, and what that
    /// was found in. From the first of these sizes that is in memory and shows
    /// the photo as it is now.
    pub(crate) fn marks(
        &mut self,
        id: PhotoId,
        sizes: &[Size],
        look: Look,
    ) -> Option<(Arc<Marks>, Origin)> {
        sizes.iter().find_map(|&size| {
            self.current_image(id, size, look)?;
            let look = self.current_look(id, size, look)?;
            let images = self.tools.images();
            let facts = images.facts((id, size, look))?;
            Some((Arc::clone(facts.marks.as_ref()?), facts.origin))
        })
    }

    /// Whether this look of the photo differs from the camera's picture in more
    /// than its crop.
    pub fn is_edited(&self, id: PhotoId, look: Look) -> bool {
        let state = self.states.get(&id);
        look == Look::Edited && state.is_some_and(|state| state.recipe.params.is_some())
    }

    /// What an image in memory was made from.
    pub fn origin(&self, id: PhotoId, size: Size, look: Look) -> Option<Origin> {
        let look = self.current_look(id, size, look)?;
        let images = self.tools.images();
        let facts = images.facts((id, size, look))?;
        Some(facts.origin)
    }

    /// The size of the whole photo and what part of it is shown. `None` until
    /// the metadata is read, and for photos that do not say.
    pub fn framing(&self, id: PhotoId) -> Option<Framing> {
        let state = self.states.get(&id)?;
        let metadata = state.metadata.as_ref()?;
        let (width, height) = metadata.dimensions;
        let of_file = || {
            let mut tags = metadata.tags.iter();
            let (_, value) = tags.find(|(name, _)| name == "Orientation")?;
            value.parse().ok()
        };
        let develop = state.recipe.develop.as_ref();
        (width > 0 && height > 0).then(|| Framing {
            stored: (width, height),
            orientation: state.recipe.orientation.or_else(of_file).unwrap_or(1),
            crop: develop.and_then(|develop| develop.crop),
        })
    }

    /// An image that is in memory and shows the photo as it is now. Unlike
    /// `image`, this does not ask for it, and gives no earlier one.
    pub fn current_image(&mut self, id: PhotoId, size: Size, look: Look) -> Option<Arc<PixelBuf>> {
        let look = self.current_look(id, size, look)?;
        Some(self.shown_image((id, size, look))?.0)
    }

    /// Whether an image is in memory, without asking for it. For tests.
    #[doc(hidden)]
    pub fn has_image(&mut self, id: PhotoId, size: Size, look: Look) -> bool {
        let looks = self.looks(id, size, look).iter();
        let images = self.tools.images();
        let mut keys = looks.map(|&look| (id, size, look));
        keys.any(|key| images.revision(key).is_some())
    }

    /// Whether an image has been asked for and is not here yet. For tests.
    #[doc(hidden)]
    pub fn is_on_its_way(&self, id: PhotoId, size: Size, look: Look) -> bool {
        let look = match (self.states.get(&id), look) {
            (Some(state), Look::Edited) => state.look(look),
            _ => look,
        };
        self.tools.queue.contains(id, Task::Image(size, look))
    }

    /// Whether `framing` and `metadata` say all that they ever will about the
    /// file of now.
    pub fn has_metadata_answer(&self, id: PhotoId) -> bool {
        let state = self.states.get(&id);
        state.is_some_and(|state| state.read.is_some())
    }
}
