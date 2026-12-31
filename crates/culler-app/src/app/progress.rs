//! How far the culling has come, and what is left.

use culler_core::{Photo, PhotoId, is_reviewed, next_unreviewed};

use super::{CullerApp, Said, Summary};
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
        // One that was deleted meanwhile is nothing to go to, and one that is still
        // read may have a rating, which a key would replace.
        let is_open = |id| self.photo(id).is_some_and(|photo| !is_done(photo));
        let is_known = |id| self.library.has_marks_answer(id);
        let unread = shown.iter().filter(|&&id| is_open(id) && !is_known(id));
        let unread = match unread.count() {
            0 => None,
            count => Some(format!("Still reading {}.", plural(count, "photo"))),
        };
        let is_passed = |id| !is_open(id) || !is_known(id);
        let Some(next) = next_unreviewed(shown, after, is_passed) else {
            let text = unread.unwrap_or_else(|| self.nothing_left());
            return self.say(Said::Text(text));
        };
        let is_same = self.selection.focused() == Some(next.id);
        self.go_to_photo(next.id);
        let text = if is_same {
            unread.unwrap_or_else(|| self.only_this_left())
        } else if next.wrapped {
            let text = "That was the last one. Went on from the start.";
            [Some(text.to_owned()), unread]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            return;
        };
        self.say(Said::Text(text));
    }

    fn nothing_left(&self) -> String {
        match self.others_hidden(0) {
            Some(others) => format!("All photos shown are reviewed. {others}"),
            None => "All photos are reviewed.".into(),
        }
    }

    fn only_this_left(&self) -> String {
        match self.others_hidden(1) {
            Some(others) => format!("This is the only photo shown left to review. {others}"),
            None => "This is the only photo left to review.".into(),
        }
    }

    /// What hides photos that are not reviewed, if that are more than the `shown`
    /// ones.
    fn others_hidden(&self, shown: usize) -> Option<String> {
        let left = self.library.photos().len() - self.summary.reviewed;
        let hidden = left.checked_sub(shown).filter(|&hidden| hidden > 0)?;
        let (reason, verb) = match (self.search.is_on(), self.filter.is_on()) {
            (true, true) => ("The search and the filter", "hide"),
            (true, false) => ("The search", "hides"),
            (false, true) => ("The filter", "hides"),
            (false, false) => return None,
        };
        let ending = if hidden == 1 { "" } else { "s" };
        Some(format!("{reason} {verb} {} other{ending}.", count(hidden)))
    }
}
