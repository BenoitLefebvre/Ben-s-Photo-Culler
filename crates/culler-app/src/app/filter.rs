//! What the grid shows of the folder.

use std::path::Path;

use culler_core::{ColorMode, Facts, Filter, Photo, PhotoId, ReadFacts, Section, Tally};

use super::{CullerApp, Summary};
use crate::library::Library;

impl CullerApp {
    /// Shows the photos that pass `filter`.
    pub fn set_filter(&mut self, filter: Filter) {
        self.filter = filter;
        self.view_changed();
    }

    /// To be called before `next` is opened instead of the folder of now.
    pub(super) fn leave_filter(&mut self, next: &Path) {
        let is_other = self.settings.last_folder.as_deref() != Some(next);
        if is_other && !self.settings.pins_filter {
            self.filter = Filter::default();
        }
    }

    /// Counts the photos, and finds those that pass all conditions.
    pub(super) fn sift(&self) -> (Summary, Vec<PhotoId>) {
        let mut tally = Tally::new(&self.filter);
        let mut summary = Summary::default();
        let mut passing = Vec::new();
        for photo in self.library.photos() {
            let facts = facts(&self.library, photo);
            let is_match = tally.add(photo, &facts);
            summary.count_rated(photo);
            // For another condition besides the filter, such as a search by
            // name, this is the place.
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

    pub(crate) fn is_section_open(&self, section: Section) -> bool {
        let open = &self.settings.open_filter_sections;
        open.contains(section.title())
    }

    pub(crate) fn toggle_section(&mut self, section: Section) {
        let open = &mut self.settings.open_filter_sections;
        if !open.remove(section.title()) {
            open.insert(section.title().to_owned());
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
            color_mode: metadata.color_mode.map(color_mode),
            keywords: &metadata.keywords,
            copyright: metadata.copyright.as_deref().unwrap_or_default(),
            is_sidecar_unreadable: false,
        });
    // From the sidecar, or if it has none, from the XMP in the file. EXIF and
    // IPTC come after these.
    if !photo.xmp.keywords.is_empty() {
        read.keywords = &photo.xmp.keywords;
    }
    if let Some(copyright) = &photo.xmp.copyright {
        read.copyright = copyright;
    }
    read.is_sidecar_unreadable = library.is_sidecar_unreadable(photo.id);
    Facts { read: Some(read) }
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
