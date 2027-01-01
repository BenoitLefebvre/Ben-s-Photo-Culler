//! New names for a batch of photos, and what stands in the way of using them.
//! Nothing here touches the disk or says in which order to rename.

mod clash;
#[cfg(test)]
mod generated;
mod left;
mod pattern;
mod values;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

use culler_xmp::Rating;
use unicode_normalization::UnicodeNormalization;

use crate::PhotoId;
use clash::Group;
pub use pattern::{DATE_FORMATS, PatternError, RenamePattern, TIME_FORMATS, Variable};
pub use values::camera_part;

/// The longest file name, in bytes, that all the usual drives take.
const LONGEST_NAME: usize = 255;

/// A photo to rename, with all its files.
#[derive(Debug, Clone, PartialEq)]
pub struct RenamePhoto {
    pub id: PhotoId,
    /// The displayed file. Its name is the photo's current name.
    pub file: PathBuf,
    /// Every existing file that goes along: paired files and sidecars, both
    /// `NAME.xmp` and `NAME.CR3.xmp`. In the same folder.
    pub companions: Vec<PathBuf>,
    pub values: RenameValues,
}

/// What is known about a photo. `None` and empty text mean unknown, which is a
/// problem only for a pattern that uses the value.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RenameValues {
    /// The camera's clock reading in Unix seconds, as if the clock were in UTC.
    pub captured: Option<i64>,
    /// The part of the capture time below a second.
    pub captured_nanos: Option<u32>,
    pub camera: String,
    pub lens: String,
    pub iso: Option<f32>,
    pub aperture: Option<f32>,
    /// Exposure time in seconds.
    pub shutter: Option<f32>,
    /// In millimetres.
    pub focal: Option<f32>,
    /// `None` is unrated, as in a sidecar, and not unknown.
    pub rating: Option<Rating>,
    /// The label's name. `None` is a photo without a label.
    pub label: Option<String>,
}

/// What must be solved before anything is renamed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameProblem {
    /// The pattern uses a value that this photo does not have, and gives no text
    /// to use instead. There is no new name.
    Missing(Variable),
    /// A value contains characters that some drives do not take in a file name.
    NotAllowed {
        variable: Variable,
        characters: Vec<char>,
    },
    /// The new name is empty or only spaces.
    Empty,
    /// The new name starts with a dot, which hides the file.
    LeadingDot,
    /// Windows keeps this word for itself.
    Reserved(String),
    /// The longest of the photo's new file names, or of the sidecars it may get,
    /// has this many bytes.
    TooLong { bytes: usize },
    /// Another file of the batch, now called `file`, gets the same name, perhaps
    /// with other case or accents.
    SameAsOther { file: String },
    /// `file` is already in the folder and stays there. Its name may differ in
    /// case or accents.
    InFolder { file: String },
    /// No file would be overwritten, but the photo would get the same name as
    /// `file` except for the extension. The two were separate and would now be
    /// a pair or share a sidecar, and with it their rating.
    JoinsOther { file: String },
    /// This companion is not named after the photo, or is in another folder.
    NotItsFile { file: String },
    /// This file was given more than once, for this photo or for another as well.
    Shared { file: String },
    /// `file` is in the folder and belongs to this photo, but was not given. It
    /// would be left behind.
    NotGiven { file: String },
    /// The files of the photo's folder were not given, so that clashes cannot be
    /// ruled out.
    FolderUnknown,
    /// The current name is not valid text.
    NotText,
}

impl fmt::Display for RenameProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(Variable::Original) => {
                f.write_str("The name does not contain a camera's file name.")
            }
            Self::Missing(variable) => write!(f, "The {} is not known.", variable.title()),
            Self::NotAllowed {
                variable,
                characters,
            } => write!(
                f,
                "The {} contains {}, not allowed in file names.",
                variable.title(),
                listed(characters)
            ),
            Self::Empty => f.write_str("The new name is empty."),
            Self::LeadingDot => f.write_str("A name that starts with a dot is hidden."),
            Self::Reserved(word) => write!(f, "Windows does not allow the name \"{word}\"."),
            Self::TooLong { bytes } => write!(
                f,
                "The new name is too long: {bytes} bytes of at most {LONGEST_NAME}."
            ),
            Self::SameAsOther { file } => write!(f, "\"{file}\" would get the same name."),
            Self::InFolder { file } => write!(f, "\"{file}\" is already in the folder."),
            Self::JoinsOther { file } => write!(
                f,
                "It would be taken for the same photo as \"{file}\" and share its rating."
            ),
            Self::NotItsFile { file } => write!(f, "\"{file}\" does not belong to this photo."),
            Self::Shared { file } => write!(f, "\"{file}\" is listed more than once."),
            Self::NotGiven { file } => write!(
                f,
                "\"{file}\" belongs to this photo and would be left behind."
            ),
            Self::FolderUnknown => f.write_str("The folder has not been read yet."),
            Self::NotText => f.write_str("The current name cannot be read as text."),
        }
    }
}

/// What to point out. It does not stand in the way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameNotice {
    /// The new name is the current one.
    Unchanged,
    /// The current name already begins with the date and time, or the date alone
    /// if the pattern has no time, that the pattern puts before it again.
    AlreadyDated,
    /// These characters were replaced as asked.
    Replaced { characters: Vec<char>, by: char },
    /// These files in the folder are named after the photo and keep their names.
    /// Another photo of the same name could own them, or their kind is not one
    /// that is known to belong to photos.
    LeftBehind(Vec<String>),
    /// The photo's number has `digits` digits, more than the pattern's counter,
    /// so that sorting by name may not follow the numbers.
    CounterTooShort { digits: usize },
}

impl fmt::Display for RenameNotice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unchanged => f.write_str("The name stays the same."),
            Self::AlreadyDated => f.write_str("The name already begins with this date and time."),
            Self::Replaced { characters, by } => write!(
                f,
                "{} written as {}.",
                listed(characters),
                pattern::shown(*by)
            ),
            Self::LeftBehind(files) => {
                let files: Vec<String> = files.iter().map(|file| format!("\"{file}\"")).collect();
                write!(f, "Not renamed along: {}.", files.join(", "))
            }
            Self::CounterTooShort { digits } => write!(
                f,
                "The counter needs {digits} digits here. Start it with more zeros."
            ),
        }
    }
}

fn listed(characters: &[char]) -> String {
    let shown: Vec<String> = characters.iter().map(|&c| pattern::shown(c)).collect();
    shown.join(", ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamedFile {
    pub from: PathBuf,
    /// The new file name, in the same folder.
    pub to: String,
}

/// One photo of the preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamedPhoto {
    pub id: PhotoId,
    /// The new name without extension, also when there is a problem with it.
    /// `None` if it could not be made.
    pub name: Option<String>,
    /// The photo's file, then its companions as given. Empty without a name.
    pub files: Vec<RenamedFile>,
    pub problems: Vec<RenameProblem>,
    pub notices: Vec<RenameNotice>,
}

/// The preview, in the order the photos were given.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RenameBatch {
    pub photos: Vec<RenamedPhoto>,
}

impl RenameBatch {
    /// Whether the batch can be renamed: there is something to change and no
    /// photo has a problem.
    pub fn is_ready(&self) -> bool {
        let is_new = |photo: &RenamedPhoto| !photo.notices.contains(&RenameNotice::Unchanged);
        self.photos.iter().all(|photo| photo.problems.is_empty()) && self.photos.iter().any(is_new)
    }
}

/// The new names of `photos` by `pattern`, and everything that is wrong with
/// them. Counters follow the order of `photos`.
///
/// `folders` has the names of everything in each folder that the photos are in,
/// their own files included. Clashes are judged by how the folders look after
/// the whole batch: a name that another photo of the batch gives up is free, so
/// the renaming must allow for chains and swaps.
///
/// `replacement` takes the place of characters in values that no file name may
/// have. Without it, they are a problem.
pub fn plan_names(
    pattern: &RenamePattern,
    photos: &[RenamePhoto],
    folders: &HashMap<PathBuf, Vec<String>>,
    replacement: Option<char>,
) -> RenameBatch {
    let shared = shared_files(photos);
    let mut renamed = Vec::with_capacity(photos.len());
    // For each folder, the names of its photos and their places in `photos`.
    let mut by_folder: HashMap<&Path, (Vec<Group>, Vec<usize>)> = HashMap::new();
    for (index, photo) in photos.iter().enumerate() {
        let folder = photo.file.parent().unwrap_or(Path::new(""));
        let mut result = RenamedPhoto {
            id: photo.id,
            name: None,
            files: Vec::new(),
            problems: Vec::new(),
            notices: Vec::new(),
        };
        match current_files(photo, folder) {
            Ok((stem, files)) => {
                let folder_name = folder.file_name().and_then(|name| name.to_str());
                let rendered = values::render(
                    pattern,
                    &photo.values,
                    stem,
                    folder_name,
                    index,
                    replacement,
                );
                result.problems = rendered.problems;
                result.notices = rendered.notices;
                let old: Vec<String> = files.iter().map(|(file, _)| (*file).to_owned()).collect();
                let mut new = None;
                if let Some(name) = rendered.name {
                    // A photo that keeps its name is left alone, also if that of
                    // a file that goes along is in other letters.
                    let names: Vec<String> = match crate::files::is_same_spelling(&name, stem) {
                        true => old.clone(),
                        false => (files.iter())
                            .map(|(_, end)| format!("{name}{end}"))
                            .collect(),
                    };
                    check_name(&name, &names, &mut result.problems);
                    result.files = files_of(photo)
                        .zip(&names)
                        .map(|(from, to)| RenamedFile {
                            from: from.clone(),
                            to: to.clone(),
                        })
                        .collect();
                    if names == old {
                        result.notices = vec![RenameNotice::Unchanged];
                    } else {
                        new = Some(clash::Names {
                            stem: Some(name.clone()),
                            files: names,
                        });
                    }
                    result.name = Some(name);
                }
                let (groups, places) = by_folder.entry(folder).or_default();
                groups.push(Group {
                    old: clash::Names {
                        stem: Some(stem.to_owned()),
                        files: old,
                    },
                    new,
                    is_in_batch: true,
                });
                places.push(index);
            }
            Err(problem) => result.problems.push(problem),
        }
        for path in files_of(photo).filter(|path| shared.contains(path)) {
            let file = path.file_name().unwrap_or_default();
            let file = file.to_string_lossy().into_owned();
            let problem = RenameProblem::Shared { file };
            if !result.problems.contains(&problem) {
                result.problems.push(problem);
            }
        }
        renamed.push(result);
    }

    for (folder, (mut groups, places)) in by_folder {
        let Some(listed) = folders.get(folder) else {
            for index in places {
                renamed[index].problems.push(RenameProblem::FolderUnknown);
            }
            continue;
        };
        let others = others(listed, &groups);
        groups.extend(others.into_iter().map(|file| Group {
            old: clash::Names::of(file),
            new: None,
            is_in_batch: false,
        }));
        let left = left::left_behind(&groups, places.len());
        let folder = clash::Folder::new(&groups);
        for ((group, index), left) in places.into_iter().enumerate().zip(left) {
            let photo = &mut renamed[index];
            let is_shared =
                |problem: &RenameProblem| matches!(problem, RenameProblem::Shared { .. });
            if photo.name.is_none() || photo.problems.iter().any(is_shared) {
                continue;
            }
            photo.problems.extend(folder.problem(group));
            if groups[group].new.is_none() {
                continue;
            }
            let not_given = |file| RenameProblem::NotGiven { file };
            photo.problems.extend(left.own.into_iter().map(not_given));
            if !left.perhaps.is_empty() {
                photo.notices.push(RenameNotice::LeftBehind(left.perhaps));
            }
        }
    }
    RenameBatch { photos: renamed }
}

/// Adds to `photos` the other files of their folders that are surely theirs, so
/// that they go along: further sidecars, and what other apps keep beside a photo.
///
/// Another photo file is never added: it belongs to a photo only once that has
/// it among its own, and is a [`RenameProblem::NotGiven`] until then.
pub fn add_companions(photos: &mut [RenamePhoto], folders: &HashMap<PathBuf, Vec<String>>) {
    let mut by_folder: HashMap<&Path, (Vec<Group>, Vec<usize>)> = HashMap::new();
    for (index, photo) in photos.iter().enumerate() {
        let folder = photo.file.parent().unwrap_or(Path::new(""));
        // What is wrong with the others is for `plan_names` to say.
        if let Ok((stem, files)) = current_files(photo, folder) {
            let (groups, places) = by_folder.entry(folder).or_default();
            groups.push(Group {
                old: clash::Names {
                    stem: Some(stem.to_owned()),
                    files: files.iter().map(|(file, _)| (*file).to_owned()).collect(),
                },
                new: None,
                is_in_batch: true,
            });
            places.push(index);
        }
    }
    let mut found = Vec::new();
    for (folder, (mut groups, places)) in by_folder {
        let Some(listed) = folders.get(folder) else {
            continue;
        };
        let others = others(listed, &groups);
        groups.extend(others.into_iter().map(|file| Group {
            old: clash::Names::of(file),
            new: None,
            is_in_batch: false,
        }));
        for (index, left) in places.iter().zip(left::left_behind(&groups, places.len())) {
            let own = left.own.iter().filter(|file| !clash::is_photo(file));
            found.push((
                *index,
                own.map(|file| folder.join(file)).collect::<Vec<_>>(),
            ));
        }
    }
    for (index, files) in found {
        photos[index].companions.extend(files);
    }
}

fn files_of(photo: &RenamePhoto) -> impl Iterator<Item = &PathBuf> {
    [&photo.file].into_iter().chain(&photo.companions)
}

/// The files that are given more than once.
fn shared_files(photos: &[RenamePhoto]) -> HashSet<&PathBuf> {
    let mut seen = HashSet::new();
    let files = photos.iter().flat_map(files_of);
    files.filter(|file| !seen.insert(*file)).collect()
}

/// The photo's name without extension, and each of its file names with the part
/// of it that stays.
type CurrentFiles<'a> = (&'a str, Vec<(&'a str, &'a str)>);

fn current_files<'a>(
    photo: &'a RenamePhoto,
    folder: &Path,
) -> Result<CurrentFiles<'a>, RenameProblem> {
    let name = |path: &'a Path| path.file_name().and_then(|name| name.to_str());
    let file = name(&photo.file).ok_or(RenameProblem::NotText)?;
    let stem = photo.file.file_stem().and_then(|stem| stem.to_str());
    let stem = stem.ok_or(RenameProblem::NotText)?;
    let stem_key = clash::key(stem);
    let mut files = vec![(file, &file[stem.len()..])];
    for path in &photo.companions {
        let file = name(path).ok_or(RenameProblem::NotText)?;
        // It may differ from the photo's name in case or accents.
        let end = file
            .match_indices('.')
            .map(|(dot, _)| file.split_at(dot))
            .find(|(start, _)| clash::key(start) == stem_key)
            .filter(|_| path.parent() == Some(folder));
        let (_, end) = end.ok_or_else(|| RenameProblem::NotItsFile {
            file: file.to_owned(),
        })?;
        files.push((file, end));
    }
    Ok((stem, files))
}

/// Problems that a name has on its own. `files` are the file names made of it.
fn check_name(name: &str, files: &[String], problems: &mut Vec<RenameProblem>) {
    if name.trim().is_empty() {
        problems.push(RenameProblem::Empty);
    }
    if name.starts_with('.') {
        problems.push(RenameProblem::LeadingDot);
    }
    let word = name.split('.').next().unwrap_or_default();
    if is_reserved(word.trim_end()) {
        problems.push(RenameProblem::Reserved(word.to_owned()));
    }
    // The photo may get a sidecar called NAME.EXT.xmp later.
    let sidecar = files[0].len() + ".xmp".len();
    let longest = files.iter().map(String::len).fold(sidecar, usize::max);
    if longest > LONGEST_NAME {
        problems.push(RenameProblem::TooLong { bytes: longest });
    }
}

/// Windows reads these as devices, whatever follows the first dot.
fn is_reserved(word: &str) -> bool {
    let word = word.to_ascii_uppercase();
    let is_port = |port: &str| {
        let number = word.strip_prefix(port);
        let is_digit = |c: char| matches!(c, '1'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}');
        number.is_some_and(|n| n.chars().count() == 1 && n.chars().all(is_digit))
    };
    matches!(word.as_str(), "CON" | "PRN" | "AUX" | "NUL") || is_port("COM") || is_port("LPT")
}

/// The files of `listed` that are not part of the batch.
fn others<'a>(listed: &'a [String], batch: &[Group]) -> Vec<&'a str> {
    let own = || batch.iter().flat_map(|group| &group.old.files);
    let mut left: HashSet<&str> = listed.iter().map(String::as_str).collect();
    let not_listed: Vec<&String> = own().filter(|file| !left.remove(file.as_str())).collect();
    if !not_listed.is_empty() {
        // Listed with the accents in another form.
        let composed = |name: &str| name.nfc().collect::<String>();
        let not_listed: HashSet<String> = not_listed.into_iter().map(|f| composed(f)).collect();
        left.retain(|file| !not_listed.contains(&composed(file)));
    }
    let mut left: Vec<&str> = left.into_iter().collect();
    left.sort_unstable(); // so that the same clash is told each time
    left
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// 2026-01-15 14:30:05
    const TIME: i64 = 1_768_487_405;

    /// A photo in `shoot`, taken at `TIME`. The first file is the displayed one.
    fn photo(id: u32, files: &[&str]) -> RenamePhoto {
        let mut files = files.iter().map(|name| Path::new("shoot").join(name));
        RenamePhoto {
            id: PhotoId(id),
            file: files.next().unwrap(),
            companions: files.collect(),
            values: RenameValues {
                captured: Some(TIME),
                ..RenameValues::default()
            },
        }
    }

    fn photos(names: &[&str]) -> Vec<RenamePhoto> {
        (0..)
            .zip(names)
            .map(|(i, name)| photo(i, &[name]))
            .collect()
    }

    /// Renames in a folder that contains `others` besides the photos.
    fn plan(pattern: &str, photos: &[RenamePhoto], others: &[&str]) -> Vec<RenamedPhoto> {
        plan_replacing(pattern, photos, others, None)
    }

    fn plan_replacing(
        pattern: &str,
        photos: &[RenamePhoto],
        others: &[&str],
        replacement: Option<char>,
    ) -> Vec<RenamedPhoto> {
        let own = photos
            .iter()
            .flat_map(|p| p.companions.iter().chain([&p.file]));
        let own = own.map(|path| path.file_name().unwrap().to_str().unwrap());
        let listed = own
            .chain(others.iter().copied())
            .map(str::to_owned)
            .collect();
        let folders = HashMap::from([(PathBuf::from("shoot"), listed)]);
        let pattern = RenamePattern::parse(pattern).unwrap();
        plan_names(&pattern, photos, &folders, replacement).photos
    }

    /// The new name of `photo`, which must have no problem.
    fn name(pattern: &str, photo: &RenamePhoto) -> String {
        let renamed = plan(pattern, std::slice::from_ref(photo), &[]).remove(0);
        assert_eq!(renamed.problems, [], "{pattern}");
        renamed.name.unwrap()
    }

    fn problems(pattern: &str, photos: &[RenamePhoto], others: &[&str]) -> Vec<Vec<RenameProblem>> {
        let renamed = plan(pattern, photos, others);
        renamed.into_iter().map(|photo| photo.problems).collect()
    }

    fn new_files(renamed: &RenamedPhoto) -> Vec<&str> {
        renamed.files.iter().map(|file| file.to.as_str()).collect()
    }

    fn same(file: &str) -> Vec<RenameProblem> {
        vec![RenameProblem::SameAsOther { file: file.into() }]
    }

    fn in_folder(file: &str) -> Vec<RenameProblem> {
        vec![RenameProblem::InFolder { file: file.into() }]
    }

    fn joins(file: &str) -> Vec<RenameProblem> {
        vec![RenameProblem::JoinsOther { file: file.into() }]
    }

    /// The names of the photos' files once those that go along were added.
    fn with_companions(photos: &[RenamePhoto], others: &[&str]) -> Vec<Vec<String>> {
        let mut photos = photos.to_vec();
        let name = |path: &PathBuf| path.file_name().unwrap().to_str().unwrap().to_owned();
        let own = photos.iter().flat_map(files_of).map(name);
        let listed = own.chain(others.iter().map(|&name| name.to_owned()));
        let folders = HashMap::from([(PathBuf::from("shoot"), listed.collect())]);
        add_companions(&mut photos, &folders);
        let names = |photo: &RenamePhoto| files_of(photo).map(name).collect();
        photos.iter().map(names).collect()
    }

    #[test]
    fn what_surely_belongs_to_a_photo_goes_along() {
        let one = [photo(1, &["A.CR3", "A.JPG", "A.xmp"])];
        let others = [
            "A.CR3.xmp",
            "A.JPG.xmp",
            "a.acr",
            "A.CR3.dop",
            "A.txt",
            "B.xmp",
            "._A.CR3",
        ];
        let expected = [
            "A.CR3",
            "A.JPG",
            "A.xmp",
            "A.CR3.dop",
            "A.CR3.xmp",
            "A.JPG.xmp",
            "a.acr",
        ];
        assert_eq!(with_companions(&one, &others), [expected]);

        // Whose `A.acr` is, nobody knows.
        let two = photos(&["A.jpg", "A.psd"]);
        let found = with_companions(&two, &["A.acr", "A.psd.xmp"]);
        assert_eq!(found, [vec!["A.jpg"], vec!["A.psd", "A.psd.xmp"]]);

        let lone = photos(&["A.CR3"]);
        assert_eq!(with_companions(&lone, &["A.JPG"]), [["A.CR3"]]);
    }

    #[test]
    fn nothing_is_left_behind_once_companions_were_added() {
        let mut one = [photo(1, &["A.CR3"])];
        let listed = ["A.CR3", "A.xmp", "A.CR3.pp3"].map(str::to_owned).to_vec();
        let folders = HashMap::from([(PathBuf::from("shoot"), listed)]);
        let pattern = RenamePattern::parse("{date}_{name}").unwrap();
        let before = plan_names(&pattern, &one, &folders, None);
        assert_eq!(before.photos[0].problems.len(), 2);
        add_companions(&mut one, &folders);
        let after = plan_names(&pattern, &one, &folders, None).photos.remove(0);
        assert_eq!(after.problems, []);
        let expected = ["20260115_A.CR3", "20260115_A.CR3.pp3", "20260115_A.xmp"];
        assert_eq!(new_files(&after), expected);
    }

    #[test]
    fn the_example_of_the_design() {
        let renamed = plan("{date}_{time}_{name}", &photos(&["IMG_0001.CR3"]), &[]);
        assert_eq!(
            renamed,
            [RenamedPhoto {
                id: PhotoId(0),
                name: Some("20260115_143005_IMG_0001".into()),
                files: vec![RenamedFile {
                    from: "shoot/IMG_0001.CR3".into(),
                    to: "20260115_143005_IMG_0001.CR3".into(),
                }],
                problems: vec![],
                notices: vec![],
            }]
        );
    }

    #[test]
    fn dates_and_times_follow_their_format() {
        let mut photo = photo(1, &["a.jpg"]);
        photo.values.captured_nanos = Some(45_600_000);
        assert_eq!(
            name("{date:YYYY-MM-DD} {time:HH-MM-SS}", &photo),
            "2026-01-15 14-30-05"
        );
        assert_eq!(name("{date:DDMMYY}{time:HHMM}", &photo), "1501261430");
        assert_eq!(
            name("{fraction} {fraction:3} {fraction:6}", &photo),
            "04 045 045600"
        );
        for (captured, expected) in [
            (0, "19700101000000"),
            (-1, "19691231235959"),
            (951_782_400, "20000229000000"),
            (4_107_542_399, "21000228235959"),
            (4_107_542_400, "21000301000000"),
        ] {
            photo.values.captured = Some(captured);
            assert_eq!(name("{date}{time}", &photo), expected);
        }
        photo.values.captured = Some(i64::MAX);
        assert_eq!(
            problems("{date}", &[photo], &[]),
            [[RenameProblem::Missing(Variable::Date)]]
        );
    }

    #[test]
    fn values_are_written_without_units() {
        let mut photo = photo(1, &["20260101_IMG_0412-2.CR3"]);
        photo.values = RenameValues {
            camera: "Canon EOS R5".into(),
            lens: "RF50mm F1.2 L USM".into(),
            iso: Some(400.0),
            aperture: Some(2.8),
            shutter: Some(1.0 / 250.0),
            focal: Some(50.0),
            rating: Some(Rating::Stars(3)),
            label: Some("Red".into()),
            ..RenameValues::default()
        };
        assert_eq!(
            name(
                "{camera} {lens} {iso} f{aperture} {shutter}s {focal}mm",
                &photo
            ),
            "Canon EOS R5 RF50mm F1.2 L USM 400 f2.8 1-250s 50mm"
        );
        assert_eq!(
            name("{rating} {label} {folder} {original}", &photo),
            "3 Red shoot IMG_0412"
        );
        for (shutter, expected) in [
            (0.25, "1-4"),
            (0.3, "0.3"),
            (1.3, "1.3"),
            (30.0, "30"),
            (0.000_125, "1-8000"),
        ] {
            photo.values.shutter = Some(shutter);
            assert_eq!(name("{shutter}", &photo), expected);
        }
        photo.values.rating = Some(Rating::Rejected);
        assert_eq!(name("{rating}", &photo), "rejected");
        photo.values.rating = None;
        assert_eq!(name("{rating}", &photo), "0");
    }

    #[test]
    fn the_counter_follows_the_order_given_and_grows_when_it_must() {
        let photos = photos(&["c.jpg", "a.jpg", "b.jpg"]);
        let names = |pattern: &str| -> Vec<String> {
            let renamed = plan(pattern, &photos, &[]);
            renamed
                .into_iter()
                .map(|photo| photo.name.unwrap())
                .collect()
        };
        assert_eq!(names("x{counter}"), ["x0001", "x0002", "x0003"]);
        assert_eq!(names("x{counter:98}"), ["x98", "x99", "x100"]);
    }

    #[test]
    fn missing_values_are_all_named_and_nothing_is_made_up() {
        let mut photo = photo(1, &["party.jpg"]);
        photo.values = RenameValues {
            iso: Some(0.0),
            shutter: Some(f32::NAN),
            lens: " ".into(),
            ..RenameValues::default()
        };
        let text =
            "{date}{time}{fraction}{original}{camera}{lens}{iso}{aperture}{shutter}{focal}{label}";
        let renamed = plan(text, &[photo.clone()], &[]).remove(0);
        assert_eq!((renamed.name, renamed.files), (None, vec![]));
        use Variable::*;
        let missing = [
            Date, Time, Fraction, Original, Camera, Lens, Iso, Aperture, Shutter, Focal, Label,
        ];
        assert_eq!(renamed.problems, missing.map(RenameProblem::Missing));
        assert_eq!(
            name("{name}{label|}_{lens|no lens}", &photo),
            "party_no lens"
        );
    }

    #[test]
    fn the_cameras_part_of_a_name_is_recognized() {
        for (name, expected) in [
            ("IMG_0001", Some("IMG_0001")),
            ("20260115_143005_IMG_0001", Some("IMG_0001")),
            ("20260115__MG_0001-2", Some("_MG_0001")),
            ("20260115_DSC00412", Some("DSC00412")),
            ("P1010412 (1)", Some("P1010412")),
            ("5D3_0412", Some("5D3_0412")),
            ("\u{e9}t\u{e9} _DSC0412 \u{e9}t\u{e9}", Some("_DSC0412")),
            ("MAY_2026_IMG_0412", Some("IMG_0412")),
            ("20260115_143005", None),
            ("Party_0412", None),
            ("img_0412", None),
            ("IMG_04123", None),
            ("party", None),
            ("", None),
        ] {
            assert_eq!(camera_part(name), expected, "{name:?}");
        }
    }

    #[test]
    fn all_files_of_a_photo_take_the_new_name_and_keep_their_endings() {
        let files = [
            "E\u{301}t.v1.Cr3",
            "\u{e9}T.v1.JPG",
            "E\u{301}t.v1.xmp",
            "E\u{301}t.v1.Cr3.xmp",
            "E\u{301}t.v1.Cr3.2.xmp",
        ];
        let renamed = plan("new", &[photo(1, &files)], &[]).remove(0);
        assert_eq!(
            new_files(&renamed),
            [
                "new.Cr3",
                "new.JPG",
                "new.xmp",
                "new.Cr3.xmp",
                "new.Cr3.2.xmp"
            ]
        );
        assert_eq!(renamed.files[1].from, Path::new("shoot").join(files[1]));
        assert_eq!(renamed.problems, []);
    }

    #[test]
    fn a_companion_with_another_name_or_folder_is_refused() {
        let mut stranger = photo(1, &["a.CR3", "ab.xmp"]);
        let not_its = |file: &str| RenameProblem::NotItsFile { file: file.into() };
        assert_eq!(
            problems("x", &[stranger.clone()], &[]),
            [[not_its("ab.xmp")]]
        );
        stranger.companions = vec!["elsewhere/a.xmp".into()];
        assert_eq!(problems("x", &[stranger], &[]), [[not_its("a.xmp")]]);
    }

    #[test]
    fn characters_that_are_not_allowed_are_named_or_replaced_when_asked() {
        let mut photo = photo(1, &["what?.jpg"]);
        photo.values.lens = "EF24-105mm f/4L: IS/USM".into();
        let photos = [photo];
        let not_allowed = |variable, characters: &[char]| RenameProblem::NotAllowed {
            variable,
            characters: characters.into(),
        };
        assert_eq!(
            problems("{name} {lens}", &photos, &[]),
            [[
                not_allowed(Variable::Name, &['?']),
                not_allowed(Variable::Lens, &['/', ':'])
            ]]
        );
        let renamed = plan_replacing("{name} {lens}", &photos, &[], Some('-')).remove(0);
        assert_eq!(
            renamed.name.as_deref(),
            Some("what- EF24-105mm f-4L- IS-USM")
        );
        assert_eq!(renamed.problems, []);
        assert_eq!(
            renamed.notices,
            [RenameNotice::Replaced {
                characters: vec!['?', '/', ':'],
                by: '-'
            }]
        );
        let renamed = plan_replacing("{name}", &photos, &[], Some(':')).remove(0);
        assert_eq!(renamed.problems, [not_allowed(Variable::Name, &['?'])]);
    }

    #[test]
    fn names_that_some_system_refuses_or_hides_are_problems() {
        let one = photos(&["a.jpg"]);
        assert_eq!(problems("{label|}", &one, &[]), [[RenameProblem::Empty]]);
        assert_eq!(
            problems(".{name}", &one, &[]),
            [[RenameProblem::LeadingDot]]
        );
        for word in [
            "con",
            "LPT1",
            "aux.1",
            "COM\u{b9}",
            "com\u{b2}",
            "lpt\u{b3}.x",
        ] {
            let reserved = word.split('.').next().unwrap().to_owned();
            assert_eq!(
                problems(word, &one, &[]),
                [[RenameProblem::Reserved(reserved)]]
            );
        }
        assert_eq!(problems("console", &one, &[]), [[]]);
    }

    #[test]
    fn the_longest_file_name_decides_whether_a_name_is_too_long() {
        // Two bytes each.
        let long = "\u{e9}".repeat(123);
        let pattern = |more: &str| format!("{long}{more}");
        // It may get a sidecar called NAME.jpg.xmp later.
        assert_eq!(problems(&pattern("1"), &photos(&["a.jpg"]), &[]), [[]]);
        assert_eq!(
            problems(&pattern("12"), &photos(&["a.jpg"]), &[]),
            [[RenameProblem::TooLong { bytes: 256 }]]
        );
        let numbered = [photo(1, &["a.jpg", "a.jpg.2.xmp"])];
        assert_eq!(
            problems(&pattern("1"), &numbered, &[]),
            [[RenameProblem::TooLong { bytes: 257 }]]
        );
    }

    #[test]
    fn clashes_inside_the_batch_are_told_for_both_photos() {
        let same_name = photos(&["IMG_1.CR3", "IMG_2.CR3", "IMG_3.CR3"]);
        assert_eq!(
            problems("{date}", &same_name, &[]),
            [same("IMG_2.CR3"), same("IMG_1.CR3"), same("IMG_1.CR3")]
        );
        let by_case = photos(&["A.jpg", "a.jpg"]);
        assert_eq!(
            problems("x{name}", &by_case, &[]),
            [same("a.jpg"), same("A.jpg")]
        );
        let by_accent = photos(&["\u{e9}.jpg", "e\u{301}.jpg"]);
        assert_eq!(
            problems("x{name}", &by_accent, &[]),
            [same("e\u{301}.jpg"), same("\u{e9}.jpg")]
        );
    }

    #[test]
    fn clashes_with_files_in_the_folder_are_found() {
        let one = photos(&["a.jpg"]);
        assert_eq!(problems("B", &one, &["b.JPG"]), [in_folder("b.JPG")]);
        assert_eq!(
            problems("\u{c9}", &one, &["e\u{301}.jpg"]),
            [in_folder("e\u{301}.jpg")]
        );
        assert_eq!(problems("B", &one, &["b.txt", "B", "bb.jpg"]), [[]]);
        let with_sidecar = [photo(1, &["a.jpg", "a.xmp"])];
        assert_eq!(
            problems("B", &with_sidecar, &["b.xmp"]),
            [in_folder("b.xmp")]
        );
    }

    #[test]
    fn photos_that_were_separate_do_not_become_one() {
        let separate = photos(&["a.CR3", "b.JPG"]);
        assert_eq!(
            problems("x", &separate, &[]),
            [joins("b.JPG"), joins("a.CR3")]
        );
        let one = photos(&["a.CR3"]);
        // Even a sidecar left alone would give the photo its rating.
        for file in ["x.jpg", "X.xmp", "x.CR3.xmp", "x.CR3.jpg"] {
            assert_eq!(problems("x", &one, &[file]), [joins(file)], "{file}");
        }
        assert_eq!(problems("x", &one, &["x.jpg.xmp"]), [[]]);
        assert_eq!(
            problems("x.CR3", &photos(&["a.jpg"]), &["x.CR3"]),
            [joins("x.CR3")]
        );
    }

    /// `A.CR3.jpg` is a photo of its own beside `A.CR3`, but `X.jpg` is not
    /// beside `X.CR3`.
    #[test]
    fn photos_do_not_come_closer_than_they_were() {
        let near = [
            photo(1, &["A.CR3", "A.xmp"]),
            photo(2, &["A.CR3.jpg", "A.CR3.jpg.xmp"]),
        ];
        assert_eq!(
            problems("{date}_{time}", &near, &[]),
            [joins("A.CR3.jpg"), joins("A.CR3")]
        );
        assert_eq!(problems("x{name}", &near, &[]), [[], []]);
        // The JPEG called `A.jpg` made the scan give `a.xmp` to the PSD.
        let beside_variant = [
            photo(1, &["a.jpg", "a.jpg.xmp"]),
            photo(2, &["a.psd", "a.xmp"]),
        ];
        assert_eq!(
            problems("x", &beside_variant, &["A.jpg"]),
            [joins("a.psd"), joins("a.jpg")]
        );
        // `a.xmp` is the PSD's by its spelling, which would no longer tell.
        let by_case = [photo(1, &["A.jpg"]), photo(2, &["a.psd", "a.xmp"])];
        assert_eq!(
            problems("x", &by_case, &[]),
            [joins("a.psd"), joins("A.jpg")]
        );
    }

    #[test]
    fn a_file_belongs_to_one_photo() {
        let shared = |file: &str| RenameProblem::Shared { file: file.into() };
        let two = [photo(1, &["a.CR3", "a.xmp"]), photo(2, &["a.psd", "a.xmp"])];
        for pattern in ["x{name}", "{counter}"] {
            assert_eq!(
                problems(pattern, &two, &[]),
                [[shared("a.xmp")], [shared("a.xmp")]]
            );
        }
        let twice = photos(&["a.jpg", "a.jpg"]);
        assert_eq!(
            problems("{counter}", &twice, &[]),
            [[shared("a.jpg")], [shared("a.jpg")]]
        );
        let in_itself = [photo(1, &["a.jpg", "a.xmp", "a.xmp"])];
        assert_eq!(problems("x", &in_itself, &[]), [[shared("a.xmp")]]);
    }

    #[test]
    fn files_that_belong_to_a_photo_but_were_not_given_are_named() {
        let not_given = |file: &str| vec![RenameProblem::NotGiven { file: file.into() }];
        let raw = [photo(1, &["a.CR3", "a.xmp"])];
        for file in ["A.CR3.xmp", "a.acr", "a.WAV", "a.CR3.dop", "a.jpg"] {
            assert_eq!(problems("x", &raw, &[file]), [not_given(file)], "{file}");
            assert_eq!(problems("{name}", &raw, &[file]), [[]], "{file}");
        }
        assert_eq!(
            problems("x", &photos(&["a.jpg"]), &["a.CR3"]),
            [not_given("a.CR3")]
        );
        assert_eq!(
            problems("x", &photos(&["a.jpg"]), &["a.CR3", "a.dng"]),
            [[not_given("a.CR3"), not_given("a.dng")].concat()]
        );
        let two = plan("x", &raw, &["a.acr", "a.CR3.xmp"]).remove(0);
        assert_eq!(
            two.problems,
            [not_given("a.CR3.xmp"), not_given("a.acr")].concat()
        );
        for file in ["b.xmp", "ab.xmp", "a.psd", "a", ".a.xmp"] {
            assert_eq!(problems("x", &raw, &[file]), [[]], "{file}");
        }
    }

    #[test]
    fn files_that_may_belong_to_a_photo_are_pointed_out() {
        let staying = |photos: &[RenamePhoto], others: &[&str]| {
            let mut renamed = plan("x", photos, others);
            let renamed = renamed.remove(0);
            assert_eq!(renamed.problems, [], "{others:?}");
            renamed.notices
        };
        let stays = |files: &[&str]| {
            let files = files.iter().map(|&file| file.to_owned()).collect();
            [RenameNotice::LeftBehind(files)]
        };
        let raw = [photo(1, &["a.CR3", "a.CR3.xmp"])];
        // Whose they are is not known, or what they are.
        assert_eq!(
            staying(&raw, &["a.psd", "a.xmp", "a.acr"]),
            stays(&["a.acr", "a.xmp"])
        );
        assert_eq!(
            staying(&raw, &["a.txt", "a.CR3.2.xmp"]),
            stays(&["a.CR3.2.xmp", "a.txt"])
        );
        // These belong to others.
        // The JPEG is the pair of one of the RAW files.
        let second_raw = photos(&["a.dng"]);
        assert_eq!(
            staying(&second_raw, &["a.CR3", "a.jpg", "a.psd"]),
            stays(&["a.jpg"])
        );
        assert_eq!(staying(&raw, &["a.CR3.jpg", "a.CR3.jpg.xmp"]), []);
        assert_eq!(staying(&raw, &["a.psd", "a.psd.xmp"]), []);
        assert_eq!(
            staying(&photos(&["a.CR3.jpg"]), &["a.CR3", "a.CR3.xmp"]),
            []
        );
    }

    #[test]
    fn a_counter_that_runs_out_of_digits_is_pointed_out() {
        let photos = photos(&["a.jpg", "b.jpg", "c.jpg"]);
        let notices = |pattern: &str| -> Vec<Vec<RenameNotice>> {
            let renamed = plan(pattern, &photos, &[]);
            renamed.into_iter().map(|photo| photo.notices).collect()
        };
        let short = vec![RenameNotice::CounterTooShort { digits: 3 }];
        assert_eq!(notices("x{counter:98}"), [vec![], vec![], short]);
        assert_eq!(notices("x{counter:97}"), [[], [], []]);
        assert_eq!(notices("x{counter:098}"), [[], [], []]);
    }

    #[test]
    fn photos_that_share_a_name_already_may_go_on_sharing_it() {
        let siblings = photos(&["a.jpg", "a.psd", "a.CR3.jpg", "a.CR3"]);
        let renamed = plan("x{name}", &siblings, &[]);
        assert!(
            renamed.iter().all(|photo| photo.problems.is_empty()),
            "{renamed:?}"
        );
        assert_eq!(problems("A", &photos(&["a.jpg"]), &["a.psd"]), [[]]);
    }

    #[test]
    fn names_that_others_of_the_batch_give_up_are_free() {
        let chain = photos(&["x1.jpg", "x2.jpg", "x3.jpg"]);
        assert_eq!(problems("x{counter:2}", &chain, &[]), [[], [], []]);
        // The second stays where it is, for lack of a date.
        let mut two = photos(&["a.jpg", "x15.jpg"]);
        two[1].values.captured = None;
        let renamed = plan("x{date:DD}", &two, &[]);
        assert_eq!(renamed[0].problems, same("x15.jpg"));
        assert_eq!(
            renamed[1].problems,
            [RenameProblem::Missing(Variable::Date)]
        );
    }

    #[test]
    fn a_photo_does_not_clash_with_itself() {
        let one = [photo(1, &["img_1.jpg", "img_1.xmp"])];
        let renamed = plan("IMG_1", &one, &[]).remove(0);
        assert_eq!((renamed.problems, renamed.notices), (vec![], vec![]));
        let renamed = plan("{name}", &one, &[]).remove(0);
        assert_eq!(renamed.notices, [RenameNotice::Unchanged]);
        assert_eq!(renamed.problems, []);
        // Nor is it renamed for the sake of a file that goes along.
        let mixed = [photo(1, &["A.CR3", "a.acr"])];
        let renamed = plan("A", &mixed, &[]).remove(0);
        assert_eq!(renamed.notices, [RenameNotice::Unchanged]);
        assert_eq!(renamed.files[1].to, "a.acr");
        // On a drive that tells case apart, both can be there.
        assert_eq!(
            problems("IMG_1", &one, &["IMG_1.jpg"]),
            [in_folder("IMG_1.jpg")]
        );
        assert_eq!(problems("{name}", &one, &["IMG_1.jpg"]), [[]]);
        // The listing may write accents in another form than the scan did.
        let accented = [photo(1, &["\u{e9}.jpg"])];
        let listed = HashMap::from([(PathBuf::from("shoot"), vec!["e\u{301}.jpg".to_owned()])]);
        let pattern = RenamePattern::parse("\u{c9}").unwrap();
        let batch = plan_names(&pattern, &accented, &listed, None);
        assert_eq!(batch.photos[0].problems, []);
        let paired = [photo(1, &["a.CR3", "a.jpg", "a.JPG"])];
        assert_eq!(problems("x", &paired, &[]), [same("a.JPG")]);
    }

    #[test]
    fn folders_are_apart_and_must_be_known() {
        let mut two = photos(&["a.jpg", "b.jpg"]);
        two[1].file = "other/b.jpg".into();
        let pattern = RenamePattern::parse("x").unwrap();
        let mut folders = HashMap::from([(PathBuf::from("shoot"), vec!["a.jpg".to_owned()])]);
        let batch = plan_names(&pattern, &two, &folders, None);
        assert_eq!(batch.photos[0].problems, []);
        assert_eq!(batch.photos[1].problems, [RenameProblem::FolderUnknown]);
        assert!(!batch.is_ready());
        folders.insert("other".into(), vec!["b.jpg".into()]);
        assert!(plan_names(&pattern, &two, &folders, None).is_ready());
    }

    #[test]
    fn a_batch_is_ready_only_if_it_changes_something() {
        let folders = HashMap::from([(PathBuf::from("shoot"), vec!["a.jpg".to_owned()])]);
        let ready = |pattern: &str, photos: &[RenamePhoto]| {
            let pattern = RenamePattern::parse(pattern).unwrap();
            plan_names(&pattern, photos, &folders, None).is_ready()
        };
        assert!(ready("b", &photos(&["a.jpg"])));
        assert!(!ready("{name}", &photos(&["a.jpg"])));
        assert!(!ready("b", &[]));
    }

    #[test]
    fn a_name_that_already_has_the_date_is_pointed_out() {
        let dated = |pattern: &str, name: &str| {
            let renamed = plan(pattern, &photos(&[name]), &[]).remove(0);
            assert_eq!(renamed.problems, [], "{name}");
            renamed.notices == [RenameNotice::AlreadyDated]
        };
        assert!(dated("{date}_{time}_{name}", "20260115_143005_IMG_1.CR3"));
        assert!(dated("{date}_{time}_{name}", "2026-01-15 14.30.05.CR3"));
        assert!(dated("{date}_{name}", "2026-01-15_IMG_1.CR3"));
        assert!(dated("{date:YYMMDD}_{name}", "260115_IMG_1.CR3"));
        assert!(!dated("{date}_{time}_{name}", "20260115_143006_IMG_1.CR3"));
        assert!(!dated("{date}_{time}_{name}", "20260115_IMG_1.CR3"));
        assert!(!dated(
            "{date}_{time}_{original}",
            "20260115_143005_IMG_0001.CR3"
        ));
        assert!(!dated("x{name}", "20260115_143005_IMG_1.CR3"));
    }

    #[test]
    fn problems_and_notices_read_as_sentences() {
        let text = |problem: RenameProblem| problem.to_string();
        assert_eq!(
            text(RenameProblem::Missing(Variable::Date)),
            "The capture date is not known."
        );
        let characters = vec!['/', '\n'];
        assert_eq!(
            text(RenameProblem::NotAllowed {
                variable: Variable::Lens,
                characters
            }),
            "The lens contains \"/\", U+000A, not allowed in file names."
        );
        assert_eq!(
            text(RenameProblem::TooLong { bytes: 260 }),
            "The new name is too long: 260 bytes of at most 255."
        );
        assert_eq!(
            RenameNotice::Replaced {
                characters: vec!['?', '/'],
                by: '-'
            }
            .to_string(),
            "\"?\", \"/\" written as \"-\"."
        );
    }

    /// Far above what it takes, to fail only if the work grows with the square
    /// of the number of photos.
    #[test]
    fn a_large_batch_is_checked_quickly() {
        let photos: Vec<RenamePhoto> = (0..6500)
            .map(|i| photo(i, &[&format!("IMG_{i:04}.CR3"), &format!("IMG_{i:04}.xmp")]))
            .collect();
        for pattern in ["{date}_{time}_{name}", "{date}"] {
            let start = Instant::now();
            let renamed = plan(pattern, &photos, &[]);
            let took = start.elapsed();
            println!("{pattern}: {took:?}");
            assert_eq!(renamed[0].problems.is_empty(), pattern.contains("name"));
            assert!(took < Duration::from_secs(10), "{took:?}");
        }
    }
}
