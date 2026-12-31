//! Two to four of the selected photos side by side. All of them stay selected, and
//! the keys that rate change only the focused one.

use culler_core::{PhotoId, Selection};

use super::{CullerApp, Mode, Said};
use crate::compare::{COUNTS, Shared};
use crate::tiles::Tiles;
use crate::zoom::View;

/// One of the photos.
pub(crate) struct Pane {
    pub id: PhotoId,
    pub view: Option<View>,
    /// As in the loupe: the large image, the one with every pixel, and since when
    /// a sharper one is awaited.
    pub large: Tiles,
    pub full: Tiles,
    pub waiting: Option<f64>,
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

impl CullerApp {
    /// The photos side by side, for tests.
    #[doc(hidden)]
    pub fn compared(&self) -> Vec<(PhotoId, Option<View>)> {
        let panes = self.compare.panes.iter();
        panes.map(|pane| (pane.id, pane.view)).collect()
    }

    pub(super) fn toggle_compare(&mut self) {
        if self.mode == Mode::Compare || self.is_compared_alone() {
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
        if self.is_full_screen() {
            self.step_back();
        }
        let pane = |id| Pane {
            id,
            view: None,
            large: Tiles::default(),
            full: Tiles::default(),
            waiting: None,
            has_room: true,
        };
        self.compare = CompareState {
            panes: photos.into_iter().map(pane).collect(),
            from: self.mode,
            ..CompareState::default()
        };
        self.mode = Mode::Compare;
    }

    /// Whether the focused one of the compared photos is alone on the screen.
    pub(super) fn is_compared_alone(&self) -> bool {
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

    /// Closes the places of photos that are gone. To be called in each frame before
    /// drawing.
    pub(super) fn update_compare(&mut self) {
        if self.mode == Mode::Compare {
            let mut panes = std::mem::take(&mut self.compare.panes);
            panes.retain(|pane| self.selection.contains(pane.id) && self.photo(pane.id).is_some());
            self.compare.panes = panes;
            match self.compare.panes.len() {
                0 => self.step_back(),
                1 => self.mode = Mode::Loupe,
                _ => {}
            }
            // The keys must never be for a photo that is not here.
            let focused = self.selection.focused();
            if let Some(first) = self.compare.panes.first().map(|pane| pane.id)
                && self
                    .compare
                    .panes
                    .iter()
                    .all(|pane| Some(pane.id) != focused)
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
            }
        } else if !is_open && !self.compare.panes.is_empty() {
            self.compare = CompareState::default();
        }
    }
}
