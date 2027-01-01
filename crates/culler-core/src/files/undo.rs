mod free;
mod kin;
mod owner;
mod sets;

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use kin::Kin;
use sets::Set;

use super::rename::occupied_by;
use super::transfer::to_trash;
use super::{
    Entry, FilePlan, Role, Skipped, Spellings, Unit, Work, claims, file_key, fold, folder_key,
    has_extension, is_photo, name_of, stem_of,
};
use crate::{FileKind, PhotoId, kind_of};

/// A unit that was carried out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    /// With the places in the Trash filled in.
    pub unit: Unit,
    /// One for each step, in the same order. If a later step moved the file on,
    /// both have the stamp of its last place.
    pub stamps: Vec<Stamp>,
}

/// A file as read back after the work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    pub modified: SystemTime,
    /// Without that of the drive, which is another one each time that the drive
    /// is plugged in.
    pub number: u64,
}

impl Stamp {
    /// The number of an empty file does not last on exFAT.
    fn is_file(&self, entry: &Entry) -> bool {
        self.number == entry.file.1 || (self.size == 0 && entry.size == 0)
    }

    fn is_unchanged(&self, entry: &Entry) -> bool {
        self.is_file(entry) && self.size == entry.size && self.modified == entry.modified
    }
}

/// All files that are now in a folder. Leave out a folder that cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// Spelled as in the steps.
    pub path: PathBuf,
    pub files: Vec<Entry>,
    /// The file type that each sidecar names (`XmpData::sidecar_for_extension`),
    /// `None` for one that names none. Always fill it in, but leave out those that
    /// cannot be read. Undo can give such a one a longer name, which not every
    /// program finds, can give it to the photo it came with although it names
    /// another one, or can leave its photo where it is. Only a `NAME.xmp` that was
    /// written since the work has to be read.
    pub named: HashMap<PathBuf, Option<String>>,
}

const JOINED: &str = "another photo has the same name now";
const GONE: &str = "it is no longer there";
const CHANGED: &str = "it has changed since";
const REPLACED: &str = "it was changed or replaced since";
const TOGETHER: &str = "another photo that shared its name cannot go back";
/// Why a file that went to the Trash cannot be taken out of it. macOS mostly
/// says where it is there. Windows never does, so there it is always this.
#[cfg(not(windows))]
pub const UNKNOWN_PLACE: &str = "it is not known where it is now";
#[cfg(windows)]
pub const UNKNOWN_PLACE: &str =
    "Windows does not say where it is in the Recycle Bin; put it back from there in File Explorer";

/// The plan that takes `done` back, the last unit first. `listing` has the
/// folders where the photos were and where they are, all but the Trash: that the
/// files there are still the same must be seen on the disk.
///
/// Photos that shared a name, before or after the work, go back together or
/// not at all. They stay if a file of theirs is gone, if a photo changed, or if
/// another photo has come to have their name at either place. Then `skipped`
/// says why. Sidecars and companions that are new or changed go back with their
/// photo; copies stay if they have any.
///
/// A `NAME.xmp` keeps that name if it is certain that it will belong to the same
/// photo, see `Folder::named`. Otherwise it is named after its photo alone.
pub fn plan_undo(work: Work, done: &[Done], listing: &[Folder]) -> FilePlan {
    let mut plan = FilePlan {
        work: match work {
            Work::Move | Work::Trash => Work::Move,
            Work::CopyThenRemove => Work::CopyThenRemove,
            Work::Copy => Work::Trash,
            Work::Rename => Work::Rename,
            Work::NewFolder => Work::RemoveFolder,
            Work::RemoveFolder => Work::NewFolder,
        },
        units: Vec::new(),
        skipped: Vec::new(),
        left: Vec::new(),
    };
    if matches!(work, Work::NewFolder | Work::RemoveFolder) {
        plan.units = done.iter().rev().map(|d| d.unit.clone()).collect();
        return plan;
    }
    let past = Past::new(work, done, listing);
    let mut families = past.families();
    let kin: Vec<Kin> = families.iter().map(|f| past.kin(f)).collect();
    let mut sets = Vec::new();
    for (family, kin) in families.iter_mut().zip(&kin) {
        let found = past.check(family, kin);
        let found = found.and_then(|()| past.sets(family, kin));
        match found {
            Ok(found) => sets.push(found),
            Err((unit, reason)) => {
                sets.push(Vec::new());
                family.refuse(unit, reason);
            }
        }
    }
    if work == Work::Copy {
        let units = sets.iter().flatten().map(|set| Unit {
            photos: past.ids(set),
            ..to_trash(&set.group)
        });
        plan.units = units.collect();
    } else {
        plan.units = past.bring_back(&mut families, &kin, &sets);
    }
    plan.skipped = past.skipped(&families);
    plan
}

/// Where a file was, and where the work put it.
struct Moved {
    from: PathBuf,
    to: Option<PathBuf>,
    role: Role,
    size: u64,
    stamp: Option<Stamp>,
    /// Its place in `done`.
    unit: usize,
}

impl Moved {
    fn to(&self) -> &Path {
        self.to.as_deref().unwrap_or(&self.from)
    }
}

/// Units with photos that shared a name.
struct Family {
    /// The last one first.
    units: Vec<usize>,
    /// Why it stays, and the unit that is the cause, if it is one of them.
    refused: Option<(Option<usize>, String)>,
}

impl Family {
    fn refuse(&mut self, unit: usize, reason: String) {
        self.refused = Some((Some(unit), reason));
    }
}

struct Past<'a> {
    work: Work,
    done: &'a [Done],
    /// For each unit, its files, the main one first.
    files: Vec<Vec<Moved>>,
    folders: HashSet<String>,
    entries: Vec<&'a Entry>,
    /// The entries by name, letter case included.
    present: HashMap<String, &'a Entry>,
    /// The entries by what they keep others from using.
    near: HashMap<String, Vec<&'a Entry>>,
    /// The keys of the places where the files are now, and where they were.
    ends: HashSet<String>,
    origins: HashSet<String>,
    /// What each sidecar says, by its name with letter case.
    named: HashMap<String, Option<&'a str>>,
}

/// The base name of `path` with its folder.
fn place(path: &Path) -> String {
    format!("{}{}", folder_key(path), fold(stem_of(name_of(path))))
}

fn key(path: &Path) -> String {
    file_key(&folder_key(path), name_of(path))
}

fn spelled(path: &Path) -> String {
    Spellings::key(&folder_key(path), name_of(path))
}

fn claims_of(path: &Path) -> Vec<String> {
    claims(&folder_key(path), name_of(path))
}

fn is_sidecar(path: &Path) -> bool {
    has_extension(name_of(path), &["xmp"])
}

/// Whether `path` is `NAME.EXT.*` of the photo at `photo`, in the same folder.
fn is_named_after(path: &Path, photo: &Path) -> bool {
    path.parent() == photo.parent() && fold(stem_of(name_of(path))) == fold(name_of(photo))
}

fn is_raw(photo: &Moved) -> bool {
    kind_of(&photo.from) == Some(FileKind::Raw)
}

/// The photos in `photos`, which share a name, without the partners of a raw
/// file, that one first.
fn primaries<'b>(photos: &[&'b Moved]) -> Vec<&'b Moved> {
    parted(photos).0
}

/// `primaries`, and the partners.
fn parted<'b>(photos: &[&'b Moved]) -> (Vec<&'b Moved>, Vec<&'b Moved>) {
    let raws = photos.iter().filter(|p| is_raw(p));
    let raws: HashSet<(usize, String)> = raws.map(|p| (p.unit, place(&p.from))).collect();
    let is_primary = |photo: &&Moved| {
        let kind = kind_of(&photo.from);
        !matches!(kind, Some(FileKind::Jpeg | FileKind::Heif))
            || !raws.contains(&(photo.unit, place(&photo.from)))
    };
    let (mut found, partners): (Vec<&Moved>, _) = photos.iter().copied().partition(is_primary);
    found.sort_by_key(|p| !is_raw(p));
    (found, partners)
}

type Refusal = (usize, String);

impl<'a> Past<'a> {
    fn new(work: Work, done: &'a [Done], listing: &'a [Folder]) -> Self {
        let files: Vec<Vec<Moved>> = (0..).zip(done).map(|(i, d)| moved(i, d)).collect();
        let entries = listing.iter().flat_map(|f| &f.files);
        let entries: Vec<&Entry> = entries
            .filter(|e| !name_of(&e.path).is_empty() && !name_of(&e.path).starts_with('.'))
            .collect();
        let mut near: HashMap<String, Vec<&Entry>> = HashMap::new();
        for &entry in &entries {
            for key in occupied_by(&entry.path) {
                near.entry(key).or_default().push(entry);
            }
        }
        let folder = |f: &Folder| folder_key(&f.path.join("x"));
        let named = listing.iter().flat_map(|f| &f.named);
        Self {
            work,
            done,
            folders: listing.iter().map(folder).collect(),
            present: entries.iter().map(|e| (spelled(&e.path), *e)).collect(),
            entries,
            near,
            ends: files.iter().flatten().map(|f| spelled(f.to())).collect(),
            origins: files.iter().flatten().map(|f| key(&f.from)).collect(),
            // An empty file type is none, as in a scan.
            named: named
                .map(|(p, n)| (spelled(p), n.as_deref().filter(|n| !n.is_empty())))
                .collect(),
            files,
        }
    }

    fn families(&self) -> Vec<Family> {
        let mut parent: Vec<usize> = (0..self.done.len()).collect();
        let root = |parent: &[usize], mut unit: usize| {
            while parent[unit] != unit {
                unit = parent[unit];
            }
            unit
        };
        let mut known: HashMap<(bool, String), usize> = HashMap::new();
        for unit in (0..self.done.len()).rev() {
            let photos = self.files[unit].iter().filter(|f| f.role == Role::Photo);
            for photo in photos {
                let from = claims_of(&photo.from).into_iter().map(|c| (false, c));
                // Names in the Trash mean nothing.
                let to = (self.work != Work::Trash).then(|| claims_of(photo.to()));
                let to = to.into_iter().flatten().map(|c| (true, c));
                for claim in from.chain(to) {
                    let other = *known.entry(claim).or_insert(unit);
                    let (a, b) = (root(&parent, unit), root(&parent, other));
                    parent[a.min(b)] = a.max(b);
                    parent[unit] = a.max(b);
                }
            }
        }
        let mut families: Vec<Family> = Vec::new();
        let mut index: HashMap<usize, usize> = HashMap::new();
        for unit in (0..self.done.len()).rev() {
            let family = *index.entry(root(&parent, unit)).or_insert_with(|| {
                families.push(Family {
                    units: Vec::new(),
                    refused: None,
                });
                families.len() - 1
            });
            families[family].units.push(unit);
        }
        families
    }

    fn ids(&self, set: &Set) -> Vec<PhotoId> {
        let units = set.units.iter();
        let ids = units.flat_map(|&unit| &self.done[unit].unit.photos);
        ids.copied().collect()
    }

    /// Whether all that was moved is still there, and nobody came to it.
    fn check(&self, family: &Family, kin: &Kin) -> Result<(), Refusal> {
        for &unit in &family.units {
            let files = &self.files[unit];
            self.check_files(files).map_err(|reason| (unit, reason))?;
            if self.work == Work::Trash {
                continue;
            }
            for photo in files.iter().filter(|f| f.role == Role::Photo) {
                let near = claims_of(photo.to());
                let mut near = near.iter().filter_map(|key| self.near.get(key)).flatten();
                let is_stranger = |entry: &&Entry| {
                    is_photo(name_of(&entry.path))
                        && !self.ends.contains(&spelled(&entry.path))
                        && !self.is_unmoved(kin, &entry.path)
                };
                if near.any(is_stranger) {
                    return Err((unit, JOINED.to_owned()));
                }
            }
        }
        Ok(())
    }

    fn check_files(&self, files: &[Moved]) -> Result<(), String> {
        if files.iter().any(|f| f.to.is_none()) {
            return Err(UNKNOWN_PLACE.to_owned());
        }
        for file in files {
            let ends = [Some(file.from.as_path()), file.to.as_deref()];
            let ends = match self.work {
                Work::Trash => &ends[..1],
                // The originals are not touched, and can be on a card that is gone.
                Work::Copy => &ends[1..],
                _ => &ends[..],
            };
            for path in ends.iter().flatten() {
                if !self.folders.contains(&folder_key(path)) {
                    let folder = path.parent().unwrap_or(Path::new(""));
                    return Err(format!("the folder {} cannot be read", folder.display()));
                }
            }
        }
        if self.work == Work::Trash {
            return Ok(());
        }
        for file in files {
            let name = name_of(file.to());
            let is_photo = file.role == Role::Photo;
            let Some(entry) = self.present.get(&spelled(file.to())) else {
                return Err(if is_photo {
                    GONE.to_owned()
                } else {
                    format!("{name} is no longer there")
                });
            };
            if entry.is_link {
                return Err(format!("{name} is a link"));
            }
            let is_same = |is_same: fn(&Stamp, &Entry) -> bool| {
                file.stamp.is_some_and(|stamp| is_same(&stamp, entry))
            };
            if is_photo && self.work != Work::Copy && !is_same(Stamp::is_file) {
                return Err(REPLACED.to_owned());
            }
            if (is_photo || self.work == Work::Copy) && !is_same(Stamp::is_unchanged) {
                return Err(CHANGED.to_owned());
            }
        }
        Ok(())
    }

    /// Whether `path` was beside the photos before the work and never moved.
    fn is_unmoved(&self, kin: &Kin, path: &Path) -> bool {
        kin.spellings.contains(&spelled(path)) && !self.origins.contains(&key(path))
    }

    /// Each photo of the families that stay, with the reason.
    fn skipped(&self, families: &[Family]) -> Vec<Skipped> {
        let mut found = Vec::new();
        for family in families {
            let Some((cause, reason)) = &family.refused else {
                continue;
            };
            for &unit in &family.units {
                let is_cause = cause.is_none_or(|cause| cause == unit);
                let photos = self.files[unit].iter().filter(|f| f.role == Role::Photo);
                for photo in primaries(&photos.collect::<Vec<_>>()) {
                    let reason = if is_cause { reason } else { TOGETHER };
                    let skipped = Skipped {
                        photo: match self.work {
                            // Its name there says nothing.
                            Work::Trash => photo.from.clone(),
                            _ => photo.to().to_owned(),
                        },
                        reason: reason.to_owned(),
                    };
                    found.push((unit, skipped));
                }
            }
        }
        found.sort_by_key(|(unit, _)| Reverse(*unit));
        found.into_iter().map(|(_, skipped)| skipped).collect()
    }
}

/// The files of a unit, the main one first.
fn moved(unit: usize, done: &Done) -> Vec<Moved> {
    let steps = &done.unit.steps;
    let mut files: Vec<Moved> = Vec::new();
    // A file that stepped aside for a moment has two steps.
    let mut places: HashMap<&Path, usize> = HashMap::new();
    for (index, step) in steps.iter().enumerate() {
        let file = places.remove(step.from.as_path()).unwrap_or_else(|| {
            files.push(Moved {
                from: step.from.clone(),
                to: None,
                role: step.role,
                size: step.size,
                stamp: None,
                unit,
            });
            files.len() - 1
        });
        files[file].to.clone_from(&step.to);
        files[file].stamp = done.stamps.get(index).copied();
        if let Some(to) = &step.to {
            places.insert(to, file);
        }
    }
    if steps.first().is_some_and(|s| s.role != Role::Photo) {
        files.reverse();
    }
    files
}
