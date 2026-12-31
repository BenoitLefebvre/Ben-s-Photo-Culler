//! What the filter asks about photos that have been read.

use culler_core::PhotoId;
use culler_develop::{Geometry, output_size};

use super::Library;
use crate::jobs::Problem;

impl Library {
    /// Whether `metadata` is all there will be, even if that is nothing because
    /// the photo cannot be read.
    pub fn is_read(&self, id: PhotoId) -> bool {
        self.states.get(&id).is_some_and(|state| {
            let is_tried = matches!(
                state.read,
                Some(Ok(()) | Err(Problem::Photo(_) | Problem::Passing(_)))
            );
            is_tried || state.metadata.is_some()
        })
    }

    /// The size of the whole photo after rotation and crop. (0, 0) if unknown.
    pub fn shown_size(&self, id: PhotoId) -> (u32, u32) {
        let Some(state) = self.states.get(&id) else {
            return (0, 0);
        };
        let Some(metadata) = &state.metadata else {
            return (0, 0);
        };
        // The tags are sorted. There is no other place for it in the metadata.
        let tag = |name: &str| {
            let at = metadata.tags.binary_search_by(|(tag, _)| (**tag).cmp(name));
            Some(&metadata.tags[at.ok()?].1)
        };
        let of_file = || tag("Orientation").and_then(|value| value.parse().ok());
        let geometry = Geometry {
            orientation: state.recipe.orientation.or_else(of_file).unwrap_or(1),
            crop: state.recipe.develop.as_ref().and_then(|all| all.crop),
        };
        output_size(metadata.dimensions, &geometry)
    }
}
