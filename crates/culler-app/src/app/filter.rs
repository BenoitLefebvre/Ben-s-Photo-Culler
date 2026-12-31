//! What the grid shows of the folder.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local, TimeZone};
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
    Facts {
        modified_day: day_of(photo.modified, &Local),
        read,
    }
}

/// The calendar day of `time` in `zone`, in days since the start of 1970.
fn day_of(time: SystemTime, zone: &impl TimeZone) -> i64 {
    let seconds = match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
        // Rounded down, to the second that has begun.
        Err(before) => {
            let before = before.duration();
            let whole = i64::try_from(before.as_secs()).unwrap_or(i64::MAX);
            -whole - i64::from(before.subsec_nanos() > 0)
        }
    };
    let local = DateTime::from_timestamp(seconds, 0)
        .map(|time| time.with_timezone(zone).naive_local().and_utc().timestamp());
    local.unwrap_or(seconds).div_euclid(24 * 60 * 60)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use chrono::FixedOffset;

    use super::*;

    #[test]
    fn a_day_begins_at_local_midnight() {
        let hour = 60 * 60;
        let east = FixedOffset::east_opt(2 * hour as i32).unwrap();
        let west = FixedOffset::west_opt(5 * hour as i32).unwrap();
        let at = |hours: u64| UNIX_EPOCH + Duration::from_secs(hours * hour);
        assert_eq!((day_of(at(21), &east), day_of(at(22), &east)), (0, 1));
        assert_eq!((day_of(at(28), &west), day_of(at(29), &west)), (0, 1));
        let before = UNIX_EPOCH - Duration::from_millis(1);
        assert_eq!((day_of(before, &west), day_of(before, &east)), (-1, 0));
    }
}
