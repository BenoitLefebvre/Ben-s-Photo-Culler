//! The ways to look at a folder: the gallery, and the filmstrip, where one photo is
//! large above a row of thumbnails. Both are `Mode::Grid`: what is selected, what
//! the keys are for and where the loupe leads back to are the same in them.

use eframe::egui::{Context, Event};

use super::{CullerApp, Mode, Said};
use crate::numbers::plural;
use crate::settings::View;

impl CullerApp {
    pub(crate) fn is_strip(&self) -> bool {
        self.mode == Mode::Grid && self.settings.view == View::Filmstrip
    }

    /// What the loupe and the compare view lead back to, as it is called on screen.
    pub(crate) fn view_name(&self) -> &'static str {
        match self.settings.view {
            View::Gallery => "gallery",
            View::Filmstrip => "filmstrip",
        }
    }

    /// Whether there is a large photo, with its zoom, beside the preview.
    pub(crate) fn has_large_photo(&self) -> bool {
        self.mode != Mode::Grid || (self.is_strip() && self.selection.focused().is_some())
    }

    /// Goes to `view`, also from the loupe or the compare view. What is selected and
    /// what has the focus stays so.
    pub(crate) fn show_view(&mut self, view: View) {
        let is_other = self.settings.view != view;
        if is_other {
            // Stepping back to a gallery would highlight the best photo of a closed
            // stack, not the one on screen.
            self.settings.view = View::Filmstrip;
            self.arrange();
        }
        while self.mode != Mode::Grid {
            self.step_back();
        }
        if !is_other {
            return;
        }
        self.settings.view = view;
        match view {
            View::Filmstrip => {
                // It has no folders.
                self.last_tile = self.tile.take().or(self.last_tile.take());
                self.focus_in_view();
            }
            View::Gallery => {
                self.follows_first = false;
                let opened = self.stacks.open_selected(&self.selection);
                if opened > 0 {
                    let whose = if opened == 1 { "its" } else { "their" };
                    self.say(Said::Text(format!(
                        "Opened {}, because several of {whose} photos are selected.",
                        plural(opened, "stack")
                    )));
                }
            }
        }
        self.grid.turn_over();
        self.arrange();
        self.grid.reveal_focus();
    }

    /// Without a highlighted photo, most of the filmstrip would be empty. So the first
    /// one in view in the gallery is, or if none is there yet, the first of all.
    fn focus_in_view(&mut self) {
        if self.selection.focused().is_some() {
            return;
        }
        match self.grid.first_in_view() {
            Some(id) => self.change_selection(|selection| selection.click(id)),
            None => self.follows_first = true,
        }
    }

    /// Puts the focus on the first photo while a folder that was just opened is loaded
    /// and sorted. To be called when the list has changed.
    pub(super) fn follow_first(&mut self) {
        if !self.follows_first || !self.is_strip() {
            return;
        }
        if let Some(&first) = self.selection.visible().first()
            && self.selection.focused() != Some(first)
        {
            self.selection.click(first);
            self.last_tile = None;
            self.grid.reveal_focus();
        }
    }

    /// From the first key, click or turn of the wheel on, or once the folder is loaded,
    /// the photo that has the focus keeps it. If there is none yet, the first one will
    /// still get it: that may be the second half of the double click that opened the
    /// folder.
    pub(super) fn end_following(&mut self, ctx: &Context) {
        if !self.follows_first || self.selection.focused().is_none() {
            return;
        }
        let is_used = ctx.input(|input| {
            input.events.iter().any(|event| {
                matches!(
                    event,
                    Event::Key { pressed: true, .. }
                        | Event::PointerButton { pressed: true, .. }
                        | Event::MouseWheel { .. }
                        | Event::Text(_)
                )
            })
        });
        let (done, all) = self.library.progress();
        let is_loaded = self.library.is_listed() && done == all && !self.is_stale;
        if is_used || is_loaded {
            self.follows_first = false;
            self.hold(&self.selection.ids());
        }
    }

    /// Moves the focus through all photos, those of closed stacks too. In a single
    /// row, up and down are the previous and the next one as well.
    pub(super) fn move_in_strip(&mut self, by: isize, extend: bool) {
        self.change_selection(|selection| selection.move_by(by, 0, 1, extend));
    }
}

#[cfg(test)]
mod tests;
