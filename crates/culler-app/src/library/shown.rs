//! What the filter asks about photos that have been read.

use culler_core::{PhotoId, Sidecar};
use culler_develop::{Geometry, output_size};
use culler_image::Metadata;

use super::Library;
use crate::jobs::Problem;

impl Library {
    /// Whether the photo's metadata is known, even if that is nothing because it
    /// cannot be read.
    pub fn is_read(&self, id: PhotoId) -> bool {
        self.states.get(&id).is_some_and(|state| {
            let is_tried = matches!(
                state.read,
                Some(Ok(()) | Err(Problem::Photo(_) | Problem::Passing(_)))
            );
            is_tried || state.metadata.is_some()
        })
    }

    pub fn sidecar(&self, id: PhotoId) -> Sidecar {
        let state = self.states.get(&id);
        state.map_or(Sidecar::Awaited, |state| state.sidecar)
    }

    /// Whether the rating and label of the photo are all that is known to be on
    /// disk: in the sidecar, or else in the photo itself.
    pub fn has_marks_answer(&self, id: PhotoId) -> bool {
        self.sidecar(id) != Sidecar::Awaited && self.has_metadata_answer(id)
    }

    /// Like `metadata`, to look at only.
    pub fn known(&self, id: PhotoId) -> Option<&Metadata> {
        self.states.get(&id)?.metadata.as_deref()
    }

    /// The size of the whole photo after rotation and crop. (0, 0) if unknown.
    pub fn shown_size(&self, id: PhotoId) -> (u32, u32) {
        let Some(state) = self.states.get(&id) else {
            return (0, 0);
        };
        let Some(metadata) = &state.metadata else {
            return (0, 0);
        };
        let geometry = Geometry {
            orientation: state.recipe.orientation.unwrap_or(metadata.orientation),
            crop: state.recipe.develop.as_ref().and_then(|all| all.crop),
        };
        output_size(metadata.dimensions, &geometry)
    }
}
