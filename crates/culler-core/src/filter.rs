//! What the photos can be filtered by, and how many there are of each kind.
//!
//! A photo has some values in each [`Section`]: one label or none, one or more
//! file types, and so on. The filter holds the values that are checked. For
//! something new to filter by, add a section, its values, and what a photo has
//! of them to `each_value`; matching, counting and listing follow.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use culler_xmp::{Label, Rating};

use crate::view::{natural_key, rating};
use crate::{FileKind, Photo};

const SECONDS_PER_DAY: i64 = 86_400;

/// In the order of the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    Labels,
    Ratings,
    FileType,
    Edits,
    DateCreated,
    DateModified,
    Orientation,
    AspectRatio,
    Camera,
    Lens,
    Iso,
}

impl Section {
    pub const ALL: [Self; 11] = [
        Self::Labels,
        Self::Ratings,
        Self::FileType,
        Self::Edits,
        Self::DateCreated,
        Self::DateModified,
        Self::Orientation,
        Self::AspectRatio,
        Self::Camera,
        Self::Lens,
        Self::Iso,
    ];

    /// Also what the settings call it.
    pub fn title(self) -> &'static str {
        match self {
            Self::Labels => "Labels",
            Self::Ratings => "Ratings",
            Self::FileType => "File type",
            Self::Edits => "Edits",
            Self::DateCreated => "Date created",
            Self::DateModified => "Date modified",
            Self::Orientation => "Orientation",
            Self::AspectRatio => "Aspect ratio",
            Self::Camera => "Camera",
            Self::Lens => "Lens",
            Self::Iso => "ISO",
        }
    }
}

/// Something that photos have in common. The same value can mean different
/// things in different sections.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Value {
    Label(Label),
    /// At least one.
    Stars(u8),
    AllRaw,
    /// By the extension: `CR3`, `JPEG`.
    Type(String),
    Edited,
    NotEdited,
    /// Days since the start of 1970.
    Day(i64),
    Landscape,
    Portrait,
    Square,
    /// The long side to the short side.
    Ratio(u8, u8),
    OtherRatio,
    Name(Name),
    Iso(u32),
    /// The photo has none, or it is not known.
    Missing,
    // After `Missing`, because it is listed after "No rating".
    Rejected,
}

/// The name of a camera or lens. Case does not count, because the same camera
/// is spelled `NIKON` in its JPEG files and `Nikon` in its RAW files.
#[derive(Debug, Clone)]
pub struct Name(pub String);

impl Name {
    fn folded(&self) -> impl Iterator<Item = u8> {
        self.0.bytes().map(|byte| byte.to_ascii_lowercase())
    }
}

impl Ord for Name {
    fn cmp(&self, other: &Self) -> Ordering {
        self.folded().cmp(other.folded())
    }
}

impl PartialOrd for Name {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Name {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Name {}

/// What the filter has to know about a photo besides what [`Photo`] says.
#[derive(Debug, Clone, Default)]
pub struct Facts<'a> {
    /// `None` until the photo has been read.
    pub read: Option<ReadFacts<'a>>,
}

/// What a photo says about itself. All of it can be missing.
#[derive(Debug, Clone, Default)]
pub struct ReadFacts<'a> {
    /// As shown, after rotation and crop. (0, 0) if unknown.
    pub size: (u32, u32),
    pub camera: &'a str,
    pub lens: &'a str,
    pub iso: Option<f32>,
}

/// The checked values of each section. The default filters nothing out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Filter {
    /// No set in it is empty.
    checked: BTreeMap<Section, BTreeSet<Value>>,
}

impl Filter {
    /// Whether anything is checked.
    pub fn is_on(&self) -> bool {
        !self.checked.is_empty()
    }

    pub fn is_checked(&self, section: Section, value: &Value) -> bool {
        let checked = self.checked.get(&section);
        checked.is_some_and(|checked| checked.contains(value))
    }

    /// Checks `value`, or takes the check back.
    pub fn toggle(&mut self, section: Section, value: Value) {
        let checked = self.checked.entry(section).or_default();
        if !checked.remove(&value) {
            checked.insert(value);
        } else if checked.is_empty() {
            self.checked.remove(&section);
        }
    }

    /// The checked values of `section`, in the order of the menu.
    pub fn checked(&self, section: Section) -> Vec<&Value> {
        let mut checked: Vec<_> = self.checked.get(&section).into_iter().flatten().collect();
        checked.sort_by(|a, b| menu_order(a, b));
        checked
    }

    /// Whether the photo has a checked value in every section with checks. One
    /// that is not read yet does not pass a check that depends on it.
    pub fn matches(&self, photo: &Photo, facts: &Facts) -> bool {
        self.checked.iter().all(|(&section, checked)| {
            let mut has_one = false;
            each_value(section, photo, facts, |value| {
                has_one |= checked.contains(&value);
            });
            has_one
        })
    }
}

/// What can be checked in one section.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Options {
    /// Each value with its number of photos, in the order of the menu.
    pub values: Vec<(Value, usize)>,
    /// How many photos have to be read before they can be counted here.
    pub unread: usize,
}

impl Options {
    /// Takes over the counts of `now`. What is listed stays listed, also when no
    /// photo is left, and new values are added only if `may_add`. False if some
    /// are still to be added.
    pub fn follow(&mut self, now: &Self, may_add: bool) -> bool {
        self.unread = now.unread;
        let counts = now.values.iter().map(|(value, count)| (value, *count));
        let mut counts: BTreeMap<_, _> = counts.collect();
        for (value, count) in &mut self.values {
            *count = counts.remove(value).unwrap_or(0);
        }
        if counts.is_empty() || !may_add {
            return counts.is_empty();
        }
        let added = counts
            .into_iter()
            .map(|(value, count)| (value.clone(), count));
        self.values.extend(added);
        self.values.sort_by(|(a, _), (b, _)| menu_order(a, b));
        true
    }
}

/// Counts the photos of a folder.
#[derive(Debug, Default)]
pub struct Tally {
    counts: BTreeMap<Section, (BTreeMap<Value, usize>, usize)>,
}

impl Tally {
    pub fn add(&mut self, photo: &Photo, facts: &Facts) {
        for section in Section::ALL {
            let (counts, unread) = self.counts.entry(section).or_default();
            let is_known = each_value(section, photo, facts, |value| {
                *counts.entry(value).or_default() += 1;
            });
            *unread += usize::from(!is_known);
        }
    }

    /// The options of every section: the values that occur, and those that are
    /// checked in `filter` even if none is left.
    pub fn options(self, filter: &Filter) -> BTreeMap<Section, Options> {
        let mut counts = self.counts;
        for (&section, checked) in &filter.checked {
            let (counts, _) = counts.entry(section).or_default();
            for value in checked {
                if !counts.contains_key(value) {
                    counts.insert(value.clone(), 0);
                }
            }
        }
        let options = counts.into_iter().map(|(section, (counts, unread))| {
            let mut values: Vec<_> = counts.into_iter().collect();
            values.sort_by(|(a, _), (b, _)| menu_order(a, b));
            (section, Options { values, unread })
        });
        options.collect()
    }
}

/// Calls `visit` with each value that `photo` has in `section`, once. False if
/// they are not known until the photo is read.
fn each_value(
    section: Section,
    photo: &Photo,
    facts: &Facts,
    mut visit: impl FnMut(Value),
) -> bool {
    match section {
        Section::Labels => {
            let label = photo.xmp.label.clone();
            visit(label.map_or(Value::Missing, Value::Label));
        }
        Section::Ratings => visit(match rating(photo) {
            Rating::Rejected => Value::Rejected,
            Rating::Stars(0) => Value::Missing,
            Rating::Stars(stars) => Value::Stars(stars),
        }),
        Section::FileType => {
            if photo.kind == FileKind::Raw {
                visit(Value::AllRaw);
            }
            let paths = std::iter::once(&photo.primary).chain(&photo.paired);
            let mut types: Vec<_> = paths.map(|path| type_name(path)).collect();
            types.sort_unstable();
            types.dedup();
            types.into_iter().map(Value::Type).for_each(visit);
        }
        Section::Edits => visit(match photo.xmp.develop {
            Some(_) => Value::Edited,
            None => Value::NotEdited,
        }),
        Section::DateModified => visit(Value::Day(photo.modified_day)),
        Section::DateCreated
        | Section::Orientation
        | Section::AspectRatio
        | Section::Camera
        | Section::Lens
        | Section::Iso => {
            let Some(read) = &facts.read else {
                return false;
            };
            visit(read_value(section, photo, read).unwrap_or(Value::Missing));
        }
    }
    true
}

/// The value in a section that depends on what the photo says about itself.
fn read_value(section: Section, photo: &Photo, read: &ReadFacts) -> Option<Value> {
    let name = |text: &str| (!text.is_empty()).then(|| Value::Name(Name(text.to_owned())));
    match section {
        Section::DateCreated => {
            // The clock of the camera, wherever it was.
            let day = photo.captured?.div_euclid(SECONDS_PER_DAY);
            Some(Value::Day(day))
        }
        Section::Orientation => Some(match aspect_ratio(read.size)? {
            Value::Ratio(1, 1) => Value::Square,
            _ if read.size.0 > read.size.1 => Value::Landscape,
            _ => Value::Portrait,
        }),
        Section::AspectRatio => aspect_ratio(read.size),
        Section::Camera => name(read.camera),
        Section::Lens => name(read.lens),
        Section::Iso => read.iso.map(|iso| Value::Iso(iso.round() as u32)),
        _ => None,
    }
}

/// Those of cameras, screens and paper.
const RATIOS: [(u8, u8); 8] = [
    (1, 1),
    (5, 4),
    (4, 3),
    (7, 5),
    (3, 2),
    (16, 10),
    (16, 9),
    (2, 1),
];

/// `None` if the size is not known.
fn aspect_ratio((width, height): (u32, u32)) -> Option<Value> {
    /// Sensors and crops are a few pixels off.
    const TOLERANCE: f32 = 0.01;
    let (long, short) = (width.max(height), width.min(height));
    if short == 0 {
        return None;
    }
    let ratio = long as f32 / short as f32;
    let near = RATIOS.into_iter().find(|&(long, short)| {
        let common = f32::from(long) / f32::from(short);
        (ratio / common - 1.0).abs() < TOLERANCE
    });
    Some(near.map_or(Value::OtherRatio, |(long, short)| Value::Ratio(long, short)))
}

/// The extension, or for those that mean the same, the usual one.
fn type_name(path: &Path) -> String {
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    let extension = extension.to_ascii_uppercase();
    let usual = match extension.as_str() {
        "JPG" | "JPE" => "JPEG",
        "TIF" => "TIFF",
        "HEIF" | "HIF" => "HEIC",
        "WEBP" => "WebP",
        _ => return extension,
    };
    usual.to_owned()
}

/// How the values of one section are listed.
fn menu_order(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Stars(a), Value::Stars(b)) => b.cmp(a),
        (Value::Day(a), Value::Day(b)) => b.cmp(a),
        (Value::Ratio(a_long, a_short), Value::Ratio(b_long, b_short)) => {
            let product = |long: u8, short: u8| u16::from(long) * u16::from(short);
            product(*a_long, *b_short).cmp(&product(*b_long, *a_short))
        }
        (Value::Name(a), Value::Name(b)) => {
            let key = |name: &Name| natural_key(&name.0.to_lowercase());
            key(a).cmp(&key(b)).then_with(|| a.cmp(b))
        }
        _ => a.cmp(b),
    }
}

#[cfg(test)]
mod tests {
    use culler_xmp::Develop;

    use super::*;
    use crate::view::tests::photo;

    const DAY: i64 = SECONDS_PER_DAY;

    fn rated(ratings: &[Option<Rating>]) -> Vec<Photo> {
        let numbered = (0..).zip(ratings);
        let photos = numbered.map(|(id, &rating)| {
            let mut photo = photo(id, &format!("{id}.cr3"));
            photo.xmp.rating = rating;
            photo
        });
        photos.collect()
    }

    fn filter(checks: &[(Section, Value)]) -> Filter {
        let mut filter = Filter::default();
        for (section, value) in checks {
            filter.toggle(*section, value.clone());
        }
        filter
    }

    /// The numbers of the photos that match.
    fn matching(photos: &[Photo], filter: &Filter) -> Vec<u32> {
        let read = Facts {
            read: Some(ReadFacts::default()),
        };
        let matches = photos.iter().filter(|photo| filter.matches(photo, &read));
        matches.map(|photo| photo.id.0).collect()
    }

    fn options(photos: &[(Photo, Facts)], filter: &Filter, section: Section) -> Options {
        let mut tally = Tally::default();
        for (photo, facts) in photos {
            tally.add(photo, facts);
        }
        tally.options(filter)[&section].clone()
    }

    fn unread(photos: Vec<Photo>) -> Vec<(Photo, Facts<'static>)> {
        let facts = Facts::default;
        photos.into_iter().map(|photo| (photo, facts())).collect()
    }

    fn read(facts: Vec<ReadFacts>) -> Vec<(Photo, Facts)> {
        let photos = (0..).zip(facts).map(|(id, facts)| {
            let facts = Facts { read: Some(facts) };
            (photo(id, &format!("{id}.jpg")), facts)
        });
        photos.collect()
    }

    fn name(text: &str) -> Value {
        Value::Name(Name(text.into()))
    }

    #[test]
    fn any_combination_of_ratings_can_be_checked() {
        use Section::Ratings;
        let photos = rated(&[
            None,
            Some(Rating::Stars(0)),
            Some(Rating::Stars(3)),
            Some(Rating::Stars(4)),
            Some(Rating::Stars(5)),
            Some(Rating::Rejected),
        ]);
        let shown = |values: &[Value]| {
            let checks: Vec<_> = values.iter().map(|v| (Ratings, v.clone())).collect();
            matching(&photos, &filter(&checks))
        };
        assert_eq!(shown(&[]), [0, 1, 2, 3, 4, 5]);
        assert_eq!(shown(&[Value::Stars(3), Value::Stars(5)]), [2, 4]);
        assert_eq!(shown(&[Value::Missing]), [0, 1]);
        assert_eq!(shown(&[Value::Rejected]), [5]);
        assert_eq!(shown(&[Value::Missing, Value::Rejected]), [0, 1, 5]);

        let listed = options(&unread(photos), &Filter::default(), Ratings);
        let expected = [
            (Value::Stars(5), 1),
            (Value::Stars(4), 1),
            (Value::Stars(3), 1),
            (Value::Missing, 2),
            (Value::Rejected, 1),
        ];
        assert_eq!(listed.values, expected);
        assert_eq!(listed.unread, 0);
    }

    #[test]
    fn a_check_can_be_taken_back() {
        let mut filter = Filter::default();
        filter.toggle(Section::Ratings, Value::Stars(1));
        filter.toggle(Section::Ratings, Value::Stars(4));
        assert!(filter.is_on() && filter.is_checked(Section::Ratings, &Value::Stars(4)));
        assert!(!filter.is_checked(Section::Iso, &Value::Stars(4)));
        let checked = filter.checked(Section::Ratings);
        assert_eq!(checked, [&Value::Stars(4), &Value::Stars(1)]);
        filter.toggle(Section::Ratings, Value::Stars(4));
        filter.toggle(Section::Ratings, Value::Stars(1));
        assert!(!filter.is_on());
        assert_eq!(filter, Filter::default());
    }

    #[test]
    fn sections_narrow_each_other() {
        let mut photos = rated(&[
            Some(Rating::Stars(3)),
            Some(Rating::Stars(3)),
            Some(Rating::Stars(1)),
            Some(Rating::Stars(3)),
        ]);
        photos[0].xmp.label = Some(Label::Red);
        photos[1].xmp.label = Some(Label::Other("To print".into()));
        photos[2].xmp.label = Some(Label::Red);
        photos[0].xmp.develop = Some(Develop::default());
        let red = (Section::Labels, Value::Label(Label::Red));
        let other = Value::Label(Label::Other("To print".into()));
        let three = (Section::Ratings, Value::Stars(3));
        let shown = |checks: &[_]| matching(&photos, &filter(checks));
        assert_eq!(shown(std::slice::from_ref(&red)), [0, 2]);
        assert_eq!(shown(&[red.clone(), three.clone()]), [0]);
        let labels = (Section::Labels, other.clone());
        assert_eq!(shown(&[red.clone(), labels, three.clone()]), [0, 1]);
        assert_eq!(shown(&[three, (Section::Labels, Value::Missing)]), [3]);
        assert_eq!(shown(&[(Section::Edits, Value::Edited)]), [0]);
        assert_eq!(shown(&[red, (Section::Edits, Value::NotEdited)]), [2]);

        let photos = unread(photos);
        let listed = options(&photos, &Filter::default(), Section::Labels);
        let expected = [
            (Value::Label(Label::Red), 2),
            (other, 1),
            (Value::Missing, 1),
        ];
        assert_eq!(listed.values, expected);
        let listed = options(&photos, &Filter::default(), Section::Edits);
        assert_eq!(listed.values, [(Value::Edited, 1), (Value::NotEdited, 3)]);
    }

    #[test]
    fn a_pair_counts_under_both_of_its_types() {
        let mut pair = photo(0, "a.CR3");
        // Two files of one type are still one photo of it.
        pair.paired = ["a.jpg", "a.jpeg"].map(Into::into).into();
        let mut jpeg = photo(1, "b.JPG");
        jpeg.kind = FileKind::Jpeg;
        let mut tiff = photo(2, "c.tif");
        tiff.kind = FileKind::Tiff;
        let photos = vec![pair, jpeg, tiff, photo(3, "d.nef")];

        let kind = |name: &str| Value::Type(name.into());
        let shown = |values: &[Value]| {
            let checks = values.iter().map(|v| (Section::FileType, v.clone()));
            matching(&photos, &filter(&checks.collect::<Vec<_>>()))
        };
        assert_eq!(shown(&[Value::AllRaw]), [0, 3]);
        assert_eq!(shown(&[kind("NEF")]), [3]);
        assert_eq!(shown(&[kind("JPEG")]), [0, 1]);
        assert_eq!(shown(&[kind("NEF"), kind("TIFF")]), [2, 3]);
        let listed = options(&unread(photos), &Filter::default(), Section::FileType);
        let expected = [
            (Value::AllRaw, 2),
            (kind("CR3"), 1),
            (kind("JPEG"), 2),
            (kind("NEF"), 1),
            (kind("TIFF"), 1),
        ];
        assert_eq!(listed.values, expected);
    }

    #[test]
    fn days_are_listed_newest_first() {
        let mut photos = read(vec![ReadFacts::default(); 4]);
        let captured = [Some(20 * DAY), Some(21 * DAY - 1), Some(-1), None];
        for ((photo, _), captured) in photos.iter_mut().zip(captured) {
            photo.captured = captured;
            photo.modified_day = captured.map_or(30, |seconds| seconds / DAY);
        }
        let none = Filter::default();
        let created = options(&photos, &none, Section::DateCreated);
        let expected = [
            (Value::Day(20), 2),
            (Value::Day(-1), 1),
            (Value::Missing, 1),
        ];
        assert_eq!(created.values, expected);
        let modified = options(&photos, &none, Section::DateModified);
        let expected = [(Value::Day(30), 1), (Value::Day(20), 2), (Value::Day(0), 1)];
        assert_eq!(modified.values, expected);
    }

    #[test]
    fn shapes_are_told_apart_with_room_for_rounding() {
        let sizes = [
            (6000, 4000),
            (4000, 6001),
            (4032, 3024),
            (1080, 1920),
            (3999, 4000),
            (5000, 1000),
            (2000, 2500),
            (0, 0),
        ];
        let facts = sizes.map(|size| ReadFacts {
            size,
            ..ReadFacts::default()
        });
        let photos = read(facts.into());
        let none = Filter::default();
        let orientation = options(&photos, &none, Section::Orientation);
        let expected = [
            (Value::Landscape, 3),
            (Value::Portrait, 3),
            (Value::Square, 1),
            (Value::Missing, 1),
        ];
        assert_eq!(orientation.values, expected);
        let ratio = options(&photos, &none, Section::AspectRatio);
        let expected = [
            (Value::Ratio(1, 1), 1),
            (Value::Ratio(5, 4), 1),
            (Value::Ratio(4, 3), 1),
            (Value::Ratio(3, 2), 2),
            (Value::Ratio(16, 9), 1),
            (Value::OtherRatio, 1),
            (Value::Missing, 1),
        ];
        assert_eq!(ratio.values, expected);
    }

    #[test]
    fn cameras_lenses_and_iso_values_are_listed_once() {
        let facts = |camera, lens, iso| ReadFacts {
            camera,
            lens,
            iso,
            ..ReadFacts::default()
        };
        let photos = read(vec![
            facts("Nikon Z 9", "RF100mm", Some(1600.0)),
            facts("NIKON Z 9", "RF24mm", Some(200.0)),
            facts("Canon EOS R5", "RF24mm", Some(1600.0)),
            facts("", "", None),
        ]);
        let none = Filter::default();
        let camera = options(&photos, &none, Section::Camera);
        let expected = [
            (name("Canon EOS R5"), 1),
            (name("Nikon Z 9"), 2),
            (Value::Missing, 1),
        ];
        assert_eq!(camera.values, expected);
        let lens = options(&photos, &none, Section::Lens);
        let expected = [
            (name("RF24mm"), 2),
            (name("RF100mm"), 1),
            (Value::Missing, 1),
        ];
        assert_eq!(lens.values, expected);
        let iso = options(&photos, &none, Section::Iso);
        let expected = [
            (Value::Iso(200), 1),
            (Value::Iso(1600), 2),
            (Value::Missing, 1),
        ];
        assert_eq!(iso.values, expected);
    }

    #[test]
    fn a_photo_that_is_not_read_matches_nothing_that_needs_it() {
        let photos = unread(rated(&[Some(Rating::Stars(3)), None]));
        let needs_reading = [
            Section::DateCreated,
            Section::Orientation,
            Section::AspectRatio,
            Section::Camera,
            Section::Lens,
            Section::Iso,
        ];
        for section in Section::ALL {
            let options = options(&photos, &Filter::default(), section);
            let is_needed = needs_reading.contains(&section);
            assert_eq!(options.unread, if is_needed { 2 } else { 0 }, "{section:?}");
            assert_eq!(options.values.is_empty(), is_needed, "{section:?}");
            if is_needed {
                let filter = filter(&[(section, Value::Missing)]);
                assert!(!filter.matches(&photos[0].0, &photos[0].1));
            }
        }
        let three = filter(&[(Section::Ratings, Value::Stars(3))]);
        assert!(three.matches(&photos[0].0, &photos[0].1));
    }

    #[test]
    fn a_checked_option_stays_listed_without_photos() {
        let photos = unread(rated(&[Some(Rating::Stars(3))]));
        let checked = filter(&[
            (Section::Ratings, Value::Stars(5)),
            (Section::Ratings, Value::Stars(3)),
        ]);
        let listed = options(&photos, &checked, Section::Ratings);
        assert_eq!(listed.values, [(Value::Stars(5), 0), (Value::Stars(3), 1)]);
        // Also when there is no photo at all.
        let listed = options(&[], &checked, Section::Ratings);
        assert_eq!(listed.values, [(Value::Stars(5), 0), (Value::Stars(3), 0)]);
    }

    #[test]
    fn an_open_menu_keeps_its_rows() {
        let iso = |values: &[(u32, usize)], unread| Options {
            values: values.iter().map(|&(v, n)| (Value::Iso(v), n)).collect(),
            unread,
        };
        let mut listed = Options::default();
        assert!(listed.follow(&iso(&[(200, 1), (800, 2)], 5), true));
        assert_eq!(listed, iso(&[(200, 1), (800, 2)], 5));
        let now = iso(&[(100, 4), (400, 3), (800, 1)], 2);
        assert!(!listed.follow(&now, false));
        assert_eq!(listed, iso(&[(200, 0), (800, 1)], 2));
        assert!(listed.follow(&now, true));
        let all = iso(&[(100, 4), (200, 0), (400, 3), (800, 1)], 2);
        assert_eq!(listed, all);
        assert!(listed.follow(&now, false), "nothing is left to add");
    }
}
