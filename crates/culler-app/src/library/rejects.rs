//! What says that a photo is rejected, for when it is to go to the Trash.

use std::collections::HashMap;

use culler_core::PhotoId;
use culler_xmp::Rating;

use super::Library;
use super::files::Job;
use super::track::Embedded;
use crate::files::{CHANGED_ELSEWHERE, NOT_REJECTED, Rejected, Seen};

impl Library {
    /// For those photos of a job that are in the list.
    pub(super) fn rejected(&self, job: &Job) -> HashMap<PhotoId, Rejected> {
        let listed = job.ids().filter_map(|(main, id)| {
            let now = self
                .ids
                .get(main)
                .filter(|id| self.index.contains_key(id))?;
            Some((id, self.rejected_by(*now)))
        });
        listed.collect()
    }

    fn rejected_by(&self, id: PhotoId) -> Rejected {
        let photo = self.index.get(&id).map(|&index| &self.photos[index]);
        let photo = photo.ok_or(CHANGED_ELSEWHERE)?;
        if photo.xmp.rating != Some(Rating::Rejected) {
            return Err(NOT_REJECTED);
        }
        let track = self.ratings.get(&photo.primary).ok_or(CHANGED_ELSEWHERE)?;
        let sidecar = track.confirmed.as_ref().and_then(|data| data.rating);
        let mut files = Vec::new();
        // One without a rating counts too: it may have got one since.
        match track.seen {
            Some(seen) => files.push((track.path.clone(), seen)),
            None if sidecar.is_some() => return Err(CHANGED_ELSEWHERE),
            None => {}
        }
        if sidecar.is_none() {
            let state = self.states.get(&id).ok_or(CHANGED_ELSEWHERE)?;
            // Until it is read again, the rating is that of the file before.
            if track.reading != Embedded::Read {
                return Err(CHANGED_ELSEWHERE);
            }
            let seen = Seen {
                size: state.source.size,
                modified: state.source.modified,
            };
            files.push((state.source.path.clone(), seen));
        }
        Ok(files)
    }
}
