//! Searching by name, and copying names. The search is a second condition
//! beside the filter.

use std::path::{Path, PathBuf};

use culler_core::{NameIndex, NameMatches, Photo, PhotoId, copied_names};

use super::{CullerApp, Mode, Said};
use crate::ui::status::plural;

#[derive(Default)]
pub(crate) struct NameSearch {
    /// The field is on screen, or would be with the thumbnails.
    pub is_open: bool,
    /// The keyboard is to go to the field.
    pub wants_keyboard: bool,
    pub text: String,
    /// What was found in the whole folder. `None` if nothing is typed.
    pub found: Option<NameMatches>,
    /// How many of these are not shown, because of the filter.
    pub hidden: usize,
    index: NameIndex,
    /// The files that `index` was made of.
    files: Vec<(PhotoId, PathBuf)>,
    /// How often it was made.
    made: usize,
}

impl NameSearch {
    pub fn is_on(&self) -> bool {
        self.found.is_some()
    }

    pub(super) fn shows(&self, id: PhotoId) -> bool {
        let found = self.found.as_ref();
        found.is_none_or(|found| found.photos.contains(&id))
    }

    /// Makes the index again if there are other files, which takes a while, and
    /// searches again.
    pub(super) fn follow(&mut self, photos: &[Photo]) {
        if !self.is_open {
            return;
        }
        let files = photos.iter().flat_map(|photo| {
            let files = std::iter::once(&photo.primary).chain(&photo.paired);
            files.map(|file| (photo.id, file.as_path()))
        });
        // As text, since comparing paths part by part takes long.
        let known = self.files.iter().map(|(id, file)| (*id, file.as_os_str()));
        if known.eq(files.clone().map(|(id, file)| (id, file.as_os_str()))) {
            return;
        }
        self.index = NameIndex::new(files.clone());
        self.files = files.map(|(id, file)| (id, file.to_owned())).collect();
        self.made += 1;
        self.found = self.index.search(&self.text);
    }

    pub(super) fn count_hidden(&mut self, shown: &[PhotoId]) {
        self.hidden = self.found.as_ref().map_or(0, |found| {
            let shown = shown.iter().filter(|id| found.photos.contains(id));
            found.photos.len() - shown.count()
        });
    }
}

impl CullerApp {
    /// Shows the field, with the keyboard in it.
    pub(crate) fn open_search(&mut self) {
        while self.mode == Mode::Loupe {
            self.step_back();
        }
        self.search.wants_keyboard = true;
        if self.search.is_open {
            return;
        }
        self.search.is_open = true;
        self.search.follow(self.library.photos());
        // The field must not push the focused cell out of sight.
        let focused = self.focused_cell();
        if focused.is_some_and(|cell| self.grid.shows_part(&cell)) {
            self.grid.reveal_focus();
        }
    }

    /// To be called when the user has changed the text.
    pub(crate) fn search_changed(&mut self) {
        let search = &mut self.search;
        search.found = search.index.search(&search.text);
        self.view_changed();
    }

    /// Hides the field, and no photo because of its name.
    pub(crate) fn end_search(&mut self) {
        let was_on = self.search.is_on();
        self.search = NameSearch {
            made: self.search.made,
            ..NameSearch::default()
        };
        if was_on {
            self.view_changed();
        }
    }

    /// To be called before `next` is opened instead of the folder of now.
    pub(super) fn leave_search(&mut self, next: &Path) {
        if self.settings.last_folder.as_deref() != Some(next) {
            self.search = NameSearch::default();
        }
    }

    /// Gives the keyboard back to the photos, at the first one found if none has
    /// the focus.
    pub(crate) fn go_to_found(&mut self) {
        if self.search.is_on()
            && self.selection.focused().is_none()
            && let Some(&first) = self.selection.visible().first()
        {
            self.go_to_photo(first);
        }
    }

    /// How often the names were prepared for searching, for tests.
    #[doc(hidden)]
    pub fn name_indexes(&self) -> usize {
        self.search.made
    }

    pub(super) fn copy_names_by_key(&mut self) {
        self.copy_names(&self.targets(), self.settings.copies_extensions);
    }

    /// Copies the names of `photos`, in the order they are shown in.
    pub(crate) fn copy_names(&mut self, photos: &[PhotoId], with_extensions: bool) {
        if photos.is_empty() {
            let text = "Select photos to copy their names.";
            return self.say(Said::Text(text.into()));
        }
        let shown = self.selection.visible().iter();
        let paths = shown
            .filter(|id| photos.contains(id))
            .filter_map(|&id| Some(self.photo(id)?.primary.as_path()));
        let paths: Vec<_> = paths.collect();
        let how = if with_extensions {
            ""
        } else {
            ", without extensions"
        };
        let left_out = self.stacks.left_out(photos);
        let names = plural(paths.len(), "file name");
        let text = format!("{names} copied{how}{left_out}.");
        self.copied = Some(copied_names(paths, with_extensions));
        self.say(Said::Text(text));
    }
}
