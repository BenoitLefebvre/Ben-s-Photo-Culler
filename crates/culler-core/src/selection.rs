//! What is selected in the grid.

use std::collections::HashSet;

use crate::PhotoId;

/// The selected photos of the list the grid shows, and the focused one.
///
/// Give it the list with [`Selection::set_visible`] after every change to it.
/// Photos not in that list cannot be selected.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Selection {
    visible: Vec<PhotoId>,
    selected: HashSet<PhotoId>,
    /// Where a range extension starts.
    anchor: Option<PhotoId>,
    focus: Option<PhotoId>,
}

impl Selection {
    /// Takes the new visible list. Hidden photos are deselected. A hidden
    /// focus moves to the nearest selected photo that remains, or if there is
    /// none, to the nearest photo that remains, which becomes selected.
    pub fn set_visible(&mut self, visible: Vec<PhotoId>) {
        let shown: HashSet<PhotoId> = visible.iter().copied().collect();
        self.selected.retain(|id| shown.contains(id));
        if let Some(focus) = self.focus.filter(|id| !shown.contains(id)) {
            // A focus outside the selection would be rated by no key press.
            let selected = &self.selected;
            let kept = self.nearest(focus, |id| selected.contains(&id));
            self.focus = kept.or_else(|| self.nearest(focus, |id| shown.contains(&id)));
            self.selected.extend(self.focus);
        }
        if self.anchor.is_none_or(|id| !shown.contains(&id)) {
            self.anchor = self.focus;
        }
        self.visible = visible;
    }

    /// Selects `id` alone.
    pub fn click(&mut self, id: PhotoId) {
        if self.position(id).is_none() {
            return;
        }
        self.selected = HashSet::from([id]);
        self.anchor = Some(id);
        self.focus = Some(id);
    }

    /// Adds `id` to the selection, or takes it out.
    pub fn toggle(&mut self, id: PhotoId) {
        if self.position(id).is_none() {
            return;
        }
        if !self.selected.remove(&id) {
            self.selected.insert(id);
            self.focus = Some(id);
        } else if self.focus == Some(id) {
            self.focus = self.nearest(id, |other| self.selected.contains(&other));
        }
        self.anchor = self.focus;
    }

    /// Selects the range from where the last click or toggle was to `id`, and
    /// focuses `id`.
    pub fn extend_to(&mut self, id: PhotoId) {
        let Some(end) = self.position(id) else {
            return;
        };
        let Some(start) = self.anchor.and_then(|anchor| self.position(anchor)) else {
            return self.click(id);
        };
        let range = &self.visible[start.min(end)..=start.max(end)];
        self.selected = range.iter().copied().collect();
        self.focus = Some(id);
    }

    /// Moves the focus `dx` photos along the list and `dy` rows of a grid
    /// `columns` wide, stopping at the ends, and selects it alone or with
    /// `extend` the range to it. With nothing focused, focuses the first photo.
    pub fn move_by(&mut self, dx: isize, dy: isize, columns: usize, extend: bool) {
        let Some(last) = self.visible.len().checked_sub(1) else {
            return;
        };
        let Some(from) = self.focus.and_then(|focus| self.position(focus)) else {
            return self.click(self.visible[0]);
        };
        let columns = columns.max(1);
        // Rows first, keeping the column; a short last row ends at `last`.
        let row = (from / columns)
            .saturating_add_signed(dy)
            .min(last / columns);
        let below = (row * columns + from % columns).min(last);
        let to = self.visible[below.saturating_add_signed(dx).min(last)];
        if extend {
            self.extend_to(to);
        } else {
            self.click(to);
        }
    }

    pub fn focused(&self) -> Option<PhotoId> {
        self.focus
    }

    pub fn contains(&self, id: PhotoId) -> bool {
        self.selected.contains(&id)
    }

    /// The selected photos, in visible order.
    pub fn ids(&self) -> Vec<PhotoId> {
        let mut ids = self.visible.clone();
        ids.retain(|&id| self.contains(id));
        ids
    }

    fn position(&self, id: PhotoId) -> Option<usize> {
        self.visible.iter().position(|&other| other == id)
    }

    /// The closest photo to `from` in the visible list for which `wanted`
    /// holds, looking after it before looking before it.
    fn nearest(&self, from: PhotoId, wanted: impl Fn(PhotoId) -> bool) -> Option<PhotoId> {
        let at = self.position(from)?;
        (1..self.visible.len()).find_map(|step| {
            let after = self.visible.get(at + step);
            let before = at.checked_sub(step).and_then(|i| self.visible.get(i));
            after
                .into_iter()
                .chain(before)
                .copied()
                .find(|&id| wanted(id))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(numbers: &[u32]) -> Vec<PhotoId> {
        numbers.iter().copied().map(PhotoId).collect()
    }

    /// Ten photos; in a grid four wide the last row holds 8 and 9.
    fn ten() -> Selection {
        let mut selection = Selection::default();
        selection.set_visible(list(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]));
        selection
    }

    fn assert_is(selection: &Selection, focused: u32, selected: &[u32]) {
        assert_eq!(selection.focused(), Some(PhotoId(focused)));
        assert_eq!(selection.ids(), list(selected));
    }

    #[test]
    fn click_selects_one_and_toggle_adds_and_removes() {
        let mut s = ten();
        s.click(PhotoId(2));
        assert_is(&s, 2, &[2]);
        s.toggle(PhotoId(7));
        s.toggle(PhotoId(5));
        assert_is(&s, 5, &[2, 5, 7]);
        assert!(s.contains(PhotoId(7)) && !s.contains(PhotoId(6)));
        // Removing another photo leaves the focus; removing the focused one
        // moves it to the nearest still selected.
        s.toggle(PhotoId(2));
        assert_is(&s, 5, &[5, 7]);
        s.toggle(PhotoId(5));
        assert_is(&s, 7, &[7]);
        s.toggle(PhotoId(7));
        assert_eq!(s.focused(), None);
        assert_eq!(s.ids(), list(&[]));
        s.click(PhotoId(99));
        s.toggle(PhotoId(99));
        s.extend_to(PhotoId(99));
        assert_eq!(s, ten());
    }

    #[test]
    fn extending_then_shrinking_keeps_the_anchor() {
        let mut s = ten();
        s.click(PhotoId(4));
        s.extend_to(PhotoId(7));
        assert_is(&s, 7, &[4, 5, 6, 7]);
        s.extend_to(PhotoId(5));
        assert_is(&s, 5, &[4, 5]);
        s.extend_to(PhotoId(2));
        assert_is(&s, 2, &[2, 3, 4]);
    }

    #[test]
    fn shift_arrows_extend_and_shrink() {
        let mut s = ten();
        s.click(PhotoId(1));
        s.move_by(0, 1, 4, true);
        assert_is(&s, 5, &[1, 2, 3, 4, 5]);
        s.move_by(-1, 0, 4, true);
        assert_is(&s, 4, &[1, 2, 3, 4]);
        s.move_by(0, -1, 4, true);
        assert_is(&s, 0, &[0, 1]);
        s.move_by(1, 0, 4, false);
        assert_is(&s, 1, &[1]);
    }

    #[test]
    fn first_arrow_press_focuses_the_first_photo() {
        for (dx, dy, extend) in [(1, 0, false), (0, 1, false), (-1, 0, true)] {
            let mut s = ten();
            s.move_by(dx, dy, 4, extend);
            assert_is(&s, 0, &[0]);
        }
        let mut empty = Selection::default();
        empty.move_by(1, 0, 4, false);
        assert_eq!(empty.focused(), None);
    }

    #[test]
    fn arrows_wrap_across_rows_and_clamp_at_both_ends() {
        let mut s = ten();
        s.click(PhotoId(3));
        s.move_by(1, 0, 4, false);
        assert_is(&s, 4, &[4]);
        s.click(PhotoId(0));
        s.move_by(-1, 0, 4, false);
        assert_is(&s, 0, &[0]);
        s.click(PhotoId(9));
        s.move_by(1, 0, 4, false);
        assert_is(&s, 9, &[9]);
        // No row above or below: stay.
        s.click(PhotoId(2));
        s.move_by(0, -1, 4, false);
        assert_is(&s, 2, &[2]);
        s.click(PhotoId(8));
        s.move_by(0, 1, 4, false);
        assert_is(&s, 8, &[8]);
        s.move_by(0, -100, 4, false);
        assert_is(&s, 0, &[0]);
        s.move_by(100, 0, 0, false);
        assert_is(&s, 9, &[9]);
    }

    #[test]
    fn moving_down_from_the_second_last_row_lands_on_the_last_photo() {
        let mut s = ten();
        s.click(PhotoId(7));
        s.move_by(0, 1, 4, false);
        assert_is(&s, 9, &[9]);
    }

    #[test]
    fn hidden_selection_is_dropped_and_focus_takes_the_next_neighbour() {
        let mut s = ten();
        s.click(PhotoId(4));
        // 2 and 6 are equally near: the one after wins.
        s.set_visible(list(&[0, 2, 3, 6, 9]));
        assert_is(&s, 3, &[3]);
        s.click(PhotoId(4));
        assert_is(&s, 3, &[3]);
        s = ten();
        s.click(PhotoId(4));
        s.set_visible(list(&[0, 2, 6, 9]));
        assert_is(&s, 6, &[6]);
        // The neighbour is also where the next range starts.
        s.extend_to(PhotoId(9));
        assert_is(&s, 9, &[6, 9]);
        s.set_visible(list(&[0, 2]));
        assert_is(&s, 2, &[2]);
        s.set_visible(list(&[]));
        assert_eq!(s.focused(), None);
        assert_eq!(s.ids(), list(&[]));
    }

    #[test]
    fn hidden_focus_prefers_a_photo_that_is_still_selected() {
        let mut s = ten();
        s.click(PhotoId(1));
        s.toggle(PhotoId(5));
        s.set_visible(list(&[0, 1, 2, 3, 4, 6]));
        assert_is(&s, 1, &[1]);
    }

    #[test]
    fn a_hidden_anchor_moves_to_the_focus() {
        let mut s = ten();
        s.click(PhotoId(2));
        s.extend_to(PhotoId(6));
        s.set_visible(list(&[3, 4, 5, 6, 7]));
        assert_is(&s, 6, &[3, 4, 5, 6]);
        s.extend_to(PhotoId(7));
        assert_is(&s, 7, &[6, 7]);
    }

    #[test]
    fn reordering_keeps_the_selection() {
        let mut s = ten();
        s.click(PhotoId(2));
        s.extend_to(PhotoId(3));
        s.set_visible(list(&[9, 8, 7, 6, 5, 4, 3, 2, 1, 0]));
        assert_is(&s, 3, &[3, 2]);
    }
}
