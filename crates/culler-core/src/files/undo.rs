use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::rename::{Change, needs, occupied_by, taken, units};
use super::transfer::to_trash;
use super::{
    BASE_COMPANIONS, Entry, FILE_COMPANIONS, FilePlan, Group, Member, NEEDED, Role, Skipped,
    Spellings, Unit, Work, claims, file_key, fold, folder_key, has_extension, is_photo, name_of,
    stem_of, unclear,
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
    /// `None` for one that names none. Leave out those that were not read: undo
    /// can then give one a longer name, which not every program finds. Only a
    /// `NAME.xmp` that was written since the work has to be read.
    pub named: HashMap<PathBuf, Option<String>>,
}

const JOINED: &str = "another photo has the same name now";
const GONE: &str = "it is no longer there";
const CHANGED: &str = "it has changed since";
const REPLACED: &str = "it was changed or replaced since";
const TOGETHER: &str = "another photo that shared its name cannot go back";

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

/// The photos of a family, and the files that were beside them before the work,
/// by what is asked for. A family can have thousands of photos.
struct Kin<'a> {
    photos: Vec<&'a Moved>,
    /// The photos by what they had a claim to, and by what they have one to now.
    old: HashMap<String, Vec<&'a Moved>>,
    new: HashMap<String, Vec<&'a Moved>>,
    beside: HashMap<String, &'a Path>,
    spellings: HashSet<String>,
    /// What the photos have a claim to that were beside these and never moved,
    /// and their base names.
    claimed: HashSet<String>,
    unmoved: HashSet<String>,
}

impl<'a> Kin<'a> {
    /// The photos that `path` can be named after, by the names of `at`.
    fn near<'b>(at: &'b HashMap<String, Vec<&'a Moved>>, path: &Path) -> &'b [&'a Moved] {
        at.get(&place(path)).map_or(&[], Vec::as_slice)
    }
}

/// A photo that can own a `NAME.xmp`: where it is then, and where it is now.
struct Claimant<'a> {
    path: &'a Path,
    now: &'a Path,
}

/// The one of `photos`, all called NAME, that a scan gives `NAME.xmp` to, if that
/// is certain. `named` is what the sidecar says, if it was read.
fn owner<'b, 'a>(
    photos: &'b [Claimant<'a>],
    named: Option<Option<&str>>,
) -> Option<&'b Claimant<'a>> {
    let kind = |c: &Claimant| kind_of(c.path);
    let mut sorted: Vec<&Claimant> = photos.iter().collect();
    sorted.sort_by_cached_key(|c| (fold(name_of(c.path)), c.path));
    let raws = || {
        sorted
            .iter()
            .copied()
            .filter(|c| kind(c) == Some(FileKind::Raw))
    };
    let first_raw = raws().next();
    // The first RAW stands for the JPEG and HEIF files, too.
    let main = |c: &'b Claimant<'a>| match (first_raw, kind(c)) {
        (Some(raw), Some(FileKind::Jpeg | FileKind::Heif)) => raw,
        _ => c,
    };
    let is_same = |a: &Claimant, b: &Claimant| std::ptr::eq(a, b);
    let mains = || sorted.iter().copied().filter(|c| is_same(main(c), c));
    let only = mains().next()?;
    if mains().all(|c| is_same(c, only)) {
        return Some(only);
    }
    let mut eligible: Vec<&Claimant> = match named? {
        Some(named) => {
            let is_named = |c: &&Claimant| has_extension(name_of(c.path), &[named]);
            sorted.iter().copied().filter(is_named).map(main).collect()
        }
        None if first_raw.is_some() => raws().collect(),
        None => sorted,
    };
    eligible.dedup_by(|a, b| is_same(a, b));
    // Of several, the spelling decides, or, if one has both, more than that.
    let first = *eligible.first()?;
    let base = stem_of(name_of(first.path));
    let mut names = HashSet::new();
    let is_clear = eligible
        .iter()
        .all(|c| stem_of(name_of(c.path)) == base && names.insert(fold(name_of(c.path))));
    is_clear.then_some(first)
}

/// Photos of a family that shared a name before the work as well as after it,
/// with all their files.
struct Set {
    units: Vec<usize>,
    group: Group,
    /// The old places of the members.
    to: Vec<PathBuf>,
}

impl Set {
    fn base(&self) -> &str {
        self.to.first().map_or("", |p| stem_of(name_of(p)))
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
            named: named.map(|(p, n)| (spelled(p), n.as_deref())).collect(),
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

    fn kin(&self, family: &Family) -> Kin<'_> {
        let files = family.units.iter().flat_map(|&unit| &self.files[unit]);
        let photos: Vec<&Moved> = files.filter(|f| f.role == Role::Photo).collect();
        let by_claim = |path: fn(&Moved) -> &Path| {
            let mut found: HashMap<String, Vec<&Moved>> = HashMap::new();
            for &photo in &photos {
                for claim in claims_of(path(photo)) {
                    found.entry(claim).or_default().push(photo);
                }
            }
            found
        };
        let units = family.units.iter();
        let beside = units.flat_map(|&unit| &self.done[unit].unit.beside);
        let beside = || beside.clone().map(PathBuf::as_path);
        let is_unmoved = |p: &&Path| is_photo(name_of(p)) && !self.origins.contains(&key(p));
        Kin {
            old: by_claim(|p| &p.from),
            new: by_claim(Moved::to),
            photos,
            beside: beside().map(|p| (key(p), p)).collect(),
            spellings: beside().map(spelled).collect(),
            claimed: beside().filter(is_unmoved).flat_map(claims_of).collect(),
            unmoved: beside().filter(is_unmoved).map(place).collect(),
        }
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
            return Err("it is not known where it is now".to_owned());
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

    /// The photos of `family` with their files, each with its old name or, if it
    /// is new, the one that it is to have.
    fn sets(&self, family: &Family, kin: &Kin) -> Result<Vec<Set>, Refusal> {
        let mut sets: Vec<Set> = Vec::new();
        let mut index: HashMap<[String; 2], usize> = HashMap::new();
        let mut add = |photo: &Moved, member: Member, to: PathBuf| {
            let is_trash = self.work == Work::Trash;
            let now = if is_trash { &photo.from } else { photo.to() };
            let places = [place(&photo.from), place(now)];
            let set = *index.entry(places).or_insert_with(|| {
                sets.push(Set {
                    units: Vec::new(),
                    group: Group {
                        id: PhotoId(0),
                        members: Vec::new(),
                        left: Vec::new(),
                        beside: Vec::new(),
                        unclear: None,
                        with: Vec::new(),
                    },
                    to: Vec::new(),
                });
                sets.len() - 1
            });
            let set = &mut sets[set];
            if !set.units.contains(&photo.unit) {
                set.units.push(photo.unit);
            }
            set.group.members.push(member);
            set.to.push(to);
        };
        let (mut sorted, partners) = parted(&kin.photos);
        sorted.extend(partners);
        for photo in sorted {
            add(photo, self.member(photo), photo.from.clone());
        }
        for &unit in &family.units {
            for file in self.files[unit].iter().filter(|f| f.role != Role::Photo) {
                let near = Kin::near(&kin.old, &file.from).iter().copied();
                let own = || near.clone().filter(|p| p.unit == unit);
                let is_short = |p: &&Moved| place(&p.from) == place(&file.from);
                let is_near = |a: &Path, b: &Path| is_named_after(a, b) || place(a) == place(b);
                let is_trash = self.work == Work::Trash;
                let is_named = |p: &&Moved| is_named_after(&file.from, &p.from);
                // Old and new name can each fit another photo, but not both.
                let fitting = || {
                    own().filter(|p| {
                        is_near(&file.from, &p.from) && (is_trash || is_near(file.to(), p.to()))
                    })
                };
                let owner = fitting().find(is_named).or_else(|| fitting().next());
                let any = || self.files[unit].iter().find(|f| f.role == Role::Photo);
                let owner = owner.or_else(any);
                let Some(owner) = owner else { continue };
                let entry = self.present.get(&spelled(file.to()));
                let is_unchanged = |e: &&Entry| file.stamp.is_some_and(|s| s.is_unchanged(e));
                let mut to = file.from.clone();
                // What it says can decide whose it is.
                if self.work != Work::Trash
                    && is_sidecar(&file.from)
                    && !is_named_after(&file.from, &owner.from)
                    && !entry.is_some_and(is_unchanged)
                {
                    let owners: Vec<&Moved> = own().filter(is_short).collect();
                    let new = self.short(kin, &owners, file.to());
                    to = new.map_err(|e| (unit, e))?.unwrap_or(to);
                }
                add(owner, self.member(file), to);
            }
        }
        if self.work != Work::Trash {
            for entry in self.new_files(kin) {
                let found = self.new_name(kin, entry);
                if let Some((owner, to)) = found? {
                    let member = Member {
                        path: entry.path.clone(),
                        role: if is_sidecar(&entry.path) {
                            Role::Sidecar
                        } else {
                            Role::Companion
                        },
                        size: entry.size,
                    };
                    if self.work == Work::Copy {
                        return Err((owner.unit, CHANGED.to_owned()));
                    }
                    if entry.is_link {
                        let name = name_of(&entry.path);
                        return Err((owner.unit, format!("{name} is a link")));
                    }
                    add(owner, member, to);
                }
            }
        }
        self.check_names(family, &sets)?;
        if !matches!(self.work, Work::Trash | Work::Copy) {
            // They may have to step aside for a moment.
            for set in &sets {
                let names = set.group.renamed(Some("x"), false);
                names.map_err(|reason| (set.units[0], reason))?;
            }
        }
        for set in &mut sets {
            set.group.beside = self.neighbours(&set.group);
        }
        Ok(sets)
    }

    fn member(&self, file: &Moved) -> Member {
        let entry = self.present.get(&spelled(file.to()));
        let stamp = file.stamp.map_or(file.size, |s| s.size);
        Member {
            path: file.to().to_owned(),
            role: file.role,
            size: entry.map_or(stamp, |e| e.size),
        }
    }

    /// Fails if two files would come to one place. Old names can differ only in
    /// letter case, on a drive that allows it.
    fn check_names(&self, family: &Family, sets: &[Set]) -> Result<(), Refusal> {
        let files = family.units.iter().flat_map(|&unit| &self.files[unit]);
        let mut old: HashSet<String> = files.map(|f| spelled(&f.from)).collect();
        let mut seen = HashSet::new();
        let mut new = Vec::new();
        for to in sets.iter().flat_map(|s| &s.to) {
            if old.remove(&spelled(to)) {
                seen.insert(key(to));
            } else {
                new.push(key(to));
            }
        }
        if new.into_iter().all(|key| seen.insert(key)) {
            Ok(())
        } else {
            let reason = "two of its files would get the same name";
            Err((family.units[0], reason.to_owned()))
        }
    }

    /// Files that are named like the photos at their new place, but came there
    /// after them.
    fn new_files(&self, kin: &Kin) -> Vec<&'a Entry> {
        let mut found: Vec<&Entry> = Vec::new();
        let mut seen = HashSet::new();
        let claims = kin.photos.iter().flat_map(|p| claims_of(p.to()));
        for entry in claims.filter_map(|c| self.near.get(&c)).flatten() {
            let is_new = !is_photo(name_of(&entry.path))
                && !self.ends.contains(&spelled(&entry.path))
                && !self.is_unmoved(kin, &entry.path);
            if is_new && seen.insert(&entry.path) {
                found.push(entry);
            }
        }
        found.sort_by_key(|e| (!is_sidecar(&e.path), &e.path));
        found
    }

    /// The photo that a new file goes with, and the name that it gets.
    fn new_name<'b>(
        &self,
        kin: &Kin<'b>,
        entry: &Entry,
    ) -> Result<Option<(&'b Moved, PathBuf)>, Refusal> {
        let path = &entry.path;
        let name = name_of(path);
        let is_base_companion = has_extension(name, &BASE_COMPANIONS);
        let near = Kin::near(&kin.new, path);
        if !is_base_companion {
            if let Some(owner) = near.iter().find(|p| is_named_after(path, p.to())) {
                let ending = &name[stem_of(name).len()..];
                let new = format!("{}{ending}", name_of(&owner.from));
                return Ok(Some((owner, owner.from.with_file_name(new))));
            }
            // The key of the file that it is named after.
            let named = format!("{}/", place(path));
            if kin.beside.contains_key(&named) && !self.origins.contains(&named) {
                return Ok(None);
            }
        }
        let sharing = near.iter().filter(|p| place(p.to()) == place(path));
        let sharing: Vec<&Moved> = sharing.copied().collect();
        let Some(&owner) = primaries(&sharing).first() else {
            return Ok(None);
        };
        if !is_base_companion && !is_sidecar(path) {
            return Ok(None);
        }
        let new = if kin.unmoved.contains(&place(path)) {
            Err(unclear(name))
        } else {
            self.short(kin, &sharing, path)
        };
        match new {
            Ok(Some(new)) => Ok(Some((owner, new))),
            Ok(None) => {
                let ending = &name[stem_of(name).len()..];
                let new = format!("{}{ending}", stem_of(name_of(&owner.from)));
                Ok(Some((owner, owner.from.with_file_name(new))))
            }
            Err(reason) => Err((owner.unit, reason)),
        }
    }

    /// The name for the file at `path`, called `NAME.*` like all of `owners`.
    /// `None` stands for their old base name: nobody else has a claim to it.
    fn short(&self, kin: &Kin, owners: &[&Moved], path: &Path) -> Result<Option<PathBuf>, String> {
        let refused = || unclear(name_of(path));
        let mains = primaries(owners);
        let main = mains.first().ok_or_else(refused)?;
        let base = |p: &Moved| Spellings::key(&folder_key(&p.from), stem_of(name_of(&p.from)));
        if mains.iter().any(|p| base(p) != base(main)) {
            return Err(refused());
        }
        if is_sidecar(path) && self.keeps_owner(kin, path, &main.from) {
            return Ok(None);
        }
        let is_owner = |p: &Moved| owners.iter().any(|o| std::ptr::eq(*o, p));
        let has_others = Kin::near(&kin.old, &main.from).iter().any(|p| !is_owner(p))
            || kin.claimed.contains(&place(&main.from));
        if !has_others {
            return Ok(None);
        }
        // Named after its photo alone, it cannot become another one's.
        let named = self.named.get(&spelled(path)).copied();
        let claimants = self.claimants(kin, path, false);
        let known = owner(&claimants, named).filter(|_| named.is_some());
        let known = known.and_then(|c| {
            let near = Kin::near(&kin.new, path);
            near.iter().copied().find(|p| p.to() == c.now)
        });
        let single = match mains[..] {
            [only] => Some(only),
            _ => None,
        };
        match known.or(single) {
            Some(photo) if is_sidecar(path) => {
                let name = format!("{}.xmp", name_of(&photo.from));
                Ok(Some(photo.from.with_file_name(name)))
            }
            _ => Err(refused()),
        }
    }

    /// The photos with a claim to the base name of `path`: those of the family,
    /// by their old or their new names, and those that stay there.
    fn claimants<'b>(&'b self, kin: &'b Kin, path: &Path, is_old: bool) -> Vec<Claimant<'b>> {
        let at = if is_old { &kin.old } else { &kin.new };
        let own = Kin::near(at, path).iter().map(|p| Claimant {
            path: if is_old { &p.from } else { p.to() },
            now: p.to(),
        });
        let staying = self.near.get(&place(path)).into_iter().flatten();
        let staying = staying
            .filter(|e| is_photo(name_of(&e.path)) && !self.ends.contains(&spelled(&e.path)))
            .map(|e| Claimant {
                path: &e.path,
                now: &e.path,
            });
        own.chain(staying).collect()
    }

    /// Whether the `NAME.xmp` at `path` has the same owner if it goes back as the
    /// `NAME.xmp` of the photo that was at `from`.
    fn keeps_owner(&self, kin: &Kin, path: &Path, from: &Path) -> bool {
        let (now, then) = (
            self.claimants(kin, path, false),
            self.claimants(kin, from, true),
        );
        // `A.CR3.xmp` belongs to `A.CR3`, not to `A.CR3.jpg`.
        let share = |photos: &[Claimant], path| {
            let base = place(path);
            photos.iter().all(|c| place(c.path) == base)
        };
        if !share(&now, path) || !share(&then, from) {
            return false;
        }
        let named = self.named.get(&spelled(path)).copied();
        if let (Some(a), Some(b)) = (owner(&now, named), owner(&then, named)) {
            return a.now == b.now;
        }
        // Whoever it is, it is one of the same photos, with the same extensions.
        let paths = |c: &[Claimant]| c.iter().map(|c| c.now.to_owned()).collect::<HashSet<_>>();
        let is_alike = |photos: &[Claimant]| {
            let mut bases = photos.iter().map(|c| stem_of(name_of(c.path)));
            let first = bases.next();
            bases.all(|base| Some(base) == first)
        };
        paths(&now) == paths(&then) && is_alike(&now) && is_alike(&then)
    }

    /// The files of others that are named like the photos in `group`.
    fn neighbours(&self, group: &Group) -> Vec<PathBuf> {
        let photos = group.members.iter().filter(|m| m.role == Role::Photo);
        let claims = photos.flat_map(|m| claims_of(&m.path));
        let near = claims.filter_map(|c| self.near.get(&c)).flatten();
        let own: HashSet<String> = group.members.iter().map(|m| spelled(&m.path)).collect();
        let near = near.filter(|e| !own.contains(&spelled(&e.path)));
        let mut near: Vec<PathBuf> = near.map(|e| e.path.clone()).collect();
        near.sort_unstable();
        near.dedup();
        near
    }

    /// The units that give the photos their old names. Refuses the families whose
    /// names are taken, and those that would need them to leave.
    fn bring_back(&self, families: &mut [Family], kin: &[Kin], sets: &[Vec<Set>]) -> Vec<Unit> {
        let mut family_of = Vec::new();
        let mut changes: Vec<Change> = Vec::new();
        for (family, sets) in sets.iter().enumerate() {
            for set in sets {
                let folder = set.to.first().map_or(String::new(), |p| folder_key(p));
                let mut change = Change::to(&set.group, set.base(), &folder, set.to.clone());
                change.ids = self.ids(set);
                changes.push(change);
                family_of.push(family);
            }
        }
        let leaving: HashSet<String> = changes
            .iter()
            .flat_map(|c| c.group.members.iter().map(|m| spelled(&m.path)))
            .collect();
        let mut holders: HashMap<String, Vec<&Entry>> = HashMap::new();
        let staying = self.entries.iter().copied();
        for entry in staying.filter(|e| !leaving.contains(&spelled(&e.path))) {
            for key in occupied_by(&entry.path) {
                holders.entry(key).or_default().push(entry);
            }
            if is_sidecar(&entry.path) {
                let stem = stem_of(name_of(&entry.path));
                let spelling = Spellings::key(&folder_key(&entry.path), stem);
                holders
                    .entry(format!("{spelling}//"))
                    .or_default()
                    .push(entry);
            }
        }
        let present: HashSet<String> = self.entries.iter().map(|e| key(&e.path)).collect();
        let lost: Vec<Option<String>> = kin
            .iter()
            .map(|kin| self.lost(kin, &holders, &present))
            .collect();
        for (change, &index) in changes.iter().zip(&family_of) {
            let family = &mut families[index];
            if family.refused.is_none()
                && let Some(reason) = self
                    .obstacle(change, &kin[index], &holders)
                    .or_else(|| lost[index].clone())
            {
                let unit = self.unit_at(family, &change.to[0]);
                family.refused = Some((unit, reason));
            }
        }

        let needs = needs(&changes);
        let mut waiters = vec![Vec::new(); families.len()];
        for (needs, &family) in needs.iter().zip(&family_of) {
            let needed = needs.iter().map(|&need| family_of[need]);
            needed.for_each(|need| waiters[need].push(family));
        }
        let mut open: Vec<usize> = (0..families.len())
            .filter(|&f| families[f].refused.is_some())
            .collect();
        while let Some(family) = open.pop() {
            for &waiter in &waiters[family] {
                if families[waiter].refused.is_none() {
                    families[waiter].refused = Some((None, NEEDED.to_owned()));
                    open.push(waiter);
                }
            }
        }

        // The others do not need any of the refused.
        let mut new = vec![0; changes.len()];
        let mut kept = Vec::new();
        let mut old = Vec::new();
        let mut ties = Vec::new();
        for (index, change) in changes.into_iter().enumerate() {
            if families[family_of[index]].refused.is_some() {
                continue;
            }
            new[index] = kept.len();
            let last = old
                .last()
                .filter(|&&last| family_of[last] == family_of[index]);
            ties.extend(last.map(|&last| (new[last], new[index])));
            kept.push(change);
            old.push(index);
        }
        let needs: Vec<Vec<usize>> = old
            .iter()
            .map(|&index| needs[index].iter().map(|&need| new[need]).collect())
            .collect();
        let listing: Vec<Entry> = self.entries.iter().map(|e| (*e).clone()).collect();
        units(&kept, &needs, &ties, &listing)
    }

    fn unit_at(&self, family: &Family, from: &Path) -> Option<usize> {
        let mut units = family.units.iter().copied();
        units.find(|&unit| self.files[unit].iter().any(|f| f.from == from))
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

    /// Why the photo cannot have its old name, if a file has it, or is named like
    /// it, that was not beside it before.
    fn obstacle(
        &self,
        change: &Change,
        kin: &Kin,
        holders: &HashMap<String, Vec<&Entry>>,
    ) -> Option<String> {
        let is_known = |entry: &Entry| {
            let name = name_of(&entry.path);
            let is_sidecar = has_extension(name, &["xmp"]) || has_extension(name, &FILE_COMPANIONS);
            let owner = entry.path.with_file_name(stem_of(name_of(&entry.path)));
            // One that left with this work, too, cannot be there: what has its
            // name now is new.
            let is_there = |path| {
                let key = key(path);
                kin.beside.contains_key(&key) && !self.origins.contains(&key)
            };
            // Some drives have both `A.jpg` and `A.JPG`. And `A.PSD.xmp` can only
            // belong to the `A.PSD` beside it.
            let is_itself = kin.spellings.contains(&spelled(&entry.path));
            (is_itself && is_there(&entry.path)) || (is_sidecar && is_there(&owner))
        };
        let found = |key: &String| holders.get(key).into_iter().flatten().copied();
        // The file that has the very name says more than one named like it.
        if let Some(entry) = change.new.files.iter().find_map(|file| found(file).next()) {
            return Some(taken(name_of(&entry.path)));
        }
        let spelling = format!("{}//", change.spelling());
        // Also if only the spelling changes: that can decide who gets a sidecar.
        let mut near = change.new.keys().chain([&spelling]).flat_map(found);
        let entry = near.find(|entry| !is_known(entry))?;
        let (name, folder) = (name_of(&entry.path), self.old_folder());
        Some(if is_photo(name) {
            format!("another photo, {name}, is in {folder}")
        } else {
            format!("{name}, which belongs to another photo, is in {folder}")
        })
    }

    /// If a photo that never moved has gone since, its files could now become
    /// those of one that comes back.
    fn lost(
        &self,
        kin: &Kin,
        holders: &HashMap<String, Vec<&Entry>>,
        present: &HashSet<String>,
    ) -> Option<String> {
        let is_gone = |(key, path): &(&String, &&Path)| {
            is_photo(name_of(path)) && !present.contains(*key) && !self.origins.contains(*key)
        };
        let gone = kin.beside.iter().filter(is_gone);
        let name = gone.map(|(_, path)| name_of(path)).min()?;
        let is_left = kin.beside.keys().any(|key| holders.contains_key(key));
        let folder = self.old_folder();
        is_left.then(|| format!("{name} has left {folder}, but not all of its files"))
    }

    fn old_folder(&self) -> &str {
        match self.work {
            Work::Rename => "the folder",
            _ => "the old folder",
        }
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
