//! How far the culling has come, and what is left.

use culler_core::{Photo, PhotoId, is_reviewed, next_unreviewed};

use super::{CullerApp, Said, Summary};
use crate::ui::status::count;

impl Summary {
    pub(super) fn count_reviewed(&mut self, photo: &Photo) {
        self.reviewed += usize::from(is_done(photo));
    }
}

fn is_done(photo: &Photo) -> bool {
    is_reviewed(photo.xmp.rating, photo.xmp.label.as_ref())
}

impl CullerApp {
    /// Moves the focus to `id` alone, as a key does.
    pub(super) fn go_to_photo(&mut self, id: PhotoId) {
        self.change_selection(|selection| selection.click(id));
        self.release();
        self.grid.reveal_focus();
    }

    /// Goes to the next photo shown that is not rated, labeled or rejected.
    pub(super) fn go_to_unreviewed(&mut self) {
        let shown = self.selection.visible();
        if shown.is_empty() {
            // The window says why.
            return;
        }
        let after = match self.focused_folder() {
            Some(_) => None,
            None => self.selection.cursor().map(|at| shown[at]),
        };
        // One that was deleted meanwhile is nothing to go to.
        let is_done = |id| self.photo(id).is_none_or(is_done);
        let Some(next) = next_unreviewed(shown, after, is_done) else {
            return self.say(Said::Text(self.nothing_left()));
        };
        let is_same = self.selection.focused() == Some(next.id);
        self.go_to_photo(next.id);
        if is_same {
            self.say(Said::Text("This is the only photo left to review.".into()));
        } else if next.wrapped {
            let text = "That was the last one. Went on from the start.";
            self.say(Said::Text(text.into()));
        }
    }

    fn nothing_left(&self) -> String {
        let left = self.library.photos().len() - self.summary.reviewed;
        let (verb, reason) = match (self.search.is_on(), self.filter.is_on()) {
            (true, true) => ("hide", "The search and the filter"),
            (true, false) => ("hides", "The search"),
            (false, true) => ("hides", "The filter"),
            (false, false) => return "All photos are reviewed.".into(),
        };
        match left {
            0 => "All photos are reviewed.".into(),
            1 => format!("All photos shown are reviewed. {reason} {verb} 1 other."),
            _ => {
                let left = count(left);
                format!("All photos shown are reviewed. {reason} {verb} {left} others.")
            }
        }
    }
}
