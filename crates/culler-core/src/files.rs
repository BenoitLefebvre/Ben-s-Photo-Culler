//! Decides what file work does to which file, in which order, and how it is
//! taken back. Nothing here touches the disk.

mod group;
mod rename;
mod repair;
mod transfer;
mod undo;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use unicode_normalization::UnicodeNormalization;

pub use group::{group, groups};
pub use rename::plan_rename;
pub use repair::{Begun, Found, Repair, related, repair};
pub use transfer::{clashes, plan_transfer, plan_trash};
pub use undo::{Done, Folder, Stamp, UNKNOWN_PLACE, plan_undo};

use crate::{PhotoId, file_name_key, kind_of};

/// One file of a folder listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
    /// Drive and file number.
    pub file: (u64, u64),
    pub is_link: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Photo,
    Sidecar,
    Companion,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub path: PathBuf,
    pub role: Role,
    pub size: u64,
}

/// All files of one photo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: PhotoId,
    /// The primary first, then the paired files, the sidecar in use, other
    /// sidecars, and companions.
    pub members: Vec<Member>,
    /// Companions that stay, because another photo has the same base name, and the
    /// video of a Live Photo.
    pub left: Vec<PathBuf>,
    /// Files of others that are named like the photo, `left` among them.
    beside: Vec<PathBuf>,
    unclear: Option<Unclear>,
    /// The other photos that must go together with this one, whose files are
    /// among `members`. Only `distinct` puts photos together.
    with: Vec<(PhotoId, PathBuf)>,
}

/// A sidecar that one of several photos called NAME may own. Left with only some
/// of them, it could become the sidecar of the wrong one, so it goes with all of
/// them or they stay.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Unclear {
    sidecar: Member,
    /// The files of the other photos.
    others: Vec<PathBuf>,
}

impl Unclear {
    fn reason(&self) -> String {
        unclear(name_of(&self.sidecar.path))
    }
}

fn unclear(name: &str) -> String {
    format!("it is not clear which photo {name} belongs to")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Work {
    Move,
    /// A move to another drive.
    CopyThenRemove,
    Copy,
    Rename,
    Trash,
    /// Like `RemoveFolder` one unit without photos, with the folder in `from`.
    NewFolder,
    RemoveFolder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub from: PathBuf,
    /// `None` for the Trash, until the place there is known.
    pub to: Option<PathBuf>,
    pub role: Role,
    pub size: u64,
}

/// The least that happens as a whole: all steps, in this order, or none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    pub photos: Vec<PhotoId>,
    pub steps: Vec<Step>,
    /// The size of all its files together.
    pub bytes: u64,
    /// The units of the same plan, by their index, that must have finished
    /// before this one: they hold a name that it needs. See `can_start`.
    pub needs: Vec<usize>,
    /// The files at the old place that are named like the photo and are not
    /// moved. When the unit is taken back, only these may be there.
    pub beside: Vec<PathBuf>,
}

impl Unit {
    /// Whether the unit may be carried out, given for each unit before it
    /// whether that finished. One that failed, was put back or was itself
    /// passed over did not. If this is `false`, pass the unit over for the
    /// reason `NEEDED`, and go on with the next.
    pub fn can_start(&self, finished: &[bool]) -> bool {
        let is_finished = |&need: &usize| finished.get(need).copied().unwrap_or(false);
        self.needs.iter().all(is_finished)
    }
}

/// Why a unit was passed over because of another one.
pub const NEEDED: &str = "another photo still has the name that it needs";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub photo: PathBuf,
    pub reason: String,
}

impl Skipped {
    fn taken(base: &str) -> String {
        format!("{TAKEN}{base} is already there")
    }

    /// Whether `clashes` counts it: it could go with a number.
    pub fn is_clash(&self) -> bool {
        self.reason.starts_with(TAKEN)
    }
}

const TAKEN: &str = "a photo or sidecar named ";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePlan {
    pub work: Work,
    pub units: Vec<Unit>,
    pub skipped: Vec<Skipped>,
    /// Files of the photos in `units` that stay where they are: companions of
    /// which it is not known to which of several photos they belong, and the videos
    /// of Live Photos.
    pub left: Vec<PathBuf>,
}

/// What of `plan.left` belongs to the photos of these units, each once.
pub fn left_behind<'a>(plan: &FilePlan, units: impl IntoIterator<Item = &'a Unit>) -> Vec<PathBuf> {
    let key = |path: &Path| format!("{}{}", folder_key(path), fold(stem_of(name_of(path))));
    let steps = units.into_iter().flat_map(|unit| &unit.steps);
    let photos = steps.filter(|step| step.role == Role::Photo);
    let photos: HashSet<String> = photos.map(|step| key(&step.from)).collect();
    let mut left = plan.left.clone();
    left.retain(|path| photos.contains(&key(path)));
    left.sort();
    left.dedup();
    left
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OnClash {
    Skip,
    Suffix,
}

/// Files named after a photo's base name: `A.acr`.
const BASE_COMPANIONS: [&str; 4] = ["acr", "thm", "wav", "aae"];
/// Files named after a photo's whole name: `A.CR3.dop`.
const FILE_COMPANIONS: [&str; 2] = ["dop", "pp3"];

/// The video of a Live Photo: `A.MOV` beside `A.HEIC`. It is not the photo that the
/// user has picked, so it stays.
const VIDEO: &str = "mov";

const CHANGED: &str = "its files have just changed; try again";

fn fold(name: &str) -> String {
    file_name_key(Path::new(name))
}

pub(crate) fn is_same_spelling(a: &str, b: &str) -> bool {
    a == b || a.nfc().eq(b.nfc())
}

/// The name of a member. `group` lets only readable names through.
fn name_of(path: &Path) -> &str {
    path.file_name().and_then(|n| n.to_str()).unwrap_or("")
}

fn stem_of(name: &str) -> &str {
    let stem = Path::new(name).file_stem();
    stem.and_then(|s| s.to_str()).unwrap_or("")
}

fn has_extension(name: &str, extensions: &[&str]) -> bool {
    let extension = Path::new(name).extension().and_then(|e| e.to_str());
    extension.is_some_and(|e| extensions.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

fn is_photo(name: &str) -> bool {
    kind_of(Path::new(name)).is_some()
}

/// The folder of `path` as the first part of a key.
fn folder_key(path: &Path) -> String {
    let folder = path.parent().unwrap_or(Path::new(""));
    format!("{}/", folder.display())
}

/// Stands for the file itself. The slash at the end keeps it apart from the
/// claims, so that a file called `A` does not take the base name `A`.
fn file_key(folder: &str, name: &str) -> String {
    format!("{folder}{}/", fold(name))
}

/// The names that sidecars and companions of a file called `name` can be made
/// from, or, if it is one of those itself, that it was made from. Two photos
/// with a claim in common could take each other's files.
fn claims(folder: &str, name: &str) -> Vec<String> {
    let stem = stem_of(name);
    let mut found = Vec::new();
    if name.starts_with('.') {
        // Hidden, such as the `._NAME` that the system keeps beside `NAME`.
    } else if is_photo(name) {
        found.extend([stem, name]);
    } else if has_extension(name, &BASE_COMPANIONS) {
        found.push(stem);
    } else if has_extension(name, &["xmp"]) || has_extension(name, &FILE_COMPANIONS) {
        found.push(stem);
        if is_photo(stem) {
            found.push(stem_of(stem));
        }
    }
    found
        .iter()
        .map(|n| format!("{folder}{}", fold(n)))
        .collect()
}

/// Everything that `name` keeps others from using.
fn occupied(folder: &str, name: &str) -> Vec<String> {
    let mut keys = claims(folder, name);
    keys.push(file_key(folder, name));
    keys
}

/// The names of one photo's files, for comparison.
#[derive(Debug)]
struct Names {
    base: String,
    photos: Vec<String>,
    files: Vec<String>,
}

impl Names {
    fn new<'a>(
        folder: &str,
        base: &str,
        members: &[Member],
        names: impl Iterator<Item = &'a str>,
    ) -> Self {
        let mut found = Self {
            base: format!("{folder}{}", fold(base)),
            photos: Vec::new(),
            files: Vec::new(),
        };
        for (member, name) in members.iter().zip(names) {
            if member.role == Role::Photo {
                found.photos.push(format!("{folder}{}", fold(name)));
            }
            found.files.push(file_key(folder, name));
        }
        found
    }

    fn before(group: &Group) -> Self {
        let names = group.members.iter().map(|m| name_of(&m.path));
        let folder = folder_key(group.primary());
        Self::new(&folder, group.base(), &group.members, names)
    }

    fn keys(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.base)
            .chain(&self.photos)
            .chain(&self.files)
    }
}

/// Whether two photos may have these new names side by side: only as close to
/// each other as they were before.
fn is_compatible(a: (&Names, &Names), b: (&Names, &Names)) -> bool {
    let relation = |a: &Names, b: &Names| {
        [
            a.base == b.base,
            a.photos.contains(&b.base),
            b.photos.contains(&a.base),
        ]
    };
    let before = relation(a.0, b.0);
    let after = relation(a.1, b.1);
    a.1.files.iter().all(|f| !b.1.files.contains(f))
        && after
            .iter()
            .zip(before)
            .all(|(after, before)| before || !after)
}

impl Group {
    fn primary(&self) -> &Path {
        self.members.first().map_or(Path::new(""), |m| &m.path)
    }

    fn base(&self) -> &str {
        stem_of(name_of(self.primary()))
    }

    fn bytes(&self) -> u64 {
        self.members.iter().map(|m| m.size).sum()
    }

    fn ids(&self) -> Vec<PhotoId> {
        let others = self.with.iter().map(|(id, _)| *id);
        std::iter::once(self.id).chain(others).collect()
    }

    /// One for each of its photos.
    fn skipped(&self, reason: impl Into<String>) -> Vec<Skipped> {
        let reason = reason.into();
        let others = self.with.iter().map(|(_, path)| path.as_path());
        std::iter::once(self.primary())
            .chain(others)
            .map(|photo| Skipped {
                photo: photo.to_owned(),
                reason: reason.clone(),
            })
            .collect()
    }

    /// Makes one of photos that must go together.
    fn joined(groups: &[&Group]) -> Group {
        let first = groups[0];
        let sidecars = groups.iter().filter_map(|g| g.unclear.as_ref());
        let mut members: Vec<Member> = Vec::new();
        for role in [Role::Photo, Role::Sidecar, Role::Companion] {
            let own = groups.iter().flat_map(|g| &g.members);
            let shared = sidecars.clone().map(|u| &u.sidecar);
            for member in own.chain(shared).filter(|m| m.role == role) {
                if !members.contains(member) {
                    members.push(member.clone());
                }
            }
        }
        let mut beside: Vec<PathBuf> = groups.iter().flat_map(|g| g.beside.clone()).collect();
        beside.retain(|path| members.iter().all(|m| m.path != *path));
        beside.sort_unstable();
        beside.dedup();
        let others = groups[1..].iter();
        Group {
            id: first.id,
            members,
            left: first.left.clone(),
            beside,
            unclear: None,
            with: others.map(|g| (g.id, g.primary().to_owned())).collect(),
        }
    }

    /// The new names of all members, with `base` in place of the old base name
    /// if one is given. With `is_apart`, `A.xmp` becomes `A.CR3.xmp`; see
    /// `Spellings`. `Err` if two files would then be one.
    fn renamed(&self, base: Option<&str>, is_apart: bool) -> Result<Vec<String>, String> {
        // One that several photos may own must stay beside all of them.
        let is_apart = is_apart && self.with.is_empty();
        let old = fold(self.base());
        let mut names = Vec::new();
        for member in &self.members {
            let mut name = name_of(&member.path).to_owned();
            if let Some(base) = base {
                // Its spelling, and so its length, can differ from the photo's.
                let dots = name.match_indices('.').map(|(i, _)| i);
                let rest = dots.rev().find(|&i| fold(&name[..i]) == old);
                let Some(rest) = rest.map(|i| &name[i..]) else {
                    return Err(format!("{name} is not named after it"));
                };
                name = format!("{base}{rest}");
            }
            if is_apart
                && member.role == Role::Sidecar
                && fold(stem_of(name_of(&member.path))) == old
            {
                let photo: &String = &names[0];
                name = format!("{photo}.xmp");
            }
            names.push(name);
        }
        let mut seen = HashSet::new();
        if !names.iter().all(|n| seen.insert(fold(n))) {
            return Err("two of its files would get the same name".to_owned());
        }
        Ok(names)
    }

    fn paths(&self) -> Vec<PathBuf> {
        self.members.iter().map(|m| m.path.clone()).collect()
    }

    /// The steps from the paths in `from` to those in `to`, both in the order of
    /// the members: the photo last, so that whoever notices it finds everything.
    fn steps(&self, from: &[PathBuf], to: &[PathBuf]) -> Vec<Step> {
        let photos = self
            .members
            .iter()
            .filter(|m| m.role == Role::Photo)
            .count();
        let order = (photos..self.members.len()).chain((0..photos).rev());
        let steps = order
            .filter(|&i| {
                from[i].parent() != to[i].parent()
                    || !is_same_spelling(name_of(&from[i]), name_of(&to[i]))
            })
            .map(|i| Step {
                from: from[i].clone(),
                to: Some(to[i].clone()),
                role: self.members[i].role,
                size: self.members[i].size,
            });
        free_first(steps.collect())
    }
}

/// Finds photos that share a base name spelled differently, and would spell it
/// alike afterwards: `a.CR3` and `A.dng`, both renamed to `B`. The spelling can
/// be all that says whose `A.xmp` is, so that one must be named after its photo
/// alone. A drive that decomposes accents makes spellings alike, too.
#[derive(Default)]
struct Spellings(HashMap<String, HashSet<String>>);

impl Spellings {
    fn key(folder: &str, new: &str) -> String {
        format!("{folder}{}", new.nfc().collect::<String>())
    }

    fn add(&mut self, folder: &str, old: &str, new: &str) {
        let spellings = self.0.entry(Self::key(folder, new)).or_default();
        spellings.insert(old.to_owned());
    }

    fn is_mixed(&self, folder: &str, new: &str) -> bool {
        self.0
            .get(&Self::key(folder, new))
            .is_some_and(|s| s.len() > 1)
    }
}

/// Puts a step that frees a name before the one that needs it: renaming `A` to
/// `A.CR3` turns `A.xmp` into `A.CR3.xmp`, which can be a file of the same photo.
fn free_first(mut steps: Vec<Step>) -> Vec<Step> {
    let key = |path: &Path| file_key(&folder_key(path), name_of(path));
    let mut names: Vec<_> = steps
        .iter()
        .map(|s| (key(&s.from), s.to.as_deref().map(key)))
        .collect();
    let mut ordered = Vec::with_capacity(steps.len());
    while !steps.is_empty() {
        let is_free = |i: usize| {
            let mut others = names.iter().enumerate().filter(|&(j, _)| j != i);
            others.all(|(_, (from, _))| Some(from) != names[i].1.as_ref())
        };
        let next = (0..steps.len()).find(|&i| is_free(i)).unwrap_or(0);
        names.remove(next);
        ordered.push(steps.remove(next));
    }
    ordered
}

/// `groups` without photos named twice or sharing a file with an earlier one.
/// Those that must go together are made one, if all of them are there.
fn distinct<'a>(
    groups: impl IntoIterator<Item = &'a Group>,
    skipped: &mut Vec<Skipped>,
) -> Vec<Group> {
    let mut photos = HashSet::new();
    let mut files = HashSet::new();
    let mut kept: Vec<&Group> = Vec::new();
    for group in groups {
        if group.members.is_empty() || !photos.insert(group.primary()) {
            continue;
        }
        if group.members.iter().any(|m| files.contains(&m.path)) {
            skipped.extend(group.skipped(CHANGED));
            continue;
        }
        files.extend(group.members.iter().map(|m| &m.path));
        kept.push(group);
    }

    let mut families: HashMap<&Path, Vec<&Group>> = HashMap::new();
    for group in &kept {
        if let Some(unclear) = &group.unclear {
            let family = families.entry(&unclear.sidecar.path).or_default();
            family.push(group);
        }
    }
    let mut found = Vec::new();
    for group in kept {
        let Some(unclear) = &group.unclear else {
            found.push(group.clone());
            continue;
        };
        let family = &families[unclear.sidecar.path.as_path()];
        if !unclear.others.iter().all(|other| files.contains(other)) {
            skipped.extend(group.skipped(unclear.reason()));
        } else if family[0].primary() == group.primary() {
            found.push(Group::joined(family));
        }
    }
    found
}
