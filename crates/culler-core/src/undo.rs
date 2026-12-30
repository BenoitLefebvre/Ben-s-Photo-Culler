//! Undo and redo of ratings and labels.

use culler_xmp::{Label, Rating};

use crate::PhotoId;

/// The part of a photo's metadata that the app changes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Marks {
    pub rating: Rating,
    pub label: Option<Label>,
}

/// One change made by the user, to one photo or many.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Edit {
    /// Each photo with its marks before and after.
    pub items: Vec<(PhotoId, Marks, Marks)>,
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
    /// An edit of no photos is ignored.
    pub fn push(&mut self, edit: Edit) {
        if edit.items.is_empty() {
            return;
        }
        self.done.push(edit);
        self.undone.clear();
    }

    /// The edit to revert: give each photo its first marks.
    pub fn undo(&mut self) -> Option<Edit> {
        let edit = self.done.pop()?;
        self.undone.push(edit.clone());
        Some(edit)
    }

    /// The edit to apply again: give each photo its second marks.
    pub fn redo(&mut self) -> Option<Edit> {
        let edit = self.undone.pop()?;
        self.done.push(edit.clone());
        Some(edit)
    }

    /// Removes a photo from every edit, because its last change was not saved.
    pub fn forget(&mut self, photo: PhotoId) {
        for edits in [&mut self.done, &mut self.undone] {
            for edit in &mut *edits {
                edit.items.retain(|(id, ..)| *id != photo);
            }
            edits.retain(|edit| !edit.items.is_empty());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(photos: &[u32], stars: u8) -> Edit {
        let marks = |stars| Marks {
            rating: Rating::Stars(stars),
            label: None,
        };
        Edit {
            items: photos
                .iter()
                .map(|&id| (PhotoId(id), marks(0), marks(stars)))
                .collect(),
        }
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
    fn a_forgotten_photo_is_in_no_edit() {
        let mut stack = UndoStack::default();
        stack.push(edit(&[1, 2], 1));
        stack.push(edit(&[1], 2));
        stack.push(edit(&[2, 1], 3));
        stack.push(edit(&[1], 4));
        stack.undo();
        stack.undo();
        stack.forget(PhotoId(1));
        assert_eq!(stack.redo(), Some(edit(&[2], 3)));
        assert_eq!(stack.redo(), None);
        assert_eq!(stack.undo(), Some(edit(&[2], 3)));
        assert_eq!(stack.undo(), Some(edit(&[2], 1)));
        assert_eq!(stack.undo(), None);
    }
}
