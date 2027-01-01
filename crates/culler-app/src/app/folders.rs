//! Going from folder to folder, and the favorites.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use culler_core::Selection;
use eframe::egui;

use super::{Cell, CullerApp, Mode};
use crate::tree::Tab;

/// How often to look where the pointer is while something is dragged over the
/// window from another app, which the window is not told.
const DRAG_INTERVAL: Duration = Duration::from_millis(50);

impl CullerApp {
    /// Opens `folder`, and shows it in the left panel.
    pub fn go_to(&mut self, folder: PathBuf) {
        self.follow(&folder);
        // Otherwise the selection would be lost for nothing.
        if self.settings.last_folder.as_ref() != Some(&folder) {
            self.open(folder);
        }
    }

    /// The folder that the open one is in, unless that is a volume.
    pub(crate) fn parent(&self) -> Option<PathBuf> {
        let folder = self.settings.last_folder.as_deref()?;
        let is_volume = self.tree.volume_of(folder).path == folder;
        let parent = folder.parent().filter(|_| !is_volume)?;
        Some(parent.to_owned())
    }

    /// Shows `folder` in the left panel: in the tab in use if it is there, or
    /// else in one that has it.
    pub(super) fn follow(&mut self, folder: &Path) {
        let current = self.settings.tab;
        let favorites = &self.settings.favorites;
        let has_it = |tab: &Tab| self.tree.root_of(*tab, favorites, folder).is_some();
        let tabs = [current, Tab::Places, Tab::Volumes];
        self.settings.tab = tabs.into_iter().find(has_it).unwrap_or(current);
        self.show_in_tab(folder);
    }

    /// Opens the folders above `folder` in the tab in use, if it is there.
    pub(super) fn show_in_tab(&mut self, folder: &Path) {
        let (tab, favorites) = (self.settings.tab, &self.settings.favorites);
        if let Some(root) = self.tree.reveal(tab, favorites, folder) {
            self.panel.scroll_to(root, folder.to_owned());
        }
    }

    /// To be called before `next` is opened instead of the folder of now.
    pub(super) fn leave(&mut self, next: &Path) {
        // On the way up, the focus goes to the folder that was left.
        let left = self.settings.last_folder.as_deref();
        let below = left.and_then(|left| left.strip_prefix(next).ok());
        let child = below.and_then(|below| below.components().next());
        self.arriving = child.map(|child| next.join(child));
        self.tile = None;
        self.last_tile = None;
    }

    pub(super) fn has_other_tiles(&self) -> bool {
        !Arc::ptr_eq(&self.tiles, self.library.folders())
    }

    /// Takes over the folders in the open one.
    pub(super) fn update_tiles(&mut self) {
        let before = std::mem::replace(&mut self.tiles, Arc::clone(self.library.folders()));
        self.grid.list_changed();
        if let Some(open) = &self.settings.last_folder
            && !self.settings.include_subfolders
            && self.library.is_listed()
        {
            self.tree.set_listing(open, &self.tiles);
        }
        for tile in [&mut self.tile, &mut self.last_tile] {
            if let Some(gone) = tile.as_ref().filter(|tile| !self.tiles.contains(tile)) {
                // The one that took its place.
                let at = before.iter().position(|other| other == gone);
                let last = self.tiles.len().checked_sub(1);
                let nearest = at.zip(last).map(|(at, last)| at.min(last));
                *tile = nearest.map(|at| self.tiles[at].clone());
            }
        }
        if let Some(folder) = self.arriving.take()
            && self.focused_cell().is_none()
            && !self.is_strip()
            && self.tiles.contains(&folder)
        {
            self.tile = Some(folder);
            self.grid.reveal_focus();
        }
    }

    /// The folder in the grid that has the focus.
    pub fn focused_folder(&self) -> Option<&Path> {
        self.tile.as_deref()
    }

    pub(crate) fn focused_cell(&self) -> Option<Cell> {
        let photo = self.selection.focused().map(Cell::Photo);
        photo.or_else(|| self.tile.clone().map(Cell::Folder))
    }

    /// Gives the focus to a folder in the grid. No photo is selected then.
    fn focus_folder(&mut self, folder: PathBuf) {
        self.change_selection(|selection| selection.clear());
        self.tile = Some(folder);
        self.last_tile = None;
    }

    /// Takes the focus from what has it in the grid, and selects no photo. The view
    /// stays where it is.
    pub(super) fn unselect_all(&mut self) {
        if self.mode != Mode::Grid {
            // The photo on screen is what the keys are for.
            return;
        }
        if let Some(tile) = self.tile.take() {
            self.last_tile = Some(tile);
        }
        self.change_selection(Selection::unselect_all);
        self.release();
    }

    pub(crate) fn click_folder(&mut self, folder: PathBuf, modifiers: egui::Modifiers) {
        self.last_click = Some(Cell::Folder(folder.clone()));
        self.is_settling = true;
        // These keys select more photos, and a folder cannot be one of them.
        if !modifiers.command && !modifiers.shift {
            self.focus_folder(folder);
        }
    }

    /// Moves the focus through the folders and the photos after them.
    pub(super) fn move_in_grid(&mut self, dx: isize, dy: isize, extend: bool) {
        let folders = self.tiles.len();
        let count = folders + self.selection.visible().len();
        if count == 0 {
            return;
        }
        let tile = self.tile.as_ref().or(self.last_tile.as_ref());
        let tile = tile.and_then(|tile| self.tiles.iter().position(|other| other == tile));
        let photo = self.selection.cursor().map(|at| folders + at);
        let to = match tile.or(photo) {
            Some(from) => self.step_in_grid(from, count, dx, dy),
            None => 0,
        };
        // A range of photos ends at the first one.
        let extend = extend && photo.is_some() && tile.is_none();
        let to = if extend { to.max(folders) } else { to };
        match to.checked_sub(folders) {
            None => self.focus_folder(self.tiles[to].clone()),
            Some(at) => {
                let id = self.selection.visible()[at];
                self.change_selection(|selection| match extend {
                    true => selection.extend_to(id),
                    false => selection.click(id),
                });
            }
        }
    }

    pub(crate) fn is_favorite(&self, folder: &Path) -> bool {
        self.settings.favorites.iter().any(|other| other == folder)
    }

    fn add_favorite(&mut self, folder: PathBuf) {
        if !self.is_favorite(&folder) {
            self.settings.favorites.push(folder);
        }
    }

    /// Adds `folder` to the favorites, or removes it from them. The folder
    /// itself stays as it is.
    pub(crate) fn toggle_favorite(&mut self, folder: &Path) {
        if self.is_favorite(folder) {
            self.settings.favorites.retain(|other| other != folder);
        } else {
            self.add_favorite(folder.to_owned());
        }
    }

    /// Lets the user choose the folder that takes the place of a favorite.
    pub(crate) fn locate_favorite(&self, missing: PathBuf) {
        let choose = Arc::clone(&self.choose_folder);
        self.tree.locate(missing, choose);
    }

    /// The favorites may have changed while the user was choosing.
    fn replace_favorite(&mut self, missing: &Path, folder: PathBuf) {
        let is_known = self.is_favorite(&folder);
        let favorites = &mut self.settings.favorites;
        let Some(place) = favorites.iter_mut().find(|other| *other == missing) else {
            return;
        };
        if !is_known {
            *place = folder;
        } else if folder != missing {
            let name = crate::tree::name(&folder);
            self.library
                .notify(format!("“{name}” is a favorite already."));
        }
    }

    /// Moves a favorite up or down by one place, if there is one.
    pub(crate) fn shift_favorite(&mut self, folder: &Path, is_down: bool) {
        let favorites = &mut self.settings.favorites;
        let Some(from) = favorites.iter().position(|other| other == folder) else {
            return;
        };
        let to = if is_down {
            from + 1
        } else {
            from.wrapping_sub(1)
        };
        if to < favorites.len() {
            favorites.swap(from, to);
        }
    }

    /// Notes what is dragged or dropped from another app, and where.
    pub(super) fn note_drag(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let (is_over, dropped, latest) = ctx.input(|input| {
            let dropped = input.raw.dropped_files.iter();
            let dropped: Vec<_> = dropped.map(|file| file.path().to_owned()).collect();
            let is_over = !input.raw.hovered_files.is_empty();
            (is_over, dropped, input.pointer.latest_pos())
        });
        self.panel.drag_at = None;
        if is_over || !dropped.is_empty() {
            let pointer = (self.drag.system.pointer)(frame).map(|at| at / ctx.zoom_factor());
            self.panel.drag_at = pointer.or(latest);
        }
        self.panel.dropped = dropped;
        if is_over {
            ctx.request_repaint_after(DRAG_INTERVAL);
        }
    }

    /// Why the open folder cannot be shown, with the same reason as in the panel.
    pub(crate) fn folder_fault(&self) -> Option<String> {
        let fault = self.library.folder_fault()?;
        let folder = self.settings.last_folder.as_ref();
        Some(match folder.and_then(|folder| self.tree.absence(folder)) {
            Some(absence) => format!("{fault} {}", absence.text()),
            None => fault.to_owned(),
        })
    }

    /// Looks again and again whether the favorites are there, while they are
    /// shown, and the open folder, while it has a fault.
    pub(crate) fn watch_favorites(&mut self) {
        let is_shown = self.settings.shows_folders && self.settings.tab == Tab::Favorites;
        let favorites = self.settings.favorites.iter().filter(|_| is_shown);
        let has_fault = self.library.folder_fault().is_some();
        let open = self.settings.last_folder.iter().filter(|_| has_fault);
        self.tree.watch(favorites.chain(open));
    }

    pub(super) fn take_tree_news(&mut self) {
        if let Some(text) = crate::platform::take_notice() {
            self.say(super::loupe::Said::Text(text));
        }
        self.watch_favorites();
        for volume in self.tree.take_returned() {
            self.icons.refresh(&volume);
        }
        for folder in self.tree.take_dropped() {
            self.panel.scroll_to(folder.clone(), folder.clone());
            self.add_favorite(folder);
        }
        for (missing, folder) in self.tree.take_located() {
            self.replace_favorite(&missing, folder);
        }
    }
}
