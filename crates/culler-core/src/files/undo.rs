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
}

const JOINED: &str = "another photo has the same name now";
const GONE: &str = "it is no longer there";
const CHANGED: &str = "it has changed since";
const REPLACED: &str = "this photo was replaced by another one with the same name";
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
    let mut sets = Vec::new();
    for family in &mut families {
        let found = past.check(family).and_then(|()| past.sets(family));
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
        plan.units = past.bring_back(&mut families, &sets);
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
    let is_partner = |photo: &Moved| {
        let kind = kind_of(&photo.from);
        matches!(kind, Some(FileKind::Jpeg | FileKind::Heif))
            && photos.iter().any(|raw| {
                raw.unit == photo.unit && is_raw(raw) && place(&raw.from) == place(&photo.from)
            })
    };
    let mut found: Vec<&Moved> = photos.iter().copied().filter(|p| !is_partner(p)).collect();
    found.sort_by_key(|p| !is_raw(p));
    found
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
        Self {
            work,
            done,
            folders: listing.iter().map(folder).collect(),
            present: entries.iter().map(|e| (spelled(&e.path), *e)).collect(),
            entries,
            near,
            ends: files.iter().flatten().map(|f| spelled(f.to())).collect(),
            origins: files.iter().flatten().map(|f| key(&f.from)).collect(),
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

    fn photos(&self, family: &Family) -> Vec<&Moved> {
        let files = family.units.iter().flat_map(|&unit| &self.files[unit]);
        files.filter(|f| f.role == Role::Photo).collect()
    }

    fn ids(&self, set: &Set) -> Vec<PhotoId> {
        let units = set.units.iter();
        let ids = units.flat_map(|&unit| &self.done[unit].unit.photos);
        ids.copied().collect()
    }

    /// Whether all that was moved is still there, and nobody came to it.
    fn check(&self, family: &Family) -> Result<(), Refusal> {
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
                        && !self.is_unmoved(family, &entry.path)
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
            let ends = &ends[..if self.work == Work::Trash { 1 } else { 2 }];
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
    fn is_unmoved(&self, family: &Family, path: &Path) -> bool {
        let mut beside = self.beside(family).map(|b| spelled(b));
        beside.any(|b| b == spelled(path)) && !self.origins.contains(&key(path))
    }

    fn beside(&self, family: &Family) -> impl Iterator<Item = &'a PathBuf> {
        let done = self.done;
        let units = family.units.clone().into_iter();
        units.flat_map(|unit| &done[unit].unit.beside)
    }

    /// The photos of `family` with their files, each with its old name or, if it
    /// is new, the one that it is to have.
    fn sets(&self, family: &Family) -> Result<Vec<Set>, Refusal> {
        let photos = self.photos(family);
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
        let mut sorted = primaries(&photos);
        let is_primary = |p: &Moved| sorted.iter().any(|s| std::ptr::eq(*s, p));
        let partners: Vec<&Moved> = photos.iter().copied().filter(|p| !is_primary(p)).collect();
        sorted.extend(partners);
        for photo in sorted {
            add(photo, self.member(photo), photo.from.clone());
        }
        for &unit in &family.units {
            for file in self.files[unit].iter().filter(|f| f.role != Role::Photo) {
                let own = || photos.iter().copied().filter(|p| p.unit == unit);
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
                let owner = owner.or_else(|| own().next());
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
                    let new = self.short(family, &photos, &owners, file.to());
                    to = new.map_err(|e| (unit, e))?.unwrap_or(to);
                }
                add(owner, self.member(file), to);
            }
        }
        if self.work != Work::Trash {
            for entry in self.new_files(family, &photos) {
                let found = self.new_name(family, &photos, entry);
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
    fn new_files(&self, family: &Family, photos: &[&Moved]) -> Vec<&'a Entry> {
        let mut found: Vec<&Entry> = Vec::new();
        let mut seen = HashSet::new();
        let claims = photos.iter().flat_map(|p| claims_of(p.to()));
        for entry in claims.filter_map(|c| self.near.get(&c)).flatten() {
            let is_new = !is_photo(name_of(&entry.path))
                && !self.ends.contains(&spelled(&entry.path))
                && !self.is_unmoved(family, &entry.path);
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
        family: &Family,
        photos: &[&'b Moved],
        entry: &Entry,
    ) -> Result<Option<(&'b Moved, PathBuf)>, Refusal> {
        let path = &entry.path;
        let name = name_of(path);
        let is_base_companion = has_extension(name, &BASE_COMPANIONS);
        if !is_base_companion {
            if let Some(owner) = photos.iter().find(|p| is_named_after(path, p.to())) {
                let ending = &name[stem_of(name).len()..];
                let new = format!("{}{ending}", name_of(&owner.from));
                return Ok(Some((owner, owner.from.with_file_name(new))));
            }
            let mut unmoved = self.beside(family).filter(|b| self.is_unmoved(family, b));
            if unmoved.any(|b| is_named_after(path, b)) {
                return Ok(None);
            }
        }
        let sharing = photos.iter().filter(|p| place(p.to()) == place(path));
        let sharing: Vec<&Moved> = sharing.copied().collect();
        let Some(&owner) = primaries(&sharing).first() else {
            return Ok(None);
        };
        if !is_base_companion && !is_sidecar(path) {
            return Ok(None);
        }
        let is_shared = self
            .beside(family)
            .any(|b| is_photo(name_of(b)) && self.is_unmoved(family, b) && place(b) == place(path));
        let new = if is_shared {
            Err(unclear(name))
        } else {
            self.short(family, photos, &sharing, path)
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
    fn short(
        &self,
        family: &Family,
        photos: &[&Moved],
        owners: &[&Moved],
        path: &Path,
    ) -> Result<Option<PathBuf>, String> {
        let refused = || unclear(name_of(path));
        let mains = primaries(owners);
        let main = mains.first().ok_or_else(refused)?;
        let base = |p: &Moved| Spellings::key(&folder_key(&p.from), stem_of(name_of(&p.from)));
        if mains.iter().any(|p| base(p) != base(main)) {
            return Err(refused());
        }
        let is_claimed = |photo: &Path| claims_of(photo).contains(&place(&main.from));
        let is_owner = |p: &Moved| owners.iter().any(|o| std::ptr::eq(*o, p));
        let has_others = photos.iter().any(|p| !is_owner(p) && is_claimed(&p.from))
            || self
                .beside(family)
                .any(|b| is_photo(name_of(b)) && !self.origins.contains(&key(b)) && is_claimed(b));
        match (has_others, mains.len()) {
            (false, _) => Ok(None),
            // It is known here whose it is, but may not be there.
            (true, 1) if is_sidecar(path) => {
                let name = format!("{}.xmp", name_of(&main.from));
                Ok(Some(main.from.with_file_name(name)))
            }
            (true, _) => Err(refused()),
        }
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
    fn bring_back(&self, families: &mut [Family], sets: &[Vec<Set>]) -> Vec<Unit> {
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
        for (change, &family) in changes.iter().zip(&family_of) {
            let family = &mut families[family];
            if family.refused.is_none() && !self.is_free(change, family, &holders, &present) {
                let unit = self.unit_at(family, &change.to[0]);
                family.refused = Some((unit, taken(change.name())));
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
                        photo: photo.to().to_owned(),
                        reason: reason.to_owned(),
                    };
                    found.push((unit, skipped));
                }
            }
        }
        found.sort_by_key(|(unit, _)| Reverse(*unit));
        found.into_iter().map(|(_, skipped)| skipped).collect()
    }

    /// Whether only files that were beside the photo before have its old name.
    fn is_free(
        &self,
        change: &Change,
        family: &Family,
        holders: &HashMap<String, Vec<&Entry>>,
        present: &HashSet<String>,
    ) -> bool {
        let beside = self.beside(family);
        let spellings: HashSet<String> = beside.map(|p| spelled(p)).collect();
        let beside = self.beside(family);
        let beside: HashMap<String, &Path> = beside.map(|p| (key(p), p.as_path())).collect();
        let is_known = |entry: &Entry| {
            let name = name_of(&entry.path);
            let is_sidecar = has_extension(name, &["xmp"]) || has_extension(name, &FILE_COMPANIONS);
            let owner = entry.path.with_file_name(stem_of(name_of(&entry.path)));
            // One that left with this work, too, cannot be there: what has its
            // name now is new.
            let is_there = |path| {
                let key = key(path);
                beside.contains_key(&key) && !self.origins.contains(&key)
            };
            // Some drives have both `A.jpg` and `A.JPG`. And `A.PSD.xmp` can only
            // belong to the `A.PSD` beside it.
            let is_itself = spellings.contains(&spelled(&entry.path));
            (is_itself && is_there(&entry.path)) || (is_sidecar && is_there(&owner))
        };
        let spelling = format!("{}//", change.spelling());
        // Also if only the spelling changes: that can decide who gets a sidecar.
        let mut near = change
            .new
            .keys()
            .chain([&spelling])
            .flat_map(|key| holders.get(key).into_iter().flatten());
        if !near.all(|entry| is_known(entry)) {
            return false;
        }
        if change
            .new
            .files
            .iter()
            .any(|file| holders.contains_key(file))
        {
            return false;
        }
        // If one of the photos there has gone since, its files could now become
        // those of this one.
        let is_gone = |(key, path): (&String, &&Path)| {
            is_photo(name_of(path)) && !present.contains(key) && !self.origins.contains(key)
        };
        let is_left = |key: &String| holders.contains_key(key);
        !beside.iter().any(is_gone) || !beside.keys().any(is_left)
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
