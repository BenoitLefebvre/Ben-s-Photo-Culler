//! What the grid shows of the folder.

use std::path::Path;

use culler_core::{
    Aperture, ColorMode, Facts, Filter, Focal, Photo, PhotoId, ReadFacts, Section, Sharpness,
    Shutter, Sidecar, Tally,
};

use super::{CullerApp, Mode, Summary};
use crate::library::Library;
use crate::ui::filter_bar::{COLUMNS, SectionState};

impl CullerApp {
    /// Shows the photos that pass `filter`.
    pub fn set_filter(&mut self, filter: Filter) {
        self.filter = filter;
        self.view_changed();
    }

    /// To be called before `next` is opened instead of the folder of now.
    pub(super) fn leave_filter(&mut self, next: &Path) {
        if self.settings.last_folder.as_deref() == Some(next) {
            return;
        }
        self.filter_bar = SectionState::default();
        self.filter_choices.forget_labels();
        if !self.settings.pins_filter {
            self.filter = Filter::default();
        }
    }

    /// Counts the photos, and finds those that pass the filter. The search
    /// comes later, in `arrange`: it changes with every letter typed.
    pub(super) fn sift(&self) -> (Summary, Vec<PhotoId>) {
        let mut tally = Tally::new(&self.filter);
        let mut summary = Summary::default();
        let mut passing = Vec::new();
        for photo in self.library.photos() {
            let facts = facts(&self.library, photo);
            let is_match = tally.add(photo, &facts);
            summary.count_reviewed(photo);
            if is_match {
                passing.push(photo.id);
            }
        }
        summary.options = tally.options();
        (summary, passing)
    }

    /// How often that was done, which is only when something has changed.
    pub fn recounts(&self) -> usize {
        self.summary.number
    }

    /// How many photos may still turn out to pass, once they are read.
    pub(crate) fn undecided(&self) -> usize {
        let checked = Section::ALL
            .into_iter()
            .filter(|section| !self.filter.checked(*section).is_empty());
        let unread = checked.filter_map(|section| Some(self.summary.options.get(&section)?.unread));
        unread.max().unwrap_or(0)
    }

    /// How many of those have to be measured, and not only read.
    pub(crate) fn left_to_measure(&self) -> usize {
        const SHARPNESS: Section = Section::Sharpness;
        let options = self.summary.options.get(&SHARPNESS);
        let is_checked = !self.filter.checked(SHARPNESS).is_empty();
        options.filter(|_| is_checked).map_or(0, |it| it.unread)
    }

    /// Has the sharpness measured only while it is of use: it takes minutes in a
    /// large folder.
    pub(super) fn update_measuring(&mut self) {
        const SHARPNESS: Section = Section::Sharpness;
        let settings = &self.settings;
        let mut groups = settings.filter_columns.iter();
        let is_listed = settings.shows_filter
            && settings.shows_folders
            && groups.any(|title| title == SHARPNESS.title())
            && !self.is_folded(SHARPNESS);
        let is_checked = !self.filter.checked(SHARPNESS).is_empty();
        self.library.measure_sharpness(is_listed || is_checked);
    }

    /// Whether the section below the folders is on screen. It is for the grid only.
    pub fn shows_more_filters(&self) -> bool {
        self.settings.shows_filter && self.settings.shows_folders && self.mode == Mode::Grid
    }

    /// Shows the section, with the left panel around it, or hides it. The filter
    /// stays as it is.
    pub(crate) fn toggle_more_filters(&mut self) {
        let is_shown = !self.shows_more_filters();
        self.settings.shows_filter = is_shown;
        match is_shown {
            true => self.settings.shows_folders = true,
            false => self.filter_bar = SectionState::default(),
        }
    }

    /// Whether the group for `section` shows only its title.
    pub(crate) fn is_folded(&self, section: Section) -> bool {
        let folded = &self.settings.folded_filters;
        folded.iter().any(|title| title == section.title())
    }

    pub(crate) fn toggle_fold(&mut self, section: Section) {
        let is_folded = self.is_folded(section);
        self.unfold(section);
        if !is_folded {
            let folded = &mut self.settings.folded_filters;
            folded.push(section.title().to_owned());
        }
    }

    fn unfold(&mut self, section: Section) {
        let folded = &mut self.settings.folded_filters;
        folded.retain(|title| title != section.title());
    }

    /// To be called when the grid gets another size. It stays where it is scrolled
    /// to, unless the focused cell would go out of sight: the next key is for that
    /// one.
    pub(crate) fn hold_focus(&mut self) {
        let focused = self.focused_cell();
        if focused.is_some_and(|cell| self.grid.shows_part(&cell)) {
            self.grid.reveal_focus();
        }
    }

    /// The sections that are groups under “More filters”, from the top.
    pub(crate) fn filter_groups(&self) -> Vec<Section> {
        let mut columns = Vec::new();
        for title in &self.settings.filter_columns {
            let known = COLUMNS.iter().find(|section| section.title() == title);
            if let Some(section) = known.filter(|section| !columns.contains(*section)) {
                columns.push(*section);
            }
        }
        columns
    }

    /// Puts a group for `next` in the place of `section`, or none. The checks of
    /// `section` go, so that none is out of sight.
    pub(crate) fn change_group(&mut self, section: Section, next: Option<Section>) {
        let columns = &mut self.settings.filter_columns;
        let title = section.title();
        let Some(place) = columns.iter().position(|other| other == title) else {
            return;
        };
        columns.retain(|other| other != title);
        if let Some(next) = next {
            columns.insert(place, next.title().to_owned());
        }
        self.filter.clear(section);
        self.filter_bar.forget(section);
        self.unfold(section);
    }

    pub(crate) fn add_group(&mut self, section: Section) {
        self.settings
            .filter_columns
            .push(section.title().to_owned());
    }

    /// Lets two groups change places.
    pub(crate) fn swap_groups(&mut self, a: Section, b: Section) {
        let columns = &mut self.settings.filter_columns;
        let place = |section: Section| columns.iter().position(|title| title == section.title());
        if let (Some(a), Some(b)) = (place(a), place(b)) {
            columns.swap(a, b);
        }
    }
}

fn facts<'a>(library: &'a Library, photo: &'a Photo) -> Facts<'a> {
    if !library.is_read(photo.id) {
        return Facts::default();
    }
    let mut read = library
        .known(photo.id)
        .map_or_else(ReadFacts::default, |metadata| ReadFacts {
            size: library.shown_size(photo.id),
            camera: &metadata.camera,
            lens: &metadata.lens,
            iso: metadata.iso,
            aperture: metadata.aperture.and_then(Aperture::new),
            shutter: Shutter::read(metadata.shutter, &metadata.tags),
            focal: metadata.focal.and_then(Focal::new),
            color_mode: metadata.color_mode.map(color_mode),
            keywords: &metadata.keywords,
            copyright: metadata.copyright.as_deref().unwrap_or_default(),
            sidecar: Sidecar::Awaited,
        });
    // From the sidecar, or if it has none, from the XMP in the file. EXIF and
    // IPTC come after these.
    if !photo.xmp.keywords.is_empty() {
        read.keywords = &photo.xmp.keywords;
    }
    if let Some(copyright) = &photo.xmp.copyright {
        read.copyright = copyright;
    }
    read.sidecar = library.sidecar(photo.id);
    Facts {
        read: Some(read),
        sharpness: library.sharpness(photo.id).map(sharpness),
    }
}

fn sharpness(sharpness: culler_image::Sharpness) -> Sharpness {
    use culler_image::Sharpness as Measured;
    match sharpness {
        Measured::Sharp => Sharpness::Sharp,
        Measured::Blurred => Sharpness::Blurred,
        Measured::NotSure => Sharpness::NotSure,
    }
}

fn color_mode(mode: culler_image::ColorMode) -> ColorMode {
    use culler_image::ColorMode as Stored;
    match mode {
        Stored::Rgb => ColorMode::Rgb,
        Stored::Grayscale => ColorMode::Grayscale,
        Stored::Cmyk => ColorMode::Cmyk,
        Stored::Lab => ColorMode::Lab,
        Stored::Indexed => ColorMode::Indexed,
        Stored::Other => ColorMode::Other,
    }
}

#[cfg(test)]
mod tests {
    use culler_core::{Filter, Options, Value};
    use eframe::egui;

    use super::*;
    use crate::app::tests::config_in;

    #[test]
    fn only_photos_without_an_answer_are_left_to_measure() {
        let folder = tempfile::tempdir().unwrap();
        let mut app = CullerApp::new(&egui::Context::default(), config_in(folder.path()));
        let mut filter = Filter::default();
        filter.toggle(Section::Edits, Value::NotEdited);
        filter.toggle(Section::Sharpness, Value::Sharpness(Sharpness::Sharp));
        for (edits, sharpness, expected) in [
            (0, 0, (0, 0)),
            (5, 3, (5, 3)),
            // All are measured, and only their edits are still to be read.
            (5, 0, (5, 0)),
        ] {
            let unread = [(Section::Edits, edits), (Section::Sharpness, sharpness)];
            app.summary.options = unread
                .map(|(section, unread)| {
                    let values = Vec::new();
                    (section, Options { values, unread })
                })
                .into();
            app.filter = filter.clone();
            assert_eq!((app.undecided(), app.left_to_measure()), expected);
            app.filter = Filter::default();
            assert_eq!((app.undecided(), app.left_to_measure()), (0, 0));
        }
    }
}
