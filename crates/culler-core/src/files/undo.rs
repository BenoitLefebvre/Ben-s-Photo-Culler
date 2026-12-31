use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use culler_xmp::XmpData;

use super::group::Listing;
use super::rename::{Change, needs, occupied_by, taken, units};
use super::transfer::to_trash;
use super::{
    CHANGED, Entry, FILE_COMPANIONS, FilePlan, Group, Member, NEEDED, Role, Skipped, Spellings,
    Step, Unit, Work, distinct, file_key, fold, folder_key, has_extension, is_photo, name_of,
    stem_of, unclear,
};
use crate::{FileKind, Photo, PhotoId, SharedSidecar, SidecarPath, kind_of, scan};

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
    /// Drive and file number.
    pub file: (u64, u64),
}

const JOINED: &str = "another photo has the same name now";
const GONE: &str = "it is no longer there";

/// The plan that takes `done` back, the last unit first. `listing` has all files
/// that are now in the folders where the photos were and where they are. The
/// Trash need not be listed: that its files are still there must be seen on the
/// disk.
///
/// Sidecars and companions that a photo got since go back with it. What cannot
/// go back is in `skipped`, such as a copy that has changed or a photo whose old
/// name is taken.
pub fn plan_undo(work: Work, done: &[Done], listing: &[Entry]) -> FilePlan {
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
    let past = Past::new(done, &mut plan.skipped);
    let groups = if work == Work::Trash {
        past.in_trash()
    } else {
        past.groups(listing, &mut plan.skipped)
    };
    let groups = distinct(&groups, &mut plan.skipped);
    if work == Work::Copy {
        let now: HashMap<&Path, &Entry> = listing.iter().map(|e| (e.path.as_path(), e)).collect();
        for group in &groups {
            if past.is_unchanged(group, &now) {
                plan.units.push(Unit {
                    photos: past.ids(group),
                    ..to_trash(group)
                });
                plan.left.extend(group.left.iter().cloned());
            } else {
                plan.skipped.extend(group.skipped("it has changed since"));
            }
        }
        return plan;
    }
    past.bring_back(&groups, listing, &mut plan);
    plan
}

/// Where a file was, and where the work put it.
struct Moved {
    from: PathBuf,
    to: PathBuf,
    role: Role,
    size: u64,
    stamp: Option<Stamp>,
    /// Its place in `done`.
    unit: usize,
}

struct Past<'a> {
    done: &'a [Done],
    files: Vec<Moved>,
    /// The files by the key of the place where they were put.
    index: HashMap<String, usize>,
    /// The keys of the places where they were.
    origins: HashSet<String>,
}

/// The base name of `path` with its folder.
fn place(path: &Path) -> String {
    format!("{}{}", folder_key(path), fold(stem_of(name_of(path))))
}

fn key(path: &Path) -> String {
    file_key(&folder_key(path), name_of(path))
}

fn is_short(path: &Path, base: &str) -> bool {
    has_extension(name_of(path), &["xmp"]) && fold(stem_of(name_of(path))) == fold(base)
}

impl<'a> Past<'a> {
    fn new(done: &'a [Done], skipped: &mut Vec<Skipped>) -> Self {
        let mut files: Vec<Moved> = Vec::new();
        for (unit, done) in done.iter().enumerate().rev() {
            let start = files.len();
            let steps = &done.unit.steps;
            if steps.iter().any(|s| s.to.is_none()) {
                let photo = steps.iter().rfind(|s| s.role == Role::Photo);
                skipped.extend(photo.or(steps.first()).map(|step| Skipped {
                    photo: step.from.clone(),
                    reason: "it is not known where it is now".to_owned(),
                }));
                continue;
            }
            // A file that stepped aside for a moment has two steps.
            let mut places: HashMap<&Path, usize> = HashMap::new();
            for (index, step) in steps.iter().enumerate() {
                let Some(to) = &step.to else { continue };
                let stamp = done.stamps.get(index).copied();
                let file = places.remove(step.from.as_path()).unwrap_or_else(|| {
                    files.push(Moved {
                        from: step.from.clone(),
                        to: PathBuf::new(),
                        role: step.role,
                        size: step.size,
                        stamp,
                        unit,
                    });
                    files.len() - 1
                });
                files[file].to.clone_from(to);
                files[file].stamp = stamp;
                places.insert(to, file);
            }
            // The main file comes first in a group, and last or first in a unit.
            let is_first = |s: Option<&Step>| s.is_some_and(|s| s.role == Role::Photo);
            if !is_first(steps.first()) {
                files[start..].reverse();
            }
        }
        Self {
            done,
            index: (0..).zip(&files).map(|(i, f)| (key(&f.to), i)).collect(),
            origins: files.iter().map(|f| key(&f.from)).collect(),
            files,
        }
    }

    fn find(&self, path: &Path) -> Option<&Moved> {
        self.index.get(&key(path)).map(|&index| &self.files[index])
    }

    fn units(&self, group: &Group) -> BTreeSet<usize> {
        let photos = group.members.iter().filter(|m| m.role == Role::Photo);
        photos
            .filter_map(|m| self.find(&m.path))
            .map(|f| f.unit)
            .collect()
    }

    fn ids(&self, group: &Group) -> Vec<PhotoId> {
        let units = self.units(group);
        let ids = units
            .iter()
            .rev()
            .flat_map(|&unit| &self.done[unit].unit.photos);
        ids.copied().collect()
    }

    /// What each unit put in the Trash, whose names there mean nothing.
    fn in_trash(&self) -> Vec<Group> {
        let units = self.files.chunk_by(|a, b| a.unit == b.unit);
        let group = |files: &[Moved]| {
            let mut members: Vec<Member> = files
                .iter()
                .map(|file| Member {
                    path: file.to.clone(),
                    role: file.role,
                    size: file.stamp.map_or(file.size, |s| s.size),
                })
                .collect();
            members.sort_by_key(|m| m.role != Role::Photo);
            Group {
                id: PhotoId(0),
                members,
                left: Vec::new(),
                beside: Vec::new(),
                unclear: None,
                with: Vec::new(),
            }
        };
        units.map(group).collect()
    }

    /// The photos as a scan would find them now, with all their files.
    fn groups(&self, listing: &[Entry], skipped: &mut Vec<Skipped>) -> Vec<Group> {
        let folders: HashSet<String> = self.files.iter().map(|f| folder_key(&f.to)).collect();
        let mut present: BTreeMap<String, Vec<&Entry>> = BTreeMap::new();
        for entry in listing {
            let folder = folder_key(&entry.path);
            if folders.contains(&folder) && !name_of(&entry.path).starts_with('.') {
                present.entry(folder).or_default().push(entry);
            }
        }
        // Each with its unit and the number of its photo files that were moved.
        let mut found: Vec<(usize, usize, Photo)> = Vec::new();
        let mut seen = HashSet::new();
        // The units that still have a photo under some base name.
        let mut owners = HashSet::new();
        for entries in present.into_values() {
            let (sidecars, others): (Vec<&Entry>, Vec<&Entry>) = entries
                .into_iter()
                .partition(|e| has_extension(name_of(&e.path), &["xmp"]));
            let photos = others.into_iter().filter_map(photo).collect();
            let sidecars = sidecars.into_iter().map(|e| e.path.clone()).collect();
            // Which of several photos owns a sidecar is found out from `files`.
            let photos = scan::arrange(photos, sidecars, |_| Err(io::ErrorKind::Other.into()));
            for photo in photos {
                let paths = || std::iter::once(&photo.primary).chain(&photo.paired);
                let files: Vec<&Moved> = paths().filter_map(|p| self.find(p)).collect();
                let Some(file) = files.first() else {
                    continue;
                };
                seen.extend(files.iter().map(|f| f.unit));
                owners.extend(files.iter().map(|f| (f.unit, place(&f.to))));
                // Its spelling was the new one already.
                let beside = &self.done[file.unit].unit.beside;
                let is_unmoved = |path: &PathBuf| beside.iter().any(|b| key(b) == key(path));
                let is_own = |path: &PathBuf| self.find(path).is_some() || is_unmoved(path);
                if !paths().all(is_own) || files.iter().any(|f| f.unit != file.unit) {
                    skipped.push(Skipped {
                        photo: file.to.clone(),
                        reason: JOINED.to_owned(),
                    });
                    continue;
                }
                found.push((file.unit, files.len(), photo));
            }
        }
        for unit in (0..self.done.len()).rev().filter(|u| !seen.contains(u)) {
            let photo = self.files.iter().find(|f| f.unit == unit);
            skipped.extend(photo.map(|file| Skipped {
                photo: file.to.clone(),
                reason: GONE.to_owned(),
            }));
        }
        found.sort_by(|a, b| {
            let order =
                |(unit, _, photo): &(usize, usize, Photo)| (Reverse(*unit), photo.primary.clone());
            order(a).cmp(&order(b))
        });

        // How many photo files each unit put under one base name.
        let mut counts: HashMap<(usize, String), usize> = HashMap::new();
        for file in self.files.iter().filter(|f| f.role == Role::Photo) {
            *counts.entry((file.unit, place(&file.to))).or_default() += 1;
        }
        let shared: HashMap<String, &Moved> = self
            .files
            .iter()
            .filter(|f| has_extension(name_of(&f.to), &["xmp"]))
            .map(|f| (place(&f.to), f))
            .collect();
        let listing = Listing::new(listing);
        let mut groups = Vec::new();
        for (unit, count, mut photo) in found {
            let place = place(&photo.primary);
            if let Some(sidecar) = shared.get(&place) {
                if sidecar.unit != unit {
                    // Without its photo it is nobody's.
                    if owners.contains(&(sidecar.unit, place)) {
                        photo.shared_sidecar = SharedSidecar::Known;
                    }
                } else if counts[&(unit, place)] == count {
                    // Not one of two photos that share it, nobody knows how.
                    photo.shared_sidecar = SharedSidecar::Known;
                    photo.sidecar = SidecarPath {
                        path: sidecar.to.clone(),
                        exists: true,
                    };
                }
            }
            // Only the spelling was changed, beside a photo with a sidecar.
            let sidecar = key(&photo.primary.with_extension("xmp"));
            let mut beside = self.done[unit].unit.beside.iter().map(|p| key(p));
            if beside.any(|b| b == sidecar) && !self.origins.contains(&sidecar) {
                photo.shared_sidecar = SharedSidecar::Known;
            }
            match listing.group(&photo) {
                Ok(group) => groups.push(group),
                Err(reason) => skipped.push(Skipped {
                    photo: photo.primary,
                    reason: if reason == CHANGED {
                        JOINED.to_owned()
                    } else {
                        reason
                    },
                }),
            }
        }
        groups
    }

    /// Whether the copies in `group` are all that is there, as they were made.
    fn is_unchanged(&self, group: &Group, now: &HashMap<&Path, &Entry>) -> bool {
        group.members.iter().all(|member| {
            let stamp = self.find(&member.path).and_then(|f| f.stamp);
            let entry = now.get(member.path.as_path());
            stamp.zip(entry).is_some_and(|(stamp, entry)| {
                stamp.size == entry.size
                    && stamp.modified == entry.modified
                    // exFAT makes up new numbers for empty files.
                    && (stamp.file == entry.file || stamp.size == 0)
            })
        })
    }

    fn bring_back(&self, groups: &[Group], listing: &[Entry], plan: &mut FilePlan) {
        let leaving: HashSet<&Path> = groups
            .iter()
            .flat_map(|g| g.members.iter().map(|m| m.path.as_path()))
            .collect();
        let staying: Vec<&Entry> = listing
            .iter()
            .filter(|e| !leaving.contains(e.path.as_path()))
            .collect();
        // How many photos will have, or have a claim to, each base name.
        let mut claimed: HashMap<String, usize> = HashMap::new();
        // The base names of raw files, which take JPEGs as partners.
        let mut raws = HashSet::new();
        let mut claim = |path: &Path| {
            let (folder, name) = (folder_key(path), name_of(path));
            if kind_of(path) == Some(FileKind::Raw) {
                raws.insert(format!("{folder}{}", fold(stem_of(name))));
            }
            for name in [stem_of(name), name] {
                *claimed
                    .entry(format!("{folder}{}", fold(name)))
                    .or_default() += 1;
            }
        };
        let is_photo_there = |e: &&&Entry| is_photo(name_of(&e.path));
        staying
            .iter()
            .filter(is_photo_there)
            .for_each(|e| claim(&e.path));
        for group in groups {
            let photos = group.members.iter().filter(|m| m.role == Role::Photo);
            // Each pair counts once, since it shares what it has.
            let mut bases = HashSet::new();
            for file in photos.filter_map(|m| self.find(&m.path)) {
                if bases.insert(fold(stem_of(name_of(&file.from)))) {
                    claim(&file.from);
                }
            }
        }

        // The units, and the base names, that miss a photo file.
        let listed = listing.iter().map(|e| e.path.as_path());
        // The Trash is not listed.
        let present: HashSet<String> = listed.chain(leaving.iter().copied()).map(key).collect();
        let photos = self.files.iter().filter(|f| f.role == Role::Photo);
        let lost: HashSet<(usize, String)> = photos
            .filter(|f| !present.contains(&key(&f.to)))
            .map(|f| (f.unit, place(&f.from)))
            .collect();

        let mut changes: Vec<Change> = Vec::new();
        for group in groups {
            match self.change(group, &claimed, &raws, &lost) {
                Ok(change) => changes.push(change),
                Err(reason) => plan.skipped.extend(group.skipped(reason)),
            }
        }
        // A sidecar that may name a lost partner is taken by the last photo beside
        // it. So nobody leaves before it does.
        let lost_units: HashSet<usize> = lost.iter().map(|(unit, _)| *unit).collect();
        let orphans: HashMap<String, &Moved> = self
            .files
            .iter()
            .filter(|f| has_extension(name_of(&f.to), &["xmp"]))
            .filter(|f| lost_units.contains(&f.unit) && present.contains(&key(&f.to)))
            .map(|f| (place(&f.to), f))
            .collect();
        let carried = |changes: &[Change]| -> HashMap<String, usize> {
            let members = |(i, c): (usize, &Change)| {
                let paths = c.group.members.iter().map(|m| key(&m.path));
                paths.map(|key| (key, i)).collect::<Vec<_>>()
            };
            changes.iter().enumerate().flat_map(members).collect()
        };
        let going = carried(&changes);
        changes.retain(|change| {
            let orphan = orphans.get(&place(change.group.primary()));
            let Some(orphan) = orphan.filter(|o| !going.contains_key(&key(&o.to))) else {
                return true;
            };
            let reason = unclear(name_of(&orphan.to));
            plan.skipped.extend(change.group.skipped(reason));
            false
        });
        // Those that cannot go back stay as well.
        let leaving: HashSet<&Path> = changes
            .iter()
            .flat_map(|c| c.group.members.iter().map(|m| m.path.as_path()))
            .collect();
        let staying: Vec<&Entry> = listing
            .iter()
            .filter(|e| !leaving.contains(e.path.as_path()))
            .collect();
        let mut ties = Vec::new();
        let mut last: HashMap<usize, usize> = HashMap::new();
        for (index, change) in changes.iter().enumerate() {
            for unit in self.units(change.group) {
                ties.extend(last.insert(unit, index).map(|other| (other, index)));
            }
        }
        let going = carried(&changes);
        for (index, change) in changes.iter().enumerate() {
            let orphan = orphans.get(&place(change.group.primary()));
            let carrier = orphan.and_then(|o| going.get(&key(&o.to)));
            ties.extend(carrier.filter(|c| **c != index).map(|&c| (c, index)));
        }
        let needs = needs(&changes);
        let refused = self.refused(&changes, &needs, &ties, &staying, listing);

        // The others do not need any of the refused.
        let mut place = vec![None; changes.len()];
        let mut kept = Vec::new();
        let mut kept_needs = Vec::new();
        for ((index, change), reason) in changes.into_iter().enumerate().zip(refused) {
            if let Some(reason) = reason {
                plan.skipped.extend(change.group.skipped(reason));
                continue;
            }
            place[index] = Some(kept.len());
            plan.left.extend(change.group.left.iter().cloned());
            kept.push(change);
            kept_needs.push(&needs[index]);
        }
        let new = |index: &usize| place[*index];
        let needs: Vec<Vec<usize>> = kept_needs
            .into_iter()
            .map(|needs| needs.iter().filter_map(new).collect())
            .collect();
        let ties: Vec<(usize, usize)> = ties
            .iter()
            .filter_map(|(a, b)| new(a).zip(new(b)))
            .collect();
        plan.units = units(&kept, &needs, &ties, listing);
    }

    /// The old names of a photo, and those that new files of it will have.
    fn change<'b>(
        &'b self,
        group: &'b Group,
        claimed: &HashMap<String, usize>,
        raws: &HashSet<String>,
        lost: &HashSet<(usize, String)>,
    ) -> Result<Change<'b>, String> {
        let photos = || group.members.iter().filter(|m| m.role == Role::Photo);
        let origins: Vec<&Moved> = photos().filter_map(|m| self.find(&m.path)).collect();
        let first = origins.first().ok_or(GONE)?;
        let base = stem_of(name_of(&first.from));
        let folder = folder_key(&first.from);
        let now = group.base();
        let keeps_base = folder_key(group.primary()) == folder && fold(now) == fold(base);
        let is_alone = claimed.get(&format!("{folder}{}", fold(base))) <= Some(&1);
        let origin = place(&first.from);
        // Its sidecar may name the type of a partner that is gone, or be that of
        // another photo that is gone.
        let units = self.units(group);
        let is_apart = |sidecar: &Moved| {
            let mut units = units.iter().copied().chain([sidecar.unit]);
            !is_alone && units.any(|unit| lost.contains(&(unit, origin.clone())))
        };
        let mut to = Vec::new();
        for member in &group.members {
            if let Some(file) = self.find(&member.path) {
                if is_short(&file.from, base) && is_apart(file) {
                    if !group.with.is_empty() {
                        return Err(unclear(name_of(&member.path)));
                    }
                    let name = format!("{}.xmp", name_of(&first.from));
                    to.push(first.from.with_file_name(name));
                    continue;
                }
                to.push(file.from.clone());
                continue;
            }
            if keeps_base && (is_alone || !is_short(&member.path, now)) {
                // It may have been there before, spelled as it is.
                to.push(member.path.clone());
                continue;
            }
            let name = name_of(&member.path);
            let stem = fold(stem_of(name));
            let owner = photos().find(|p| fold(name_of(&p.path)) == stem);
            let owner = owner.and_then(|p| self.find(&p.path));
            let ending = &name[stem_of(name).len()..];
            let new = if let Some(owner) = owner {
                format!("{}{ending}", name_of(&owner.from))
            } else if !is_short(&member.path, now) {
                format!("{base}{ending}")
            } else {
                let is_alike = |f: &&Moved| stem_of(name_of(&f.from)) == base;
                match (is_alone, group.with.is_empty()) {
                    (true, true) => format!("{base}.xmp"),
                    // It is known here whose it is, but may not be there.
                    (false, true) => format!("{}.xmp", name_of(&first.from)),
                    (true, false) if origins.iter().all(is_alike) => format!("{base}.xmp"),
                    (_, false) => return Err(unclear(name)),
                }
            };
            to.push(first.from.with_file_name(new));
        }
        // Its old names fitted together, even if they differ only in case.
        let mut seen: HashSet<String> = HashSet::new();
        let pairs = group.members.iter().zip(&to);
        let (old, new): (Vec<_>, Vec<_>) =
            pairs.partition(|(member, to)| self.find(&member.path).is_some_and(|f| f.from == **to));
        seen.extend(old.iter().map(|(_, to)| key(to)));
        // On a drive with `A.xmp` and `a.xmp` a new one can look like the old.
        let places: HashSet<&PathBuf> = to.iter().collect();
        if places.len() < to.len() || !new.iter().all(|(_, to)| seen.insert(key(to))) {
            return Err("two of its files would get the same name".to_owned());
        }
        // Photos that shared a name still did so before the work.
        let is_together = |f: &&Moved| {
            folder_key(&f.from) == folder && fold(stem_of(name_of(&f.from))) == fold(base)
        };
        if !origins.iter().all(is_together) {
            return Err(JOINED.to_owned());
        }
        let kinds = || photos().filter_map(|m| kind_of(&m.path));
        let has_lost_its_raw = kinds().all(|k| k != FileKind::Raw)
            && kinds().any(|k| matches!(k, FileKind::Jpeg | FileKind::Heif))
            && raws.contains(&format!("{folder}{}", fold(base)));
        if has_lost_its_raw {
            return Err(taken(name_of(&first.from)));
        }
        let mut change = Change::to(group, base, &folder, to);
        change.ids = self.ids(group);
        Ok(change)
    }

    /// Why each of `changes` cannot be made.
    fn refused(
        &self,
        changes: &[Change],
        needs: &[Vec<usize>],
        ties: &[(usize, usize)],
        staying: &[&Entry],
        listing: &[Entry],
    ) -> Vec<Option<String>> {
        let present: HashSet<String> = listing.iter().map(|e| key(&e.path)).collect();
        let mut holders: HashMap<String, Vec<&Entry>> = HashMap::new();
        for &entry in staying {
            for key in occupied_by(&entry.path) {
                holders.entry(key).or_default().push(entry);
            }
            let name = name_of(&entry.path);
            if has_extension(name, &["xmp"]) {
                let spelling = Spellings::key(&folder_key(&entry.path), stem_of(name));
                holders
                    .entry(format!("{spelling}//"))
                    .or_default()
                    .push(entry);
            }
        }
        let mut refused: Vec<Option<String>> = changes
            .iter()
            .map(|change| {
                let is_free = self.is_free(change, &holders, &present);
                (!is_free).then(|| taken(change.name()))
            })
            .collect();

        let mut waiters = vec![Vec::new(); changes.len()];
        for (index, needs) in needs.iter().enumerate() {
            needs.iter().for_each(|&need| waiters[need].push(index));
        }
        for &(a, b) in ties {
            waiters[a].push(b);
            waiters[b].push(a);
        }
        let mut open: Vec<usize> = (0..changes.len())
            .filter(|&i| refused[i].is_some())
            .collect();
        while let Some(index) = open.pop() {
            for &waiter in &waiters[index] {
                if refused[waiter].is_none() {
                    refused[waiter] = Some(NEEDED.to_owned());
                    open.push(waiter);
                }
            }
        }
        refused
    }

    /// Whether only files that were beside the photo before have its old name.
    fn is_free(
        &self,
        change: &Change,
        holders: &HashMap<String, Vec<&Entry>>,
        present: &HashSet<String>,
    ) -> bool {
        let units = self.units(change.group);
        let beside = units.iter().flat_map(|&unit| &self.done[unit].unit.beside);
        let spelled = |path: &Path| Spellings::key(&folder_key(path), name_of(path));
        let spellings: HashSet<String> = beside.clone().map(|p| spelled(p)).collect();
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

fn photo(entry: &Entry) -> Option<Photo> {
    Some(Photo {
        id: PhotoId(0),
        primary: entry.path.clone(),
        paired: Vec::new(),
        kind: kind_of(&entry.path)?,
        size: entry.size,
        modified: entry.modified,
        sidecar: SidecarPath {
            path: PathBuf::new(),
            exists: false,
        },
        shared_sidecar: SharedSidecar::None,
        xmp: XmpData::default(),
        captured: None,
        problem: None,
        sidecar_problem: None,
    })
}
