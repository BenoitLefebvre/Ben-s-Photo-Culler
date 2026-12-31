//! How sharp photos are where the camera focused. That is for the filter only,
//! and takes minutes in a large folder, so photos are measured while somebody
//! wants to know, after all other work.

use culler_core::PhotoId;
use culler_image::Sharpness;

use super::Library;
use crate::jobs::{Job, Problem, Task};

impl Library {
    /// Has every photo measured in the background, or no more of them. The
    /// answers known by then stay.
    pub fn measure_sharpness(&mut self, is_wanted: bool) {
        if std::mem::replace(&mut self.measures_sharpness, is_wanted) == is_wanted {
            return;
        }
        if !is_wanted {
            self.tools.queue.drop_task(Task::Sharpness);
            return;
        }
        let ids: Vec<_> = self.photos.iter().map(|photo| photo.id).collect();
        for id in ids {
            self.measure(id);
        }
    }

    /// `None` until it is known. A photo that cannot be read, or has no focus
    /// point, is not sure without being measured.
    pub fn sharpness(&self, id: PhotoId) -> Option<Sharpness> {
        let state = self.states.get(&id)?;
        let has_focus = || state.metadata.as_ref().is_some_and(|m| !m.focus.is_empty());
        match (&state.read, &state.sharpness) {
            (Some(Err(Problem::Photo(_) | Problem::Passing(_))), _)
            | (_, Some(Err(Problem::Photo(_) | Problem::Passing(_)))) => Some(Sharpness::NotSure),
            (Some(Ok(())), _) if !has_focus() => Some(Sharpness::NotSure),
            (_, Some(Ok(sharpness))) => Some(*sharpness),
            _ => None,
        }
    }

    /// Queues that, if it is wanted and not known. The metadata has to be there
    /// first, since it says whether there is anything to measure.
    pub(super) fn measure(&mut self, id: PhotoId) {
        let (Some(&index), Some(state)) = (self.index.get(&id), self.states.get(&id)) else {
            return;
        };
        let is_due = state.read == Some(Ok(())) && state.sharpness.is_none();
        if self.measures_sharpness && is_due && self.sharpness(id).is_none() {
            self.request(id, index, Task::Sharpness, false);
        }
    }

    pub(super) fn apply_sharpness(
        &mut self,
        job: &Job,
        result: Result<Sharpness, Problem>,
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
        // As for metadata.
        if (result == Err(Problem::Away) && self.folder_fault.is_none()) || is_doubtful {
            return false;
        }
        if let Err(Problem::Decoder(reason)) = &result {
            self.decoder_fault = Some(reason.clone());
        }
        let is_answer = result.is_ok();
        state.sharpness = Some(result);
        if is_answer {
            self.decoder_works();
        }
        true
    }
}
