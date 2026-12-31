//! Which photos the grid shows, and in what order.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use culler_xmp::{Label, Rating};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::{FileKind, Photo, PhotoId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SortKey {
    #[default]
    Captured,
    Name,
    Rating,
    Size,
    Modified,
}

/// Capture time ascending by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sort {
    pub key: SortKey,
    pub descending: bool,
}

/// A rejected photo has no stars and is not unrated: only `Any` matches it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RatingFilter {
    #[default]
    Any,
    AtLeast(u8),
    Exactly(u8),
    Unrated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RejectFilter {
    #[default]
    Any,
    Hide,
    Only,
}

/// The default filters nothing out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Filter {
    pub rating: RatingFilter,
    /// `Red`, `Yellow`, `Green`, `Blue`, `Purple` or the text of another
    /// label. Empty means any label, or none.
    pub labels: BTreeSet<String>,
    pub reject: RejectFilter,
    /// Empty means any kind.
    pub kinds: BTreeSet<FileKind>,
    pub edited: Option<bool>,
}

/// The photos that pass `filter`, and those in `held` whether they do or not,
/// in `sort` order. A held photo sorts as the earlier version of it given
/// there, so that a new rating does not move it.
///
/// Names compare naturally, ignoring case and, unless nothing else differs,
/// accents. They break ties in ascending order.
/// Unknown capture times come last in either direction.
pub fn visible(
    photos: &[Photo],
    filter: &Filter,
    sort: Sort,
    held: &HashMap<PhotoId, Photo>,
) -> Vec<PhotoId> {
    let mut shown: Vec<(NameKey, &Photo)> = photos
        .iter()
        .filter_map(|photo| {
            let held = held.get(&photo.id);
            held.or_else(|| filter.matches(photo).then_some(photo))
        })
        .map(|photo| (name_key(&photo.primary), photo))
        .collect();
    shown.sort_unstable_by(|(a_name, a), (b_name, b)| {
        let directed = |order: Ordering| {
            if sort.descending {
                order.reverse()
            } else {
                order
            }
        };
        let by_key = match sort.key {
            SortKey::Captured => match (a.captured, b.captured) {
                (Some(a_time), Some(b_time)) => {
                    directed((a_time, a.captured_nanos).cmp(&(b_time, b.captured_nanos)))
                }
                // Known before unknown, whatever the direction.
                (a, b) => b.is_some().cmp(&a.is_some()),
            },
            SortKey::Name => directed(a_name.cmp(b_name)),
            SortKey::Rating => directed(rating(a).cmp(&rating(b))),
            SortKey::Size => directed(a.size.cmp(&b.size)),
            SortKey::Modified => directed(a.modified.cmp(&b.modified)),
        };
        // The path settles names that differ only in case or leading zeros,
        // and equal names of different folders.
        by_key
            .then_with(|| a_name.cmp(b_name))
            .then_with(|| a.primary.cmp(&b.primary))
    });
    shown.into_iter().map(|(_, photo)| photo.id).collect()
}

impl Filter {
    fn matches(&self, photo: &Photo) -> bool {
        let rating = rating(photo);
        let rating_matches = match self.rating {
            RatingFilter::Any => true,
            RatingFilter::AtLeast(least) => {
                matches!(rating, Rating::Stars(stars) if stars >= least)
            }
            RatingFilter::Exactly(stars) => rating == Rating::Stars(stars),
            RatingFilter::Unrated => rating == Rating::Stars(0),
        };
        let reject_matches = match self.reject {
            RejectFilter::Any => true,
            RejectFilter::Hide => rating != Rating::Rejected,
            RejectFilter::Only => rating == Rating::Rejected,
        };
        let label_matches = self.labels.is_empty()
            || photo
                .xmp
                .label
                .as_ref()
                .is_some_and(|label| self.labels.contains(label_name(label)));
        rating_matches
            && reject_matches
            && label_matches
            && (self.kinds.is_empty() || self.kinds.contains(&photo.kind))
            && self
                .edited
                .is_none_or(|edited| edited == photo.xmp.develop.is_some())
    }
}

fn rating(photo: &Photo) -> Rating {
    photo.xmp.rating.unwrap_or(Rating::Stars(0))
}

fn label_name(label: &Label) -> &str {
    match label {
        Label::Red => "Red",
        Label::Yellow => "Yellow",
        Label::Green => "Green",
        Label::Blue => "Blue",
        Label::Purple => "Purple",
        Label::Other(name) => name,
    }
}

/// Compares names without accents first. Those that differ only in an accent
/// follow one another, the plain one first.
pub(crate) type NameKey = (Vec<u8>, String);

pub(crate) fn name_key(path: &Path) -> NameKey {
    let name = path.file_name().unwrap_or_default();
    // Decomposed, so that the accents are characters of their own.
    let folded = name
        .to_string_lossy()
        .nfd()
        .collect::<String>()
        .to_lowercase();
    let plain: String = folded.chars().filter(|c| !is_combining_mark(*c)).collect();
    (natural_key(&plain), folded)
}

/// `name` as bytes that compare with each run of digits ordered by its value.
fn natural_key(name: &str) -> Vec<u8> {
    let mut key = Vec::with_capacity(name.len() + 8);
    let mut rest = name.as_bytes();
    while let Some(&first) = rest.first() {
        if !first.is_ascii_digit() {
            key.push(first);
            rest = &rest[1..];
            continue;
        }
        let end = rest.iter().position(|b| !b.is_ascii_digit());
        let (run, after) = rest.split_at(end.unwrap_or(rest.len()));
        let zeros = run.iter().take_while(|&&b| b == b'0').count();
        let digits = &run[zeros..];
        // A digit, so that a number sorts among other characters where digits
        // do; then the length, so that a longer number sorts later. A file
        // name is too short for the length to overflow a u16.
        key.push(b'0');
        key.extend_from_slice(&(digits.len() as u16).to_be_bytes());
        key.extend_from_slice(digits);
        rest = after;
    }
    key
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};

    use culler_xmp::{Develop, XmpData};

    use super::*;
    use crate::SidecarPath;

    fn photo(id: u32, name: &str) -> Photo {
        Photo {
            id: PhotoId(id),
            primary: PathBuf::from("folder").join(name),
            paired: Vec::new(),
            kind: FileKind::Raw,
            size: 0,
            paired_size: 0,
            modified: SystemTime::UNIX_EPOCH,
            created: None,
            sidecar: SidecarPath {
                path: PathBuf::new(),
                exists: false,
            },
            xmp: XmpData::default(),
            captured: None,
            captured_nanos: None,
            problem: None,
            sidecar_problem: None,
        }
    }

    fn named(names: &[&str]) -> Vec<Photo> {
        (0..).zip(names).map(|(i, n)| photo(i, n)).collect()
    }

    fn rated(ratings: &[Option<Rating>]) -> Vec<Photo> {
        let mut photos: Vec<Photo> = (0..ratings.len() as u32)
            .map(|i| photo(i, &format!("{i}.cr3")))
            .collect();
        for (photo, rating) in photos.iter_mut().zip(ratings) {
            photo.xmp.rating = *rating;
        }
        photos
    }

    fn ids(numbers: &[u32]) -> Vec<PhotoId> {
        numbers.iter().copied().map(PhotoId).collect()
    }

    fn sorted(photos: &[Photo], key: SortKey, descending: bool) -> Vec<PhotoId> {
        let sort = Sort { key, descending };
        visible(photos, &Filter::default(), sort, &HashMap::new())
    }

    fn filtered(photos: &[Photo], filter: Filter) -> Vec<PhotoId> {
        let sort = Sort {
            key: SortKey::Name,
            descending: false,
        };
        visible(photos, &filter, sort, &HashMap::new())
    }

    fn by_rating(rating: RatingFilter) -> Filter {
        Filter {
            rating,
            ..Filter::default()
        }
    }

    #[test]
    fn names_sort_naturally_ignoring_case() {
        let photos = named(&["IMG_10.cr3", "img_2.cr3", "IMG_1.cr3", "a.jpg", "B.jpg"]);
        assert_eq!(sorted(&photos, SortKey::Name, false), ids(&[3, 4, 2, 1, 0]));
        assert_eq!(sorted(&photos, SortKey::Name, true), ids(&[0, 1, 2, 4, 3]));
    }

    #[test]
    fn accented_names_sort_with_their_letter_in_either_form() {
        // Composed, then decomposed.
        let photos = named(&["f.jpg", "\u{e9}2.jpg", "E\u{301}1.jpg", "d.jpg"]);
        assert_eq!(sorted(&photos, SortKey::Name, false), ids(&[3, 2, 1, 0]));
    }

    #[test]
    fn accents_count_only_between_names_that_are_otherwise_equal() {
        let photos = named(&["e2.jpg", "\u{e9}1.jpg", "\u{e9}2.jpg", "e10.jpg", "E1.jpg"]);
        assert_eq!(sorted(&photos, SortKey::Name, false), ids(&[4, 1, 0, 2, 3]));
        assert_eq!(sorted(&photos, SortKey::Name, true), ids(&[3, 2, 0, 1, 4]));
    }

    #[test]
    fn long_digit_runs_and_leading_zeros_compare_by_value() {
        // The last two are too long for any integer type.
        let photos = named(&[
            "20261125185318050000000000000000000000000000002.jpg",
            "20261125185318050000000000000000000000000000001.jpg",
            "010.jpg",
            "9.jpg",
            "0009.jpg",
            "000.jpg",
            "0.jpg",
        ]);
        // Equal values are told apart by the text.
        let order = ids(&[6, 5, 4, 3, 2, 1, 0]);
        assert_eq!(sorted(&photos, SortKey::Name, false), order);
    }

    #[test]
    fn unknown_capture_times_sort_last_and_ties_break_by_name() {
        let mut photos = named(&["d.cr3", "c.cr3", "b10.cr3", "b9.cr3", "a.cr3"]);
        photos[1].captured = Some(200);
        photos[2].captured = Some(100);
        photos[3].captured = Some(100);
        let captured = SortKey::Captured;
        assert_eq!(sorted(&photos, captured, false), ids(&[3, 2, 1, 4, 0]));
        assert_eq!(sorted(&photos, captured, true), ids(&[1, 3, 2, 4, 0]));
        assert_eq!(Sort::default().key, captured);
        assert!(!Sort::default().descending);
    }

    #[test]
    fn fractions_order_photos_of_the_same_second() {
        let mut photos = named(&["a.cr3", "b.cr3", "c.cr3", "d.cr3", "e.cr3"]);
        let times = [
            (200, Some(900_000_000)),
            (200, Some(30_000_000)),
            (200, None),
            (201, None),
            (200, Some(0)),
        ];
        for (photo, (seconds, nanos)) in photos.iter_mut().zip(times) {
            photo.captured = Some(seconds);
            photo.captured_nanos = nanos;
        }
        let captured = SortKey::Captured;
        // One without a fraction comes at the start of its second.
        assert_eq!(sorted(&photos, captured, false), ids(&[2, 4, 1, 0, 3]));
        assert_eq!(sorted(&photos, captured, true), ids(&[3, 0, 1, 4, 2]));
    }

    #[test]
    fn sorts_by_rating_with_rejected_below_unrated() {
        let photos = rated(&[
            Some(Rating::Stars(3)),
            None,
            Some(Rating::Rejected),
            Some(Rating::Stars(0)),
        ]);
        assert_eq!(sorted(&photos, SortKey::Rating, false), ids(&[2, 1, 3, 0]));
        assert_eq!(sorted(&photos, SortKey::Rating, true), ids(&[0, 1, 3, 2]));
    }

    #[test]
    fn sorts_by_size_and_modification_time() {
        let mut photos = named(&["a.cr3", "b.cr3", "c.cr3"]);
        for (photo, (size, seconds)) in photos.iter_mut().zip([(30, 2), (10, 3), (20, 1)]) {
            photo.size = size;
            photo.modified = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
        }
        assert_eq!(sorted(&photos, SortKey::Size, false), ids(&[1, 2, 0]));
        assert_eq!(sorted(&photos, SortKey::Modified, true), ids(&[1, 0, 2]));
    }

    #[test]
    fn rating_filters_treat_rejected_as_neither_rated_nor_unrated() {
        let photos = rated(&[
            None,
            Some(Rating::Stars(0)),
            Some(Rating::Stars(2)),
            Some(Rating::Stars(4)),
            Some(Rating::Rejected),
        ]);
        let matching = |rating| filtered(&photos, by_rating(rating));
        assert_eq!(matching(RatingFilter::Any), ids(&[0, 1, 2, 3, 4]));
        assert_eq!(matching(RatingFilter::Unrated), ids(&[0, 1]));
        assert_eq!(matching(RatingFilter::Exactly(0)), ids(&[0, 1]));
        assert_eq!(matching(RatingFilter::Exactly(2)), ids(&[2]));
        assert_eq!(matching(RatingFilter::AtLeast(1)), ids(&[2, 3]));
        assert_eq!(matching(RatingFilter::AtLeast(0)), ids(&[0, 1, 2, 3]));

        let reject = |reject| {
            let filter = Filter {
                reject,
                ..Filter::default()
            };
            filtered(&photos, filter)
        };
        assert_eq!(reject(RejectFilter::Hide), ids(&[0, 1, 2, 3]));
        assert_eq!(reject(RejectFilter::Only), ids(&[4]));
    }

    #[test]
    fn filters_by_label_kind_and_edits_together() {
        let mut photos = named(&["a.cr3", "b.jpg", "c.cr3", "d.cr3"]);
        photos[0].xmp.label = Some(Label::Red);
        photos[1].xmp.label = Some(Label::Other("To print".into()));
        photos[2].xmp.label = Some(Label::Purple);
        photos[1].kind = FileKind::Jpeg;
        photos[2].xmp.develop = Some(Develop::default());

        let labels = |names: &[&str]| Filter {
            labels: names.iter().map(|n| n.to_string()).collect(),
            ..Filter::default()
        };
        assert_eq!(
            filtered(&photos, labels(&["Red", "To print"])),
            ids(&[0, 1])
        );
        assert_eq!(filtered(&photos, labels(&["Purple"])), ids(&[2]));
        assert_eq!(
            filtered(&photos, labels(&["Yellow", "Green", "Blue"])),
            ids(&[])
        );

        let jpegs = Filter {
            kinds: BTreeSet::from([FileKind::Jpeg]),
            ..Filter::default()
        };
        assert_eq!(filtered(&photos, jpegs), ids(&[1]));

        let edited = |edited| Filter {
            edited: Some(edited),
            ..Filter::default()
        };
        assert_eq!(filtered(&photos, edited(true)), ids(&[2]));
        assert_eq!(filtered(&photos, edited(false)), ids(&[0, 1, 3]));

        let both = Filter {
            edited: Some(false),
            ..labels(&["Red", "Purple"])
        };
        assert_eq!(filtered(&photos, both), ids(&[0]));
    }

    #[test]
    fn held_photos_stay_in_their_place_whatever_their_rating_is_now() {
        let photos = rated(&[
            Some(Rating::Stars(5)),
            Some(Rating::Rejected),
            Some(Rating::Stars(5)),
            None,
        ]);
        let before = Photo {
            xmp: XmpData::default(),
            ..photos[1].clone()
        };
        let held = HashMap::from([(PhotoId(1), before)]);
        let filter = by_rating(RatingFilter::AtLeast(5));
        let sort = Sort {
            key: SortKey::Name,
            descending: false,
        };
        assert_eq!(visible(&photos, &filter, sort, &held), ids(&[0, 1, 2]));

        // Rejected sorts before unrated, but this one was unrated before.
        let sort = Sort {
            key: SortKey::Rating,
            descending: false,
        };
        let all = Filter::default();
        assert_eq!(visible(&photos, &all, sort, &held), ids(&[1, 3, 0, 2]));
        let descending = Sort {
            descending: true,
            ..sort
        };
        assert_eq!(
            visible(&photos, &all, descending, &HashMap::new()),
            ids(&[0, 2, 3, 1])
        );
        assert_eq!(
            visible(&photos, &all, descending, &held),
            ids(&[0, 2, 1, 3])
        );
    }
}
