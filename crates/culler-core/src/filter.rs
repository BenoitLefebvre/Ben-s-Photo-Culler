//! What the photos can be filtered by, and how many there are of each kind.
//!
//! A photo has some values in each [`Section`]: one label or none, one or more
//! file types, and so on. The filter holds the values that are checked. For
//! something new to filter by, add a section, its values, and what a photo has
//! of them to `each_value`; matching, counting and listing follow.
//!
//! Counting is done again after every rating, for thousands of photos that can
//! have many keywords each, so it should not do anything slow for each of them.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use culler_xmp::{Label, Rating};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::view::{natural_key, rating};
use crate::{Aperture, FileKind, Focal, Photo, Shutter};

const SECONDS_PER_DAY: i64 = 86_400;

/// In the order in which they are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    Labels,
    Ratings,
    FileType,
    Edits,
    Sharpness,
    ColorMode,
    Keywords,
    Copyright,
    DateCreated,
    DateModified,
    Orientation,
    AspectRatio,
    Camera,
    Lens,
    Iso,
    Aperture,
    Shutter,
    Focal,
}

impl Section {
    pub const ALL: [Self; 18] = [
        Self::Labels,
        Self::Ratings,
        Self::FileType,
        Self::Edits,
        Self::Sharpness,
        Self::ColorMode,
        Self::Keywords,
        Self::Copyright,
        Self::DateCreated,
        Self::DateModified,
        Self::Orientation,
        Self::AspectRatio,
        Self::Camera,
        Self::Lens,
        Self::Iso,
        Self::Aperture,
        Self::Shutter,
        Self::Focal,
    ];

    /// Also what the settings call it.
    pub fn title(self) -> &'static str {
        match self {
            Self::Labels => "Labels",
            Self::Ratings => "Ratings",
            Self::FileType => "File type",
            Self::Edits => "Edits",
            Self::Sharpness => "Sharpness",
            Self::ColorMode => "Color mode",
            Self::Keywords => "Keywords",
            Self::Copyright => "Copyright",
            Self::DateCreated => "Date created",
            Self::DateModified => "Date modified",
            Self::Orientation => "Orientation",
            Self::AspectRatio => "Aspect ratio",
            Self::Camera => "Camera",
            Self::Lens => "Lens",
            Self::Iso => "ISO",
            Self::Aperture => "Aperture",
            Self::Shutter => "Shutter speed",
            Self::Focal => "Focal length",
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
    Sharpness(Sharpness),
    /// Days since the start of 1970.
    Day(i64),
    Landscape,
    Portrait,
    Square,
    /// The long side to the short side.
    Ratio(u8, u8),
    OtherRatio,
    Color(ColorMode),
    Name(Name),
    Iso(u32),
    Aperture(Aperture),
    Shutter(Shutter),
    /// One of [`FOCAL_RANGES`], in millimeters. Both ends belong to it.
    FocalRange(u32, u32),
    /// In whole millimeters.
    Focal(u32),
    /// The photo has none, or it is not known.
    Missing,
    /// The photo may have some, but that cannot be read.
    Unknown,
    // After `Missing`, because it is listed after "No rating".
    Rejected,
}

/// How the colors of a file are stored. In the order in which they are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ColorMode {
    Rgb,
    Grayscale,
    Cmyk,
    Lab,
    Indexed,
    Other,
}

/// How sharp a photo is where the camera focused. In the order in which they are
/// listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sharpness {
    Sharp,
    Blurred,
    /// In between, or the photo does not tell.
    NotSure,
}

/// The name of a camera or lens, a keyword or a copyright notice. Case does not
/// count, because the same camera is spelled `NIKON` in its JPEG files and
/// `Nikon` in its RAW files. Nor does the form in which accents are stored.
#[derive(Debug, Clone)]
pub struct Name {
    text: String,
    /// The same for all spellings.
    folded: String,
    /// Where it belongs in a list: numbers by value, accents beside their letter.
    order: Vec<u8>,
}

impl Name {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            folded: fold(&text),
            order: natural_key(&plain(&text)),
            text,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether `text` occurs in it, without regard to case and accents.
    pub fn contains(&self, text: &str) -> bool {
        text.is_empty() || plain(&self.text).contains(&plain(text))
    }
}

fn fold(text: &str) -> String {
    text.nfc().flat_map(char::to_lowercase).collect()
}

/// `text` without capitals and accents.
fn plain(text: &str) -> String {
    let letters = text.nfd().filter(|letter| !is_combining_mark(*letter));
    letters.flat_map(char::to_lowercase).collect()
}

impl Ord for Name {
    fn cmp(&self, other: &Self) -> Ordering {
        self.folded.cmp(&other.folded)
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
    /// `None` until it has been measured.
    pub sharpness: Option<Sharpness>,
}

/// What a photo says about itself. All of it can be missing.
#[derive(Debug, Clone, Default)]
pub struct ReadFacts<'a> {
    /// As shown, after rotation and crop. (0, 0) if unknown.
    pub size: (u32, u32),
    pub camera: &'a str,
    pub lens: &'a str,
    pub iso: Option<f32>,
    pub aperture: Option<Aperture>,
    pub shutter: Option<Shutter>,
    pub focal: Option<Focal>,
    pub color_mode: Option<ColorMode>,
    /// In any order and spelling, with repeats.
    pub keywords: &'a [String],
    pub copyright: &'a str,
    pub sidecar: Sidecar,
}

/// Whether it is known what the sidecar says. It may have other keywords and
/// another copyright notice than the file, and another rotation and crop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sidecar {
    /// Also if there is none.
    #[default]
    Known,
    /// It has not been read yet.
    Awaited,
    /// It cannot be read.
    Unreadable,
}

/// The checked values of each section. The default filters nothing out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Filter {
    /// No set in it is empty.
    checked: BTreeMap<Section, BTreeSet<Value>>,
    /// A photo needs every checked keyword, not just one of them. Having no
    /// keywords is not a keyword, so if that is checked, such photos pass too.
    pub all_keywords: bool,
}

impl Filter {
    /// Whether anything is checked.
    pub fn is_on(&self) -> bool {
        !self.checked.is_empty()
    }

    /// How many values are checked.
    pub fn count(&self) -> usize {
        self.checked.values().map(BTreeSet::len).sum()
    }

    /// Takes back all checks of `section`.
    pub fn clear(&mut self, section: Section) {
        self.checked.remove(&section);
        if section == Section::Keywords {
            self.all_keywords = false;
        }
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

    /// The checked values of `section`, in the order of the list.
    pub fn checked(&self, section: Section) -> Vec<&Value> {
        let mut checked: Vec<_> = self.checked.get(&section).into_iter().flatten().collect();
        checked.sort_by(|a, b| menu_order(a, b));
        checked
    }

    /// How many of the checked values a photo needs that has any.
    fn needed(&self, section: Section) -> usize {
        match section {
            Section::Keywords if self.all_keywords => {
                let is_name = |value: &&&Value| matches!(value, Value::Name(_));
                self.checked(section).iter().filter(is_name).count()
            }
            _ => 1,
        }
    }
}

/// What can be checked in one section.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Options {
    /// Each value with its number of photos, in the order of the list.
    pub values: Vec<(Value, usize)>,
    /// How many photos have to be read before they can be counted here.
    pub unread: usize,
}

impl Options {
    /// Takes over the counts of `now`, but lists the same values as before, also
    /// those without photos. False if there are others now.
    pub fn recount(&mut self, now: &Self) -> bool {
        self.unread = now.unread;
        let counts = now.values.iter().map(|(value, count)| (value, *count));
        let mut counts: BTreeMap<_, _> = counts.collect();
        for (value, count) in &mut self.values {
            *count = counts.remove(value).unwrap_or(0);
        }
        counts.is_empty()
    }
}

/// Counts the photos of a folder, and finds those that pass the filter.
pub struct Tally<'a> {
    counts: BTreeMap<Section, Count<'a>>,
}

/// The photos of one section.
#[derive(Default)]
struct Count<'a> {
    values: BTreeMap<Value, Known>,
    names: Names<'a>,
    unread: usize,
    /// How many checked values a photo needs. `None` if any photo will do.
    needed: Option<usize>,
}

#[derive(Clone, Copy, Default)]
struct Known {
    photos: usize,
    is_checked: bool,
}

/// Names with their photos. Comparing names without regard to spelling is slow,
/// so each spelling is looked into only once.
#[derive(Default)]
struct Names<'a> {
    known: Vec<(Name, Known)>,
    /// Which of `known` a spelling belongs to.
    spellings: HashMap<&'a str, usize>,
    folded: HashMap<String, usize>,
}

impl<'a> Names<'a> {
    fn place_of(&mut self, text: &'a str) -> usize {
        if let Some(&place) = self.spellings.get(text) {
            return place;
        }
        let place = self.add(Name::new(text));
        self.spellings.insert(text, place);
        place
    }

    fn add(&mut self, name: Name) -> usize {
        let next = self.known.len();
        let place = *self.folded.entry(name.folded.clone()).or_insert(next);
        if place == next {
            self.known.push((name, Known::default()));
        }
        place
    }
}

impl<'a> Tally<'a> {
    pub fn new(filter: &Filter) -> Self {
        let sections = Section::ALL.into_iter().map(|section| {
            let mut count = Count::default();
            let checked = filter.checked(section);
            count.needed = (!checked.is_empty()).then(|| filter.needed(section));
            if section == Section::Sharpness {
                // The same three everywhere, so that they can be checked before
                // the first photo is measured.
                let all = [Sharpness::Sharp, Sharpness::Blurred, Sharpness::NotSure];
                count.values = all
                    .map(|it| (Value::Sharpness(it), Known::default()))
                    .into();
            }
            for value in checked {
                let known = match value {
                    Value::Name(name) => {
                        let place = count.names.add(name.clone());
                        &mut count.names.known[place].1
                    }
                    value => count.values.entry(value.clone()).or_default(),
                };
                known.is_checked = true;
            }
            (section, count)
        });
        Self {
            counts: sections.collect(),
        }
    }

    /// Whether the photo passes: it has a checked value in every section with
    /// checks. One that is not read yet does not pass a check that depends on it.
    pub fn add(&mut self, photo: &'a Photo, facts: &Facts<'a>) -> bool {
        let mut passes = true;
        for (&section, count) in &mut self.counts {
            let mut found = 0;
            let mut has_none = false;
            let mut places = Vec::new();
            let is_read = each_value(section, photo, facts, |value| {
                let known = match value {
                    Found::Name(text) => {
                        places.push(count.names.place_of(text));
                        return;
                    }
                    Found::Value(value) => {
                        has_none = matches!(value, Value::Missing | Value::Unknown);
                        count.values.entry(value).or_default()
                    }
                };
                known.photos += 1;
                found += usize::from(known.is_checked);
            });
            // Two spellings of one keyword are one keyword.
            places.sort_unstable();
            places.dedup();
            for place in places {
                let known = &mut count.names.known[place].1;
                known.photos += 1;
                found += usize::from(known.is_checked);
            }
            count.unread += usize::from(!is_read);
            passes &= count.needed.is_none_or(|needed| {
                // One without keywords is not asked for all of them.
                found > 0 && (has_none || found >= needed)
            });
        }
        passes
    }

    /// The options of every section: the values that occur, and those that are
    /// checked even if no photo is left.
    pub fn options(self) -> BTreeMap<Section, Options> {
        let options = self.counts.into_iter().map(|(section, count)| {
            let names = count.names.known.into_iter();
            let names = names.map(|(name, known)| (Value::Name(name), known.photos));
            let values = count.values.into_iter();
            let values = values.map(|(value, known)| (value, known.photos));
            let mut values: Vec<_> = names.chain(values).collect();
            values.sort_by(|(a, _), (b, _)| menu_order(a, b));
            let unread = count.unread;
            (section, Options { values, unread })
        });
        options.collect()
    }
}

/// What a photo has in a section.
enum Found<'a> {
    Value(Value),
    /// Becomes a [`Name`]. Can come again in another spelling.
    Name(&'a str),
}

/// Calls `visit` with each value that `photo` has in `section`. False if they
/// are not known until the photo is read.
fn each_value<'a>(
    section: Section,
    photo: &Photo,
    facts: &Facts<'a>,
    mut visit: impl FnMut(Found<'a>),
) -> bool {
    let mut one = |value: Option<Value>| visit(Found::Value(value.unwrap_or(Value::Missing)));
    match section {
        Section::Labels => one(photo.xmp.label.clone().map(Value::Label)),
        Section::Ratings => one(match rating(photo) {
            Rating::Rejected => Some(Value::Rejected),
            Rating::Stars(0) => None,
            Rating::Stars(stars) => Some(Value::Stars(stars)),
        }),
        Section::FileType => {
            if photo.kind == FileKind::Raw {
                one(Some(Value::AllRaw));
            }
            let paths = std::iter::once(&photo.primary).chain(&photo.paired);
            let mut types: Vec<_> = paths.map(|path| type_name(path)).collect();
            types.sort_unstable();
            types.dedup();
            types.into_iter().map(Value::Type).map(Some).for_each(one);
        }
        Section::DateModified => one(Some(Value::Day(photo.modified_day))),
        Section::Sharpness => match facts.sharpness {
            Some(sharpness) => one(Some(Value::Sharpness(sharpness))),
            None => return false,
        },
        Section::Edits
        | Section::ColorMode
        | Section::Keywords
        | Section::Copyright
        | Section::DateCreated
        | Section::Orientation
        | Section::AspectRatio
        | Section::Camera
        | Section::Lens
        | Section::Iso
        | Section::Aperture
        | Section::Shutter
        | Section::Focal => {
            let Some(read) = &facts.read else {
                return false;
            };
            let needs_sidecar = matches!(
                section,
                Section::Keywords
                    | Section::Copyright
                    | Section::Orientation
                    | Section::AspectRatio
                    | Section::Edits
            );
            if needs_sidecar && read.sidecar == Sidecar::Awaited {
                return false;
            }
            let name = |text: &'a str| match text {
                "" => Found::Value(Value::Missing),
                text => Found::Name(text),
            };
            match section {
                Section::Keywords | Section::Copyright if read.sidecar == Sidecar::Unreadable => {
                    one(Some(Value::Unknown));
                }
                Section::Keywords if read.keywords.is_empty() => visit(name("")),
                Section::Keywords => read.keywords.iter().map(|text| name(text)).for_each(visit),
                Section::Copyright => visit(name(read.copyright)),
                Section::Camera => visit(name(read.camera)),
                Section::Lens => visit(name(read.lens)),
                Section::Focal => {
                    let length = read.focal.map(Focal::whole).filter(|&length| length > 0);
                    if let Some(length) = length {
                        let is_in = |&&(from, to): &&(u32, u32)| (from..=to).contains(&length);
                        let range = FOCAL_RANGES.iter().find(is_in);
                        one(range.map(|&(from, to)| Value::FocalRange(from, to)));
                    }
                    one(length.map(Value::Focal));
                }
                _ => one(read_value(section, photo, read)),
            }
        }
    }
    true
}

/// The value in a section that depends on what the photo says about itself.
fn read_value(section: Section, photo: &Photo, read: &ReadFacts) -> Option<Value> {
    match section {
        Section::DateCreated => {
            // The clock of the camera, wherever it was.
            let day = photo.captured?.div_euclid(SECONDS_PER_DAY);
            Some(Value::Day(day))
        }
        Section::Edits => Some(match photo.xmp.develop {
            Some(_) => Value::Edited,
            None => Value::NotEdited,
        }),
        Section::Orientation => Some(match aspect_ratio(read.size)? {
            Value::Ratio(1, 1) => Value::Square,
            _ if read.size.0 > read.size.1 => Value::Landscape,
            _ => Value::Portrait,
        }),
        Section::AspectRatio => aspect_ratio(read.size),
        Section::ColorMode => read.color_mode.map(Value::Color),
        Section::Iso => read.iso.map(|iso| Value::Iso(iso.round() as u32)),
        Section::Aperture => read.aperture.map(Value::Aperture),
        Section::Shutter => read.shutter.map(Value::Shutter),
        _ => None,
    }
}

/// A zoom lens leaves dozens of lengths, so these can be checked at once. The
/// last one has no end.
const FOCAL_RANGES: [(u32, u32); 6] = [
    (0, 23),
    (24, 49),
    (50, 99),
    (100, 199),
    (200, 399),
    (400, u32::MAX),
];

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
        (Value::Name(a), Value::Name(b)) => a.order.cmp(&b.order).then_with(|| a.cmp(b)),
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

    fn passes(filter: &Filter, photo: &Photo, facts: &Facts) -> bool {
        Tally::new(filter).add(photo, facts)
    }

    /// The numbers of the photos that match.
    fn matching(photos: &[Photo], filter: &Filter) -> Vec<u32> {
        let read = Facts {
            read: Some(ReadFacts::default()),
            sharpness: None,
        };
        let matches = photos.iter().filter(|photo| passes(filter, photo, &read));
        matches.map(|photo| photo.id.0).collect()
    }

    fn options(photos: &[(Photo, Facts)], filter: &Filter, section: Section) -> Options {
        let mut tally = Tally::new(filter);
        for (photo, facts) in photos {
            tally.add(photo, facts);
        }
        tally.options()[&section].clone()
    }

    fn unread(photos: Vec<Photo>) -> Vec<(Photo, Facts<'static>)> {
        let facts = Facts::default;
        photos.into_iter().map(|photo| (photo, facts())).collect()
    }

    fn read(facts: Vec<ReadFacts>) -> Vec<(Photo, Facts)> {
        let photos = (0..).zip(facts).map(|(id, facts)| {
            let facts = Facts {
                read: Some(facts),
                sharpness: Some(Sharpness::NotSure),
            };
            (photo(id, &format!("{id}.jpg")), facts)
        });
        photos.collect()
    }

    fn name(text: &str) -> Value {
        Value::Name(Name::new(text))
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
    fn photos_wait_for_checks_of_their_sharpness_until_it_is_measured() {
        const SHARP: Value = Value::Sharpness(Sharpness::Sharp);
        const BLURRED: Value = Value::Sharpness(Sharpness::Blurred);
        const NOT_SURE: Value = Value::Sharpness(Sharpness::NotSure);
        let measured = [
            Some(Sharpness::Blurred),
            None,
            Some(Sharpness::NotSure),
            Some(Sharpness::Sharp),
            Some(Sharpness::Sharp),
        ];
        let photos: Vec<_> = rated(&[None; 5])
            .into_iter()
            .zip(measured)
            .map(|(photo, sharpness)| {
                let facts = Facts {
                    sharpness,
                    ..Facts::default()
                };
                (photo, facts)
            })
            .collect();
        let shown = |values: &[Value]| -> Vec<u32> {
            let checks = values.iter().map(|v| (Section::Sharpness, v.clone()));
            let filter = filter(&checks.collect::<Vec<_>>());
            let shown = photos
                .iter()
                .filter(|(photo, facts)| passes(&filter, photo, facts));
            shown.map(|(photo, _)| photo.id.0).collect()
        };
        assert_eq!(shown(&[]), [0, 1, 2, 3, 4]);
        assert_eq!(shown(&[BLURRED]), [0]);
        assert_eq!(shown(&[SHARP, NOT_SURE]), [2, 3, 4]);
        let listed = options(&photos, &Filter::default(), Section::Sharpness);
        assert_eq!(listed.values, [(SHARP, 2), (BLURRED, 1), (NOT_SURE, 1)]);
        assert_eq!(listed.unread, 1);
        // All answers can be checked before there is any.
        let listed = options(&photos[1..2], &Filter::default(), Section::Sharpness);
        assert_eq!(listed.values, [(SHARP, 0), (BLURRED, 0), (NOT_SURE, 0)]);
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
        let mut photos = photos;
        for (_, facts) in &mut photos {
            facts.read = Some(ReadFacts::default());
        }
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
    fn any_or_all_of_the_checked_keywords_are_needed() {
        let lists = [
            vec!["Dance".to_owned(), "First".to_owned()],
            vec!["dance".to_owned(), "DANCE".to_owned()],
            vec!["first".to_owned(), "Cake".to_owned()],
            vec![],
        ];
        let facts = lists.iter().map(|keywords| ReadFacts {
            keywords,
            ..ReadFacts::default()
        });
        let photos = read(facts.collect());
        let listed = options(&photos, &Filter::default(), Section::Keywords);
        let expected = [
            (name("Cake"), 1),
            (name("Dance"), 2),
            (name("First"), 2),
            (Value::Missing, 1),
        ];
        assert_eq!(listed.values, expected);

        let shown = |values: &[Value], all_keywords| {
            let checks = values.iter().map(|v| (Section::Keywords, v.clone()));
            let mut filter = filter(&checks.collect::<Vec<_>>());
            filter.all_keywords = all_keywords;
            let matches = photos
                .iter()
                .filter(|(photo, facts)| passes(&filter, photo, facts));
            matches.map(|(photo, _)| photo.id.0).collect::<Vec<_>>()
        };
        let both = [name("dance"), name("first")];
        assert_eq!(shown(&both, false), [0, 1, 2]);
        assert_eq!(shown(&both, true), [0]);
        assert_eq!(shown(&both[..1], true), [0, 1]);
        assert_eq!(shown(&[name("cake"), name("dance")], true), [0; 0]);
        let or_none = [&both[..], &[Value::Missing]].concat();
        assert_eq!(shown(&or_none, false), [0, 1, 2, 3]);
        assert_eq!(shown(&or_none, true), [0, 3]);
        assert_eq!(shown(&[Value::Missing], true), [3]);
        assert_eq!(shown(&[], true), [0, 1, 2, 3]);
        let filter = Filter {
            all_keywords: true,
            ..Filter::default()
        };
        assert!(!filter.is_on(), "that hides nothing by itself");
    }

    #[test]
    fn what_an_unreadable_sidecar_says_is_unknown() {
        let keywords = ["Cake".to_owned()];
        let facts = ReadFacts {
            keywords: &keywords,
            copyright: "Someone",
            sidecar: Sidecar::Unreadable,
            ..ReadFacts::default()
        };
        let photos = read(vec![facts, ReadFacts::default()]);
        for section in [Section::Keywords, Section::Copyright] {
            let listed = options(&photos, &Filter::default(), section);
            assert_eq!(listed.values, [(Value::Missing, 1), (Value::Unknown, 1)]);
            let mut filter = filter(&[(section, Value::Unknown), (section, name("Cake"))]);
            filter.all_keywords = true;
            assert!(passes(&filter, &photos[0].0, &photos[0].1));
            assert!(!passes(&filter, &photos[1].0, &photos[1].1));
        }
    }

    #[test]
    fn only_what_a_sidecar_can_change_waits_for_it() {
        let facts = ReadFacts {
            size: (3, 2),
            camera: "R5",
            iso: Some(100.0),
            sidecar: Sidecar::Awaited,
            ..ReadFacts::default()
        };
        let photos = read(vec![facts]);
        for section in Section::ALL {
            let listed = options(&photos, &Filter::default(), section);
            let waits = [
                Section::Keywords,
                Section::Copyright,
                Section::Orientation,
                Section::AspectRatio,
                Section::Edits,
            ]
            .contains(&section);
            assert_eq!(listed.unread, usize::from(waits), "{section:?}");
            assert_eq!(listed.values.is_empty(), waits, "{section:?}");
        }
    }

    #[test]
    fn a_section_is_cleared_with_what_belongs_to_it() {
        let mut filter = filter(&[
            (Section::Ratings, Value::Stars(3)),
            (Section::Ratings, Value::Stars(5)),
            (Section::Keywords, name("Cake")),
        ]);
        filter.all_keywords = true;
        assert_eq!(filter.count(), 3);
        filter.clear(Section::Ratings);
        assert!(filter.all_keywords);
        assert_eq!(filter.count(), 1);
        filter.clear(Section::Keywords);
        assert_eq!(filter, Filter::default());
    }

    #[test]
    fn a_recount_lists_the_same_values() {
        let counted = |values: &[(u8, usize)], unread| Options {
            values: values
                .iter()
                .map(|(stars, n)| (Value::Stars(*stars), *n))
                .collect(),
            unread,
        };
        let mut listed = counted(&[(5, 1), (3, 2)], 4);
        assert!(!listed.recount(&counted(&[(4, 1), (3, 3)], 2)));
        assert_eq!(listed, counted(&[(5, 0), (3, 3)], 2));
        assert!(listed.recount(&counted(&[(5, 1)], 0)));
        assert_eq!(listed, counted(&[(5, 1), (3, 0)], 0));
    }

    #[test]
    fn accents_count_but_not_how_they_are_stored() {
        let lists = ["Zoo", "\u{c9}t\u{e9}", "e\u{301}te\u{301}", "Ete", "Fall"];
        let lists = lists.map(|keyword| vec![keyword.to_owned()]);
        let facts = lists.iter().map(|keywords| ReadFacts {
            keywords,
            copyright: &keywords[0],
            ..ReadFacts::default()
        });
        let photos = read(facts.collect());
        let expected = [
            (name("Ete"), 1),
            (name("\u{c9}t\u{e9}"), 2),
            (name("Fall"), 1),
            (name("Zoo"), 1),
        ];
        for section in [Section::Keywords, Section::Copyright] {
            let listed = options(&photos, &Filter::default(), section);
            assert_eq!(listed.values, expected);
        }
        let summer = Name::new("Plage, \u{c9}t\u{e9}");
        assert!(summer.contains("ETE") && summer.contains("\u{e9}t") && summer.contains(""));
        assert!(!summer.contains("eta"));
    }

    /// Of photos with these apertures, shutter speeds and focal lengths.
    fn exposed(exposures: &[(f32, f32, f32)]) -> Vec<(Photo, Facts<'static>)> {
        let facts = exposures
            .iter()
            .map(|&(aperture, shutter, focal)| ReadFacts {
                aperture: Aperture::new(aperture),
                shutter: Shutter::new(shutter),
                focal: Focal::new(focal),
                ..ReadFacts::default()
            });
        read(facts.collect())
    }

    #[test]
    fn apertures_are_listed_from_wide_open_and_speeds_from_fast() {
        let mut photos = exposed(&[
            (11.0, 30.0, 50.0),
            (2.8, 1.0 / 199.8, 50.0),
            (0.95, 2.5, 50.0),
            (2.828, 1.0 / 200.0, 50.0),
            (0.0, f32::NAN, 0.0),
            (4.0, 0.8, 50.0),
            (4.0, 1.0 / 8000.0, 50.0),
        ]);
        photos.extend(read(vec![ReadFacts {
            shutter: Some(Shutter::Bulb),
            ..ReadFacts::default()
        }]));
        let none = Filter::default();
        let f = |number| Value::Aperture(Aperture::new(number).unwrap());
        let expected = [
            (f(0.95), 1),
            (f(2.8), 2),
            (f(4.0), 2),
            (f(11.0), 1),
            (Value::Missing, 2),
        ];
        let listed = options(&photos, &none, Section::Aperture);
        assert_eq!(listed.values, expected);
        let expected = [
            (Value::Shutter(Shutter::OneOver(8000)), 1),
            (Value::Shutter(Shutter::OneOver(200)), 2),
            (Value::Shutter(Shutter::Tenths(8)), 1),
            (Value::Shutter(Shutter::Tenths(25)), 1),
            (Value::Shutter(Shutter::Tenths(300)), 1),
            (Value::Shutter(Shutter::Bulb), 1),
            (Value::Missing, 1),
        ];
        let listed = options(&photos, &none, Section::Shutter);
        assert_eq!(listed.values, expected);
    }

    #[test]
    fn focal_lengths_come_after_the_ranges_that_occur() {
        let range_of = |millimeters| {
            let photos = exposed(&[(4.0, 1.0, millimeters)]);
            let listed = options(&photos, &Filter::default(), Section::Focal);
            let first = listed.values.into_iter().next();
            first.map(|(value, _)| value)
        };
        for (from, to) in FOCAL_RANGES {
            let range = Some(Value::FocalRange(from, to));
            assert_eq!(range_of(from.max(1) as f32), range, "{from}");
            assert_eq!(range_of(to.min(2000) as f32), range, "{to}");
        }
        assert_eq!(range_of(23.4), Some(Value::FocalRange(0, 23)));
        assert_eq!(range_of(23.5), Some(Value::FocalRange(24, 49)));
        assert_eq!(range_of(199.6), Some(Value::FocalRange(200, 399)));
        assert_eq!(range_of(0.2), Some(Value::Missing));

        let lengths = [23.5, 24.0, 35.0, 600.0, 85.0, 0.0];
        let photos = exposed(&lengths.map(|focal| (4.0, 1.0, focal)));
        let listed = options(&photos, &Filter::default(), Section::Focal);
        let expected = [
            (Value::FocalRange(24, 49), 3),
            (Value::FocalRange(50, 99), 1),
            (Value::FocalRange(400, u32::MAX), 1),
            (Value::Focal(24), 2),
            (Value::Focal(35), 1),
            (Value::Focal(85), 1),
            (Value::Focal(600), 1),
            (Value::Missing, 1),
        ];
        assert_eq!(listed.values, expected);

        // A range and a single length add up, also if one is in the other.
        let shown = |checks: &[Value]| -> Vec<bool> {
            let checks: Vec<_> = checks.iter().map(|v| (Section::Focal, v.clone())).collect();
            let filter = filter(&checks);
            photos.iter().map(|(p, f)| passes(&filter, p, f)).collect()
        };
        let wide = Value::FocalRange(24, 49);
        let expected = [true, true, true, false, true, false];
        assert_eq!(shown(&[wide.clone(), Value::Focal(85)]), expected);
        let expected = [true, true, true, false, false, false];
        assert_eq!(shown(&[wide, Value::Focal(35)]), expected);
    }

    #[test]
    fn the_exposure_narrows_with_camera_and_iso() {
        let facts = |camera, iso, aperture| ReadFacts {
            camera,
            iso: Some(iso),
            aperture: Aperture::new(aperture),
            focal: Focal::new(35.0),
            ..ReadFacts::default()
        };
        let photos = read(vec![
            facts("R5", 100.0, 2.8),
            facts("R6", 100.0, 2.8),
            facts("R5", 400.0, 2.8),
            facts("R5", 100.0, 4.0),
        ]);
        let filter = filter(&[
            (Section::Camera, name("R5")),
            (Section::Iso, Value::Iso(100)),
            (
                Section::Aperture,
                Value::Aperture(Aperture::new(2.8).unwrap()),
            ),
            (Section::Focal, Value::FocalRange(24, 49)),
        ]);
        let shown: Vec<_> = photos.iter().map(|(p, f)| passes(&filter, p, f)).collect();
        assert_eq!(shown, [true, false, false, false]);
    }

    #[test]
    fn color_modes_are_listed_the_usual_ones_first() {
        use ColorMode::{Cmyk, Grayscale, Lab, Other, Rgb};
        let modes = [
            Some(Other),
            Some(Lab),
            Some(Cmyk),
            None,
            Some(Rgb),
            Some(Grayscale),
            Some(Rgb),
        ];
        let facts = modes.map(|color_mode| ReadFacts {
            color_mode,
            ..ReadFacts::default()
        });
        let listed = options(&read(facts.into()), &Filter::default(), Section::ColorMode);
        let expected = [
            (Value::Color(Rgb), 2),
            (Value::Color(Grayscale), 1),
            (Value::Color(Cmyk), 1),
            (Value::Color(Lab), 1),
            (Value::Color(Other), 1),
            (Value::Missing, 1),
        ];
        assert_eq!(listed.values, expected);
    }

    #[test]
    fn a_photo_that_is_not_read_matches_nothing_that_needs_it() {
        let photos = unread(rated(&[Some(Rating::Stars(3)), None]));
        let needs_reading = [
            Section::Edits,
            Section::Sharpness,
            Section::ColorMode,
            Section::Keywords,
            Section::Copyright,
            Section::DateCreated,
            Section::Orientation,
            Section::AspectRatio,
            Section::Camera,
            Section::Lens,
            Section::Iso,
            Section::Aperture,
            Section::Shutter,
            Section::Focal,
        ];
        for section in Section::ALL {
            let options = options(&photos, &Filter::default(), section);
            let is_needed = needs_reading.contains(&section);
            assert_eq!(options.unread, if is_needed { 2 } else { 0 }, "{section:?}");
            let is_uncounted = options.values.iter().all(|(_, photos)| *photos == 0);
            assert_eq!(is_uncounted, is_needed, "{section:?}");
            if is_needed {
                let filter = filter(&[(section, Value::Missing)]);
                assert!(!passes(&filter, &photos[0].0, &photos[0].1));
            }
        }
        let three = filter(&[(Section::Ratings, Value::Stars(3))]);
        assert!(passes(&three, &photos[0].0, &photos[0].1));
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
}
