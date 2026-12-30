//! Ratings and labels given by the user, and taking them back.

use culler_core::{Edit, Item, PhotoId, Step};
use culler_xmp::Change;

use super::Library;
use super::track::Track;
use crate::jobs::Task;

impl Library {
    /// Rates or labels photos. This shows at once and is saved in the
    /// background.
    pub fn mark(&mut self, ids: &[PhotoId], change: Change) {
        let mut edit = Edit::default();
        for &id in ids {
            let Some(&index) = self.index.get(&id) else {
                continue;
            };
            let Some(track) = self.ratings.get(&self.photos[index].primary) else {
                continue;
            };
            let before = track.current();
            let item = Item {
                photo: id,
                rating: step(before.rating, change.rating),
                label: step(before.label, change.label.clone()),
            };
            if item.rating.is_some() || item.label.is_some() {
                let after = Change {
                    rating: item.rating.as_ref().map(|step| step.after),
                    label: item.label.as_ref().map(|step| step.after.clone()),
                };
                self.write(id, index, &after);
                edit.items.push(item);
            }
        }
        self.undo.push(edit);
        self.finish_marks();
    }

    /// Takes back the last `mark`, on every photo it changed.
    pub fn undo(&mut self) {
        for Item {
            photo,
            rating,
            label,
        } in self.undo.undo().unwrap_or_default().items
        {
            let Some(&index) = self.index.get(&photo) else {
                continue;
            };
            // Where it is not known what was there before, the change can only
            // be taken back if it has not been saved yet.
            let unknown_rating = rating.as_ref().is_some_and(|s| s.before.is_none());
            let unknown_label = label.as_ref().is_some_and(|s| s.before.is_none());
            if unknown_rating || unknown_label {
                let primary = &self.photos[index].primary;
                self.ratings.cancel(primary, unknown_rating, unknown_label);
            }
            let before = Change {
                rating: rating.and_then(|step| step.before),
                label: label.and_then(|step| step.before),
            };
            self.write(photo, index, &before);
        }
        self.finish_marks();
    }

    pub fn redo(&mut self) {
        for item in self.undo.redo().unwrap_or_default().items {
            if let Some(&index) = self.index.get(&item.photo) {
                let after = Change {
                    rating: item.rating.map(|step| step.after),
                    label: item.label.map(|step| step.after),
                };
                self.write(item.photo, index, &after);
            }
        }
        self.finish_marks();
    }

    fn write(&mut self, id: PhotoId, index: usize, change: &Change) {
        let primary = &self.photos[index].primary;
        if *change != Change::default() {
            self.ratings.change(primary, change);
        }
        // It may be waiting for the XMP in the photo.
        let is_held = self.ratings.get(primary).is_some_and(Track::is_held);
        if is_held && self.states[&id].read.is_none() {
            self.request(id, index, Task::Metadata, true);
        }
        self.refresh(id);
    }

    /// To be called once after any number of `write`.
    fn finish_marks(&mut self) {
        self.apply_sidecar_news();
        self.update_history();
        self.ratings.load_more();
    }
}

/// The step to `after`, unless that is known to change nothing.
fn step<T: PartialEq>(before: Option<T>, after: Option<T>) -> Option<Step<T>> {
    let after = after.filter(|after| before.as_ref() != Some(after))?;
    Some(Step { before, after })
}
