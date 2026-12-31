//! Undo and redo of ratings and labels.

use std::collections::{HashMap, HashSet};

use culler_xmp::{Label, Rating};

use crate::{ClockStep, PhotoId};

/// A photo's rating and label. `None` where that is not known yet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Values {
    pub rating: Option<Rating>,
    pub label: Option<Option<Label>>,
}

/// One property of a photo that an edit changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step<T> {
    /// `None` while the photo's own value is not known yet.
    pub before: Option<T>,
    pub after: T,
}

/// What an edit did to one photo. A property it did not touch is `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub photo: PhotoId,
    pub rating: Option<Step<Rating>>,
    pub label: Option<Step<Option<Label>>>,
}

/// One change made by the user, to one photo or many.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Edit {
    pub items: Vec<Item>,
    /// Corrections of camera clocks.
    pub clocks: Vec<ClockStep>,
}

impl Edit {
    fn is_empty(&self) -> bool {
        self.items.is_empty() && self.clocks.is_empty()
    }
}

/// The edits that can be undone and redone. It holds [`PhotoId`]s, so it lasts
/// only as long as the scan that gave them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UndoStack {
    done: Vec<Edit>,
    undone: Vec<Edit>,
}

impl UndoStack {
    /// Records an edit just made. What had been undone can no longer be redone.
    /// An edit of nothing is ignored.
    pub fn push(&mut self, edit: Edit) {
        if edit.is_empty() {
            return;
        }
        self.done.push(edit);
        self.undone.clear();
    }

    /// The edit to revert: give each property its value from before.
    pub fn undo(&mut self) -> Option<Edit> {
        let edit = self.done.pop()?;
        self.undone.push(edit.clone());
        Some(edit)
    }

    /// The edit to apply again: give each property its value from after.
    pub fn redo(&mut self) -> Option<Edit> {
        let edit = self.undone.pop()?;
        self.done.push(edit.clone());
        Some(edit)
    }

    /// Fills in what the photos' own ratings and labels are, wherever an edit
    /// changed them without knowing. An edit that turns out to have changed
    /// nothing is dropped. This walks the whole history, so tell it about many
    /// photos at once.
    pub fn learn(&mut self, known: &HashMap<PhotoId, Values>) {
        self.change_items(|item| {
            if let Some(own) = known.get(&item.photo) {
                fill(&mut item.rating, own.rating.as_ref());
                fill(&mut item.label, own.label.as_ref());
            }
            item.rating.is_some() || item.label.is_some()
        });
    }

    /// Removes photos from every edit, because their last change was not saved.
    pub fn forget(&mut self, photos: &HashSet<PhotoId>) {
        self.change_items(|item| !photos.contains(&item.photo));
    }

    /// Changes each item, or removes it if `keep` says no.
    fn change_items(&mut self, mut keep: impl FnMut(&mut Item) -> bool) {
        for edits in [&mut self.done, &mut self.undone] {
            edits.retain_mut(|edit| {
                edit.items.retain_mut(&mut keep);
                !edit.is_empty()
            });
        }
    }
}

fn fill<T: Clone + PartialEq>(step: &mut Option<Step<T>>, own: Option<&T>) {
    if let Some(unknown) = step.as_mut().filter(|step| step.before.is_none()) {
        unknown.before = own.cloned();
        if own == Some(&unknown.after) {
            *step = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(photo: u32, before: Option<u8>, after: u8) -> Item {
        Item {
            photo: PhotoId(photo),
            rating: Some(Step {
                before: before.map(Rating::Stars),
                after: Rating::Stars(after),
            }),
            label: None,
        }
    }

    fn edit(photos: &[u32], stars: u8) -> Edit {
        let items = photos.iter().map(|&photo| item(photo, Some(0), stars));
        Edit {
            items: items.collect(),
            ..Edit::default()
        }
    }

    fn known(
        photo: u32,
        rating: Option<Rating>,
        label: Option<Option<Label>>,
    ) -> HashMap<PhotoId, Values> {
        HashMap::from([(PhotoId(photo), Values { rating, label })])
    }

    #[test]
    fn one_undo_reverts_a_whole_multi_photo_rating() {
        let mut stack = UndoStack::default();
        stack.push(edit(&[1, 2, 3], 4));
        assert_eq!(stack.undo(), Some(edit(&[1, 2, 3], 4)));
        assert_eq!(stack.undo(), None);
    }

    #[test]
    fn undo_and_redo_walk_the_edits_in_order() {
        let mut stack = UndoStack::default();
        assert_eq!(stack.redo(), None);
        stack.push(edit(&[1], 1));
        stack.push(edit(&[2], 2));
        assert_eq!(stack.undo(), Some(edit(&[2], 2)));
        assert_eq!(stack.undo(), Some(edit(&[1], 1)));
        assert_eq!(stack.redo(), Some(edit(&[1], 1)));
        assert_eq!(stack.redo(), Some(edit(&[2], 2)));
        assert_eq!(stack.redo(), None);
        assert_eq!(stack.undo(), Some(edit(&[2], 2)));
    }

    #[test]
    fn pushing_after_an_undo_clears_redo() {
        let mut stack = UndoStack::default();
        stack.push(edit(&[1], 1));
        stack.undo();
        stack.push(edit(&[2], 2));
        assert_eq!(stack.redo(), None);
        assert_eq!(stack.undo(), Some(edit(&[2], 2)));
        assert_eq!(stack.undo(), None);
    }

    #[test]
    fn an_edit_of_nothing_is_ignored() {
        let mut stack = UndoStack::default();
        stack.push(edit(&[1], 1));
        stack.undo();
        stack.push(Edit::default());
        assert_eq!(stack.redo(), Some(edit(&[1], 1)));
    }

    #[test]
    fn a_corrected_clock_is_an_edit_that_no_photo_takes_away() {
        let clock = Edit {
            clocks: vec![ClockStep {
                folder: "/p".into(),
                camera: crate::CameraKey::new("X-T5", None),
                before: None,
                after: crate::Correction::from_seconds(80),
            }],
            ..Edit::default()
        };
        let mut stack = UndoStack::default();
        stack.push(edit(&[1], 1));
        stack.push(clock.clone());
        stack.push(edit(&[1], 2));
        stack.forget(&HashSet::from([PhotoId(1)]));
        assert_eq!(stack.undo(), Some(clock.clone()));
        assert_eq!(stack.undo(), None);
        assert_eq!(stack.redo(), Some(clock));
    }

    #[test]
    fn a_forgotten_photo_is_in_no_edit() {
        let mut stack = UndoStack::default();
        stack.push(edit(&[1, 2], 1));
        stack.push(edit(&[1], 2));
        stack.push(edit(&[2, 1], 3));
        stack.push(edit(&[1], 4));
        stack.undo();
        stack.undo();
        stack.forget(&HashSet::from([PhotoId(1)]));
        assert_eq!(stack.redo(), Some(edit(&[2], 3)));
        assert_eq!(stack.redo(), None);
        assert_eq!(stack.undo(), Some(edit(&[2], 3)));
        assert_eq!(stack.undo(), Some(edit(&[2], 1)));
        assert_eq!(stack.undo(), None);
    }

    #[test]
    fn a_rating_learned_later_is_filled_in_on_both_sides() {
        let mut stack = UndoStack::default();
        stack.push(Edit {
            items: vec![item(1, None, 5), item(2, None, 5)],
            ..Edit::default()
        });
        stack.push(Edit {
            items: vec![item(1, Some(5), 4)],
            ..Edit::default()
        });
        stack.learn(&known(1, None, Some(None)));
        stack.undo();
        stack.undo();
        stack.learn(&known(1, Some(Rating::Stars(3)), None));
        let expected = vec![item(1, Some(3), 5), item(2, None, 5)];
        assert_eq!(stack.redo().unwrap().items, expected);
        stack.learn(&known(2, Some(Rating::Stars(2)), None));
        assert_eq!(stack.redo().unwrap().items, [item(1, Some(5), 4)]);
        stack.undo();
        let expected = [item(1, Some(3), 5), item(2, Some(2), 5)];
        assert_eq!(stack.undo().unwrap().items, expected);
    }

    #[test]
    fn a_change_to_the_value_it_had_is_dropped_once_that_is_known() {
        let mut stack = UndoStack::default();
        let label = |before| Step {
            before,
            after: Some(Label::Red),
        };
        let both = Item {
            label: Some(label(None)),
            ..item(1, None, 3)
        };
        stack.push(edit(&[2], 1));
        stack.push(Edit {
            items: vec![both.clone()],
            ..Edit::default()
        });
        stack.push(Edit {
            items: vec![item(1, Some(3), 4)],
            ..Edit::default()
        });
        stack.learn(&known(1, Some(Rating::Stars(3)), None));
        stack.undo();
        let left = Item {
            rating: None,
            ..both
        };
        assert_eq!(stack.undo().unwrap().items, [left]);
        stack.learn(&known(1, None, Some(Some(Label::Red))));
        assert_eq!(stack.redo().unwrap().items, [item(1, Some(3), 4)]);
        assert_eq!(stack.undo().unwrap().items, [item(1, Some(3), 4)]);
        assert_eq!(stack.undo(), Some(edit(&[2], 1)));
    }
}
