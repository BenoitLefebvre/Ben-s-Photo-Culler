//! What the grid shows of the folder.

use std::path::Path;

use culler_core::{Facts, Filter, Photo, PhotoId, ReadFacts, Section, Tally};
use culler_image::Metadata;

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
        let mut tally = Tally::default();
        let mut summary = Summary::default();
        let mut passing = Vec::new();
        for photo in self.library.photos() {
            let metadata = self.library.metadata(photo.id);
            let facts = facts(&self.library, photo, metadata.as_deref());
            tally.add(photo, &facts);
            summary.count_rated(photo);
            if self.passes(photo, &facts) {
                passing.push(photo.id);
            }
        }
        summary.options = tally.options(&self.filter);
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

    /// Every condition on what the grid shows. For another one besides the
    /// filter, such as a search by name, this is the place.
    fn passes(&self, photo: &Photo, facts: &Facts) -> bool {
        self.filter.matches(photo, facts)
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

fn facts<'a>(library: &Library, photo: &Photo, metadata: Option<&'a Metadata>) -> Facts<'a> {
    let read = library.is_read(photo.id).then(|| {
        let read = metadata.map(|metadata| ReadFacts {
            size: library.shown_size(photo.id),
            camera: &metadata.camera,
            lens: &metadata.lens,
            iso: metadata.iso,
        });
        read.unwrap_or_default()
    });
    Facts { read }
}
