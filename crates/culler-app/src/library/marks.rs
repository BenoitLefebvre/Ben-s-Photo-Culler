//! Ratings and labels given by the user, and taking them back.

use std::path::Path;

use culler_core::{Edit, Entry, Item, PhotoId, Step};
use culler_xmp::{Change, Label, Rating};

use super::Library;
use super::track::Track;
use crate::jobs::Task;

impl Library {
    /// Rates or labels photos. This shows at once and is saved in the
    /// background.
    pub fn mark(&mut self, ids: &[PhotoId], change: Change) {
        self.notice = None;
        let mut edit = Edit::default();
        for &id in ids {
            let Some(&index) = self.index.get(&id) else {
                continue;
            };
            let Some(track) = self.ratings.get(&self.photos[index].primary) else {
                continue;
            };
            let before = track.current();
            let photo = self.photos[index].clone();
            self.note_given(&photo, &change);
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

    /// Takes back what the user did last: a `mark`, on every photo it changed, or
    /// work on files, which only begins here; see `file_progress`. If that is not
    /// possible, or not for some, `notice` says so. Returns the photos that have
    /// another rating or label now.
    pub fn undo(&mut self) -> Vec<PhotoId> {
        let is_files = matches!(self.undo.next_undo(), Some(Entry::Files(_)));
        if self.is_history_busy() || is_files && self.is_file_undo_refused() {
            return Vec::new();
        }
        self.notice = None;
        let edit = match self.undo.undo() {
            Some(Entry::Marks(edit)) => edit,
            Some(Entry::Files(number)) => {
                self.undo_files(number);
                return Vec::new();
            }
            None => return Vec::new(),
        };
        let mut kept = Kept::default();
        let mut gone = Kept::default();
        let mut changed = Vec::new();
        self.step_clocks(&edit.clocks, true);
        for Item {
            photo,
            rating,
            label,
        } in edit.items
        {
            let Some(&index) = self.index.get(&photo) else {
                self.note_gone(&mut gone, photo, (rating.is_some(), label.is_some()));
                continue;
            };
            let shown = self.marks_of(index);
            // Where it is not known what was there before, the change can only
            // be taken back if it has not been saved yet.
            let unknown_rating = rating.as_ref().is_some_and(|s| s.before.is_none());
            let unknown_label = label.as_ref().is_some_and(|s| s.before.is_none());
            if unknown_rating || unknown_label {
                let primary = &self.photos[index].primary;
                let keeps = self.ratings.cancel(primary, unknown_rating, unknown_label);
                kept.add(primary, keeps);
            }
            let before = Change {
                rating: rating.and_then(|step| step.before),
                label: label.and_then(|step| step.before),
            };
            self.write(photo, index, &before);
            if self.marks_of(index) != shown {
                changed.push(photo);
            }
        }
        self.notice = joined(kept.notice(), gone.gone_notice());
        self.finish_marks();
        changed
    }

    /// Does again what was undone last. Returns the photos that have another
    /// rating or label now.
    pub fn redo(&mut self) -> Vec<PhotoId> {
        let is_files = matches!(self.undo.next_redo(), Some(Entry::Files(_)));
        if self.is_history_busy() || is_files && self.is_file_undo_refused() {
            return Vec::new();
        }
        self.notice = None;
        let edit = match self.undo.redo() {
            Some(Entry::Marks(edit)) => edit,
            Some(Entry::Files(number)) => {
                self.redo_files(number);
                return Vec::new();
            }
            None => return Vec::new(),
        };
        let mut gone = Kept::default();
        let mut changed = Vec::new();
        self.step_clocks(&edit.clocks, false);
        for item in edit.items {
            if !self.index.contains_key(&item.photo) {
                let what = (item.rating.is_some(), item.label.is_some());
                self.note_gone(&mut gone, item.photo, what);
            }
            if let Some(&index) = self.index.get(&item.photo) {
                let after = Change {
                    rating: item.rating.map(|step| step.after),
                    label: item.label.map(|step| step.after),
                };
                let shown = self.marks_of(index);
                self.write(item.photo, index, &after);
                if self.marks_of(index) != shown {
                    changed.push(item.photo);
                }
            }
        }
        self.notice = gone.gone_notice();
        self.finish_marks();
        changed
    }

    /// Notes a photo that undo or redo cannot reach, because it is not in the
    /// list: it is gone from the folder, or was when that was last looked at.
    fn note_gone(&self, gone: &mut Kept, photo: PhotoId, what: (bool, bool)) {
        let primary = self.ids.iter().find(|(_, id)| **id == photo);
        let primary = primary.map_or(Path::new(""), |(primary, _)| primary);
        gone.add(primary, what);
    }

    fn marks_of(&self, index: usize) -> (Option<Rating>, Option<Label>) {
        let xmp = &self.photos[index].xmp;
        (xmp.rating, xmp.label.clone())
    }

    fn write(&mut self, id: PhotoId, index: usize, change: &Change) {
        if *change != Change::default() {
            let photo = self.photos[index].clone();
            self.note_given(&photo, change);
            let file = (photo.size, photo.modified);
            self.ratings.change(&photo.primary, change, file);
            self.ratings.note_waiting(&photo.primary, file);
        }
        let primary = &self.photos[index].primary;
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
        self.note_held();
    }
}

fn joined(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("{first} {second}")),
        (first, second) => first.or(second),
    }
}

/// The photos of which undo had to leave the rating or label.
#[derive(Default)]
struct Kept {
    count: usize,
    /// The name of one of them.
    name: String,
    has_rating: bool,
    has_label: bool,
}

impl Kept {
    fn add(&mut self, primary: &Path, (rating, label): (bool, bool)) {
        if rating || label {
            self.count += 1;
            self.has_rating |= rating;
            self.has_label |= label;
            let name = primary.file_name().unwrap_or_default();
            self.name = name.to_string_lossy().into_owned();
        }
    }

    fn what(&self) -> String {
        let s = if self.count == 1 { "" } else { "s" };
        match (self.has_rating, self.has_label) {
            (true, true) => format!("rating{s} or label{s}"),
            (_, true) => format!("label{s}"),
            _ => format!("rating{s}"),
        }
    }

    /// If these are photos that are not in the list.
    fn gone_notice(&self) -> Option<String> {
        let what = self.what();
        match self.count {
            0 => None,
            1 if self.name.is_empty() => Some(format!(
                "A photo is not in the list any more, so its {what} was not changed."
            )),
            1 => Some(format!(
                "“{}” is not in the list any more, so its {what} was not changed.",
                self.name
            )),
            count => Some(format!(
                "{count} photos are not in the list any more, so their {what} were not changed."
            )),
        }
    }

    fn notice(&self) -> Option<String> {
        let what = self.what();
        match self.count {
            0 => None,
            1 => Some(format!(
                "The earlier {what} of “{}” is not known, so the new one was kept.",
                self.name
            )),
            count => Some(format!(
                "The earlier {what} of {count} photos are not known, so the new ones were kept."
            )),
        }
    }
}

/// The step to `after`, unless that is known to change nothing.
fn step<T: PartialEq>(before: Option<T>, after: Option<T>) -> Option<Step<T>> {
    let after = after.filter(|after| before.as_ref() != Some(after))?;
    Some(Step { before, after })
}
