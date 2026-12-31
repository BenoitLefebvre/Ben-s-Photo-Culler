//! How far the culling has come, and what is left.

use culler_core::{Photo, PhotoId, is_reviewed, next_unreviewed};

use super::{CullerApp, Mode, Said, Summary};
use crate::ui::status::{count, plural};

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

    /// Goes to the next photo that is not rated, labeled or rejected, among those
    /// that pass the filter and the search. If a closed stack hides it, opens that.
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
        let photos: Vec<_> = self.stacks.photos().collect();
        // One that was deleted meanwhile is nothing to go to.
        let is_done = |id| self.photo(id).is_none_or(is_done);
        let Some(next) = next_unreviewed(&photos, after, is_done) else {
            return self.say(Said::Text(self.nothing_left()));
        };
        let is_same = self.selection.focused() == Some(next.id);
        let opened = self.uncover(next.id);
        self.go_to_photo(next.id);
        let mut said = Vec::new();
        if is_same {
            said.push("This is the only photo left to review.".to_owned());
        } else if next.wrapped {
            said.push("That was the last one. Went on from the start.".to_owned());
        }
        // In the grid, that can be seen.
        if let Some(count) = opened.filter(|_| self.mode == Mode::Loupe) {
            said.push(format!("Opened a stack of {}.", plural(count, "photo")));
        }
        if !said.is_empty() {
            self.say(Said::Text(said.join(" ")));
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
