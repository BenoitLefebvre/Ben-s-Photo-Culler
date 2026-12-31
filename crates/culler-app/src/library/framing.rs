//! How a photo is cropped and turned, for finding a point of it on screen.

use std::sync::Arc;

use culler_core::PhotoId;
use culler_image::PixelBuf;

use super::{Library, Look, Size};
use crate::jobs::Task;
use crate::zoom::Framing;

impl Library {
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
        let state = self.states.get(&id)?;
        let (image, revision) = self.tools.images().get((id, size, state.look(look)))?;
        (revision == state.image_revision).then_some(image)
    }

    /// Whether an image is in memory, without asking for it. For tests.
    #[doc(hidden)]
    pub fn has_image(&mut self, id: PhotoId, size: Size, look: Look) -> bool {
        let look = self.states.get(&id).map_or(look, |state| state.look(look));
        self.tools.images().get((id, size, look)).is_some()
    }

    /// Whether an image has been asked for and is not here yet. For tests.
    #[doc(hidden)]
    pub fn is_on_its_way(&self, id: PhotoId, size: Size, look: Look) -> bool {
        let look = self.states.get(&id).map_or(look, |state| state.look(look));
        self.tools.queue.contains(id, Task::Image(size, look))
    }

    /// Whether `framing` and `metadata` say all that they ever will about the
    /// file of now.
    pub fn has_metadata_answer(&self, id: PhotoId) -> bool {
        let state = self.states.get(&id);
        state.is_some_and(|state| state.read.is_some())
    }
}
