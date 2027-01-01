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
    /// Where the arrow keys go on from while nothing is focused.
    last_focus: Option<PhotoId>,
}

impl Selection {
    /// Takes the new visible list. Hidden photos are deselected. A hidden
    /// focus moves to the nearest selected photo that remains, or if there is
    /// none, to the nearest photo that remains, which becomes selected. A hidden
    /// start of a range moves in the same way.
    pub fn set_visible(&mut self, visible: Vec<PhotoId>) {
        let shown: HashSet<PhotoId> = visible.iter().copied().collect();
        self.selected.retain(|id| shown.contains(id));
        let still_selected = |id: PhotoId| match shown.contains(&id) {
            true => Some(id),
            false => self.nearest(id, |id| self.selected.contains(&id)),
        };
        let nearest =
            |id: PhotoId| still_selected(id).or_else(|| self.nearest(id, |id| shown.contains(&id)));
        let focus = self.focus.and_then(nearest);
        let anchor = self.anchor.and_then(still_selected).or(focus);
        // With nothing selected, a range can still start where the focus was.
        let anchor = anchor.or_else(|| self.anchor.and_then(nearest));
        self.last_focus = self.last_focus.and_then(nearest);
        self.focus = focus;
        self.anchor = anchor;
        // A focus outside the selection would be rated by no key press.
        self.selected.extend(focus);
        self.visible = visible;
    }

    /// `other` takes the place of `id`, which is part of it now, if that is the only
    /// photo selected, or the last focused one while none is. To be called right
    /// before `set_visible` with a list that has only `other`.
    ///
    /// With more photos selected, `id` just goes: what is done to all of them would
    /// be done to `other` too, which nobody has chosen.
    pub fn replace(&mut self, id: PhotoId, other: PhotoId) {
        if self.selected.iter().any(|&selected| selected != id) {
            return;
        }
        if self.selected.remove(&id) {
            self.selected.insert(other);
        }
        for at in [&mut self.focus, &mut self.anchor, &mut self.last_focus] {
            if *at == Some(id) {
                *at = Some(other);
            }
        }
    }

    /// The list the grid shows.
    pub fn visible(&self) -> &[PhotoId] {
        &self.visible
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

    /// Focuses `id`, one of the selected photos. All of them stay selected.
    pub fn focus_on(&mut self, id: PhotoId) {
        if self.contains(id) {
            self.focus = Some(id);
        }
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
            self.last_focus = Some(id);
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
    /// `extend` the range to it. With nothing focused, it goes on from the last
    /// focused photo, or if there was none, focuses the first one.
    pub fn move_by(&mut self, dx: isize, dy: isize, columns: usize, extend: bool) {
        let Some(&first) = self.visible.first() else {
            return;
        };
        let Some(from) = self.cursor() else {
            return self.click(first);
        };
        let to = self.visible[step(from, self.visible.len(), dx, dy, columns)];
        if extend {
            self.extend_to(to);
        } else {
            self.click(to);
        }
    }

    /// Selects every photo in the list. The focus stays. If there is none, it
    /// goes back to where it was last, or else to the first one.
    pub fn select_all(&mut self) {
        self.selected = self.visible.iter().copied().collect();
        let first = self.visible.first().copied();
        self.focus = self.focus.or(self.last_focus).or(first);
        self.anchor = self.anchor.or(self.focus);
    }

    /// Selects nothing. The arrow keys, and a range, go on from where the focus was.
    pub fn unselect_all(&mut self) {
        self.selected.clear();
        self.last_focus = self.focus.take().or(self.last_focus);
        self.anchor = self.last_focus;
    }

    /// Selects nothing, as at the start.
    pub fn clear(&mut self) {
        let visible = std::mem::take(&mut self.visible);
        *self = Self {
            visible,
            ..Self::default()
        };
    }

    /// Where in the list the arrow keys go on from.
    pub fn cursor(&self) -> Option<usize> {
        let from = self.focus.or(self.last_focus)?;
        self.position(from)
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

/// Where an arrow key goes in a grid of `count` cells, `columns` wide, from the
/// cell `from`: `dy` rows, keeping the column, and `dx` cells along the list. It
/// stops at the ends. `count` must not be 0.
pub fn step(from: usize, count: usize, dx: isize, dy: isize, columns: usize) -> usize {
    let (last, columns) = (count - 1, columns.max(1));
    let row = (from / columns)
        .saturating_add_signed(dy)
        .min(last / columns);
    // A short last row ends at `last`.
    let below = (row * columns + from % columns).min(last);
    below.saturating_add_signed(dx).min(last)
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
    fn a_photo_that_is_part_of_another_leaves_its_place_to_that() {
        let mut s = ten();
        s.click(PhotoId(4));
        s.replace(PhotoId(4), PhotoId(12));
        s.set_visible(list(&[0, 1, 2, 3, 5, 6, 12]));
        assert_is(&s, 12, &[12]);
        s.move_by(-1, 0, 1, true);
        assert_is(&s, 6, &[6, 12]);
        // One that is not selected gives nothing.
        s.replace(PhotoId(2), PhotoId(3));
        s.set_visible(list(&[0, 1, 3, 5, 6, 12]));
        assert_is(&s, 6, &[6, 12]);
    }

    /// `other` was not chosen, and the rest of the selection goes on being.
    #[test]
    fn a_photo_that_is_part_of_another_is_dropped_from_a_selection_of_several() {
        for (last, focused) in [(4, 7), (7, 7)] {
            let mut s = ten();
            s.click(PhotoId(if last == 4 { 7 } else { 4 }));
            s.toggle(PhotoId(last));
            s.replace(PhotoId(4), PhotoId(2));
            s.set_visible(list(&[0, 1, 2, 3, 5, 6, 7, 8, 9]));
            assert_is(&s, focused, &[7]);
        }
    }

    #[test]
    fn with_nothing_selected_the_arrows_go_on_from_what_a_photo_is_part_of() {
        let mut s = ten();
        s.click(PhotoId(4));
        s.unselect_all();
        s.replace(PhotoId(4), PhotoId(8));
        s.set_visible(list(&[0, 1, 2, 3, 5, 6, 7, 8, 9]));
        assert_eq!((s.focused(), s.ids()), (None, vec![]));
        s.move_by(1, 0, 1, false);
        assert_is(&s, 9, &[9]);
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
        let before = s.clone();
        s.click(PhotoId(99));
        s.toggle(PhotoId(99));
        s.extend_to(PhotoId(99));
        assert_eq!(s, before);
    }

    #[test]
    fn the_focus_moves_among_the_selected_photos_and_leaves_them_selected() {
        let mut s = ten();
        s.click(PhotoId(4));
        s.extend_to(PhotoId(7));
        s.focus_on(PhotoId(5));
        assert_is(&s, 5, &[4, 5, 6, 7]);
        for other in [2, 99] {
            s.focus_on(PhotoId(other));
            assert_is(&s, 5, &[4, 5, 6, 7]);
        }
        s.extend_to(PhotoId(2));
        assert_is(&s, 2, &[2, 3, 4]);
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
    fn a_hidden_anchor_moves_to_the_nearest_selected_photo() {
        let mut s = ten();
        s.click(PhotoId(2));
        s.extend_to(PhotoId(6));
        s.set_visible(list(&[0, 1, 3, 4, 5, 6, 7]));
        assert_is(&s, 6, &[3, 4, 5, 6]);
        s.move_by(1, 0, 4, true);
        assert_is(&s, 7, &[3, 4, 5, 6, 7]);
        // The same from the other end.
        s = ten();
        s.click(PhotoId(6));
        s.extend_to(PhotoId(2));
        s.set_visible(list(&[1, 2, 3, 4, 7]));
        s.move_by(-1, 0, 4, true);
        assert_is(&s, 1, &[1, 2, 3, 4]);
    }

    #[test]
    fn arrows_continue_from_where_the_last_selected_photo_was() {
        let deselected = || {
            let mut s = ten();
            s.click(PhotoId(5));
            s.toggle(PhotoId(5));
            assert_eq!(s.focused(), None);
            s
        };
        let mut s = deselected();
        s.move_by(1, 0, 4, false);
        assert_is(&s, 6, &[6]);
        s = deselected();
        s.move_by(0, -1, 4, false);
        assert_is(&s, 1, &[1]);
        s = deselected();
        s.move_by(1, 0, 4, true);
        assert_is(&s, 6, &[6]);
        // Also when that photo is hidden in the meantime.
        s = deselected();
        s.set_visible(list(&[0, 1, 2, 3, 4, 7, 8]));
        assert_eq!(s.focused(), None);
        s.move_by(1, 0, 4, false);
        assert_is(&s, 7, &[7]);
        s = deselected();
        s.set_visible(list(&[20, 21, 22]));
        s.move_by(1, 0, 4, false);
        assert_is(&s, 20, &[20]);
    }

    #[test]
    fn up_and_down_work_with_one_or_no_columns() {
        for columns in [0, 1] {
            let mut s = ten();
            s.click(PhotoId(4));
            s.move_by(0, 1, columns, false);
            assert_is(&s, 5, &[5]);
            s.move_by(0, -2, columns, true);
            assert_is(&s, 3, &[3, 4, 5]);
            s.move_by(0, 100, columns, false);
            assert_is(&s, 9, &[9]);
        }
    }

    #[test]
    fn a_range_after_reordering_follows_the_new_order() {
        let mut s = ten();
        s.click(PhotoId(2));
        s.set_visible(list(&[5, 2, 9, 0, 7]));
        s.extend_to(PhotoId(0));
        assert_is(&s, 0, &[2, 9, 0]);
        s.extend_to(PhotoId(5));
        assert_is(&s, 5, &[5, 2]);
    }

    #[test]
    fn reordering_keeps_the_selection() {
        let mut s = ten();
        s.click(PhotoId(2));
        s.extend_to(PhotoId(3));
        s.set_visible(list(&[9, 8, 7, 6, 5, 4, 3, 2, 1, 0]));
        assert_is(&s, 3, &[3, 2]);
    }

    #[test]
    fn everything_can_be_selected_and_nothing() {
        let mut s = ten();
        s.click(PhotoId(4));
        s.select_all();
        assert_is(&s, 4, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
        s.extend_to(PhotoId(5));
        assert_is(&s, 5, &[4, 5]);
        s.clear();
        assert_eq!((s.focused(), s.cursor()), (None, None));
        assert_eq!(s.ids(), []);
        assert_eq!(s.visible().len(), 10);
        s.select_all();
        assert_eq!((s.focused(), s.ids().len()), (Some(PhotoId(0)), 10));
        let mut empty = Selection::default();
        empty.select_all();
        assert_eq!(empty.focused(), None);
    }

    #[test]
    fn after_nothing_is_selected_all_goes_on_from_the_last_focus() {
        let unselected = || {
            let mut s = ten();
            s.click(PhotoId(3));
            s.extend_to(PhotoId(5));
            s.unselect_all();
            assert_eq!((s.focused(), s.ids()), (None, vec![]));
            s
        };
        let mut s = unselected();
        s.unselect_all();
        s.move_by(1, 0, 4, false);
        assert_is(&s, 6, &[6]);
        s = unselected();
        s.move_by(1, 0, 4, true);
        assert_is(&s, 6, &[5, 6]);
        s = unselected();
        s.extend_to(PhotoId(8));
        assert_is(&s, 8, &[5, 6, 7, 8]);
        s = unselected();
        s.select_all();
        assert_is(&s, 5, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
        s.extend_to(PhotoId(6));
        assert_is(&s, 6, &[5, 6]);
        // Also when that photo is hidden in the meantime.
        s = unselected();
        s.set_visible(list(&[0, 1, 2, 7, 8, 9]));
        assert_eq!((s.focused(), s.ids()), (None, vec![]));
        s.extend_to(PhotoId(9));
        assert_is(&s, 9, &[7, 8, 9]);
        // Or when it had been taken out of the selection before.
        s = ten();
        s.click(PhotoId(3));
        s.toggle(PhotoId(3));
        s.unselect_all();
        s.extend_to(PhotoId(5));
        assert_is(&s, 5, &[3, 4, 5]);
        let mut fresh = ten();
        fresh.unselect_all();
        fresh.move_by(1, 0, 4, false);
        assert_is(&fresh, 0, &[0]);
    }

    #[test]
    fn the_arrow_keys_know_where_to_go_on_from() {
        let mut s = ten();
        assert_eq!(s.cursor(), None);
        s.click(PhotoId(4));
        assert_eq!(s.cursor(), Some(4));
        s.toggle(PhotoId(4));
        assert_eq!(s.cursor(), Some(4));
    }
}
