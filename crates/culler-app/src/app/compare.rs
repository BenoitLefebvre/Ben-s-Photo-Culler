//! Two to four of the selected photos side by side. All of them stay selected, and
//! the keys that rate change only the focused one.

use culler_core::{PhotoId, Selection};

use super::{CullerApp, Mode, Said};
use crate::compare::{COUNTS, Shared};
use crate::loading::Loading;
use crate::pieces::Pieces;
use crate::tiles::Tiles;
use crate::zoom::View;

/// One of the photos.
pub(crate) struct Pane {
    pub id: PhotoId,
    pub view: Option<View>,
    /// As in the loupe: the large image, the one with every pixel, and how far
    /// a sharper one is that is awaited.
    pub large: Tiles,
    pub full: Tiles,
    pub pieces: Pieces,
    pub loading: Loading,
    /// There is memory for the one with every pixel.
    pub has_room: bool,
}

#[derive(Default)]
pub(crate) struct CompareState {
    /// In the order of the grid when they were opened.
    pub panes: Vec<Pane>,
    pub shared: Shared,
    /// Where it was opened from.
    from: Mode,
    /// The loupe has been cleared for it. They share what there is only one of,
    /// such as the wheel and the zoom of the focused photo.
    is_open: bool,
}

impl CompareState {
    /// The memory of all tiles on the graphics chip.
    pub fn texture_bytes(&self) -> usize {
        let panes = self.panes.iter();
        panes
            .map(|pane| pane.large.bytes() + pane.full.bytes() + pane.pieces.bytes())
            .sum()
    }
}

impl CullerApp {
    /// The photos side by side, for tests.
    #[doc(hidden)]
    pub fn compared(&self) -> Vec<(PhotoId, Option<View>)> {
        let panes = self.compare.panes.iter();
        panes.map(|pane| (pane.id, pane.view)).collect()
    }

    pub(super) fn toggle_compare(&mut self) {
        if self.is_comparing() {
            self.step_back();
        } else {
            self.open_compare(&self.selection.ids());
        }
    }

    /// Shows those of `photos` that are selected side by side.
    pub(crate) fn open_compare(&mut self, photos: &[PhotoId]) {
        let photos: Vec<_> = (photos.iter().copied())
            .filter(|&id| self.selection.contains(id) && self.photo(id).is_some())
            .collect();
        if !COUNTS.contains(&photos.len()) {
            let text = "Select 2 to 4 photos to compare.";
            return self.say(Said::Text(text.into()));
        }
        // It has the panels beside it.
        if let Some(before) = self.loupe.full_screen.take() {
            // Not `step_back`: in the grid, a stack might show another photo.
            self.mode = before;
        }
        let pane = |id| Pane {
            id,
            view: None,
            large: Tiles::default(),
            full: Tiles::default(),
            pieces: Pieces::default(),
            loading: Loading::default(),
            has_room: true,
        };
        self.compare = CompareState {
            panes: photos.into_iter().map(pane).collect(),
            from: self.mode,
            ..CompareState::default()
        };
        self.mode = Mode::Compare;
    }

    /// Whether photos are compared, also while the focused one of them is alone on
    /// the screen. What is special for them holds there too.
    pub(crate) fn is_comparing(&self) -> bool {
        self.mode == Mode::Compare || self.is_compared_alone()
    }

    /// Whether what has the focus is one of the compared photos, or none are.
    pub(super) fn is_focus_compared(&self) -> bool {
        let focused = self.selection.focused();
        let mut panes = self.compare.panes.iter();
        !self.is_comparing() || panes.any(|pane| Some(pane.id) == focused)
    }

    /// Whether the focused one of the compared photos is alone on the screen.
    fn is_compared_alone(&self) -> bool {
        self.loupe.full_screen == Some(Mode::Compare)
    }

    /// Where to go back to from here.
    pub(super) fn before_compare(&self) -> Mode {
        self.compare.from
    }

    /// Ends it for a photo that is not one of them.
    pub(super) fn leave_compare(&mut self) {
        if self.is_compared_alone() {
            self.loupe.full_screen = Some(self.compare.from);
        } else if self.mode == Mode::Compare {
            self.step_back();
        }
    }

    /// Moves the focus among the photos.
    pub(super) fn move_in_compare(&mut self, by: isize) {
        let panes = &self.compare.panes;
        let focused = self.selection.focused();
        if let Some(at) = panes.iter().position(|pane| Some(pane.id) == focused) {
            let to = at.saturating_add_signed(by).min(panes.len() - 1);
            self.focus_compared(panes[to].id);
        }
    }

    pub(crate) fn focus_compared(&mut self, id: PhotoId) {
        self.change_selection(|selection: &mut Selection| selection.focus_on(id));
    }

    /// Shows the photo in the loupe with this view of it, or those compared.
    pub(crate) fn move_view(&mut self, before: &View, after: &View) {
        self.loupe.zoom = after.zoom();
        if self.mode == Mode::Compare {
            self.compare.shared = self.compare.shared.followed(before, after);
        }
    }

    /// What is done to the selected photos together, unlike a rating, is done to all
    /// that are compared.
    pub(super) fn compared_or_targets(&self) -> Vec<PhotoId> {
        match self.is_comparing() {
            true => self.compare.panes.iter().map(|pane| pane.id).collect(),
            false => self.targets(),
        }
    }

    /// The next and the previous of the compared photos.
    pub(crate) fn compared_beside(&self, id: PhotoId) -> Vec<PhotoId> {
        let ids: Vec<_> = self.compare.panes.iter().map(|pane| pane.id).collect();
        let at = ids.iter().position(|&other| other == id);
        let beside = |at: usize| [at.checked_add(1), at.checked_sub(1)];
        let places = at.into_iter().flat_map(beside).flatten();
        places.filter_map(|at| ids.get(at).copied()).collect()
    }

    /// Closes the places of photos that are gone. To be called in each frame before
    /// drawing.
    pub(super) fn update_compare(&mut self) {
        if self.is_comparing() {
            let mut panes = std::mem::take(&mut self.compare.panes);
            panes.retain(|pane| self.selection.contains(pane.id) && self.photo(pane.id).is_some());
            self.compare.panes = panes;
            match self.compare.panes.len() {
                0 => self.leave_compare(),
                1 if self.mode == Mode::Compare => self.mode = Mode::Loupe,
                _ => {}
            }
            // The keys must never be for a photo that is not here.
            if let Some(first) = self.compare.panes.first().map(|pane| pane.id)
                && !self.is_focus_compared()
            {
                self.focus_compared(first);
            }
        }
        let is_open = self.mode == Mode::Compare;
        if self.compare.is_open != is_open {
            self.compare.is_open = is_open;
            self.loupe.leave(self.settings.keeps_zoom);
            self.loupe.is_opened_by_click = false;
        }
        if self.is_compared_alone() {
            // They come back.
            for pane in &mut self.compare.panes {
                pane.large.clear();
                pane.full.clear();
                pane.pieces.clear();
            }
        } else if !is_open && !self.compare.panes.is_empty() {
            self.compare = CompareState::default();
        }
    }
}
