//! Looks at the disk and turns an order into a plan. Changes nothing.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use culler_core::files::{
    Done, Entry, FilePlan, Folder, Group, NEEDED, OnClash, Role, Skipped, Stamp, Step, Unit, Work,
    clashes, groups, plan_rename, plan_transfer, plan_trash, plan_undo,
};
use culler_core::{Photo, PhotoId, composed_path, file_name_key};

use super::disk::{self, Problem, folder};
use super::{CHANGED, CHANGED_ELSEWHERE, How, Order, Prepared, Rejected, Seen, is_copy, name};
use crate::sidecars::bytes_of;

/// What `order` would do to `photos` now.
pub(super) fn prepare(photos: &[Photo], order: &Order, on_clash: OnClash) -> Prepared {
    let result = match order {
        Order::Transfer { to, how } => transfer(photos, to, *how, on_clash),
        Order::Rename(names) => rename(photos, names),
        Order::Trash | Order::TrashRejects => {
            let mut skipped = Vec::new();
            let groups = movable(photos, &sources(photos), true, &mut skipped);
            let protected = groups.iter().filter(|group| {
                let mut files = group.members.iter();
                files.any(|member| is_protected(&member.path))
            });
            Ok(Prepared {
                protected: protected.count(),
                ..prepared(plan_trash(&groups), skipped)
            })
        }
        Order::NewFolder { parent } => new_folder(parent),
        Order::NameFolder { folder, name } => name_folder(folder, name),
        Order::Undo { work, done } => undo(*work, done),
    };
    result.unwrap_or_else(|problem| Prepared {
        problem: Some(problem),
        ..prepared(empty(work_of(order)), Vec::new())
    })
}

/// The work of an order whose plan could not be made.
fn work_of(order: &Order) -> Work {
    match order {
        Order::Transfer { how: How::Move, .. } => Work::Move,
        Order::Transfer { .. } => Work::Copy,
        Order::Rename(_) => Work::Rename,
        Order::Trash | Order::TrashRejects => Work::Trash,
        Order::NewFolder { .. } | Order::NameFolder { .. } => Work::NewFolder,
        Order::Undo { work, .. } => *work,
    }
}

fn empty(work: Work) -> FilePlan {
    FilePlan {
        work,
        units: Vec::new(),
        skipped: Vec::new(),
        left: Vec::new(),
    }
}

/// Whether Windows marks the file as read-only. The other systems have no such
/// mark that lets a file go to the Trash all the same.
fn is_protected(file: &Path) -> bool {
    cfg!(windows) && fs::metadata(file).is_ok_and(|file| file.permissions().readonly())
}

fn prepared(mut plan: FilePlan, mut skipped: Vec<Skipped>) -> Prepared {
    skipped.append(&mut plan.skipped);
    plan.skipped = skipped;
    if plan.work != Work::Trash {
        plan.units.iter_mut().for_each(put_sidecar_first);
    }
    Prepared {
        bytes: plan.units.iter().map(|unit| unit.bytes).sum(),
        plan,
        clashes: 0,
        free: None,
        problem: None,
        protected: 0,
    }
}

/// A rating given at the new place between two steps would make a sidecar there,
/// in the way of the one that is still to come. So that one goes first, then the
/// main file and all others.
fn put_sidecar_first(unit: &mut Unit) {
    if !is_simple(unit) {
        return;
    }
    if unit
        .steps
        .first()
        .is_some_and(|step| step.role != Role::Photo)
    {
        // Planned with the main file last.
        unit.steps.reverse();
    }
    unit.steps.sort_by_key(|step| match step.role {
        Role::Sidecar => 0,
        Role::Photo => 1,
        Role::Companion => 2,
    });
}

/// Whether the steps can be taken in any order. Not if photos take over each
/// other's names within the unit: only the order of the plan works for them.
pub(super) fn is_simple(unit: &Unit) -> bool {
    let key = |path: &Path| (folder(path).to_owned(), file_name_key(path));
    let steps = &unit.steps;
    let starts: HashMap<_, usize> = steps.iter().map(|step| key(&step.from)).zip(0..).collect();
    let is_free = |(index, step): (usize, &Step)| {
        let start = step.to.as_deref().and_then(|to| starts.get(&key(to)));
        start.is_none_or(|start| *start == index)
    };
    starts.len() == steps.len() && steps.iter().enumerate().all(is_free)
}

/// Whether a photo of the unit has got a sidecar that the plan does not know.
/// Without it, the photo would lose what another app has just written.
pub(super) fn has_new_sidecar(unit: &Unit) -> bool {
    let key = |path: &Path| (folder(path).to_owned(), file_name_key(path));
    let steps = unit.steps.iter().map(|step| &step.from);
    let known: HashSet<_> = steps.chain(&unit.beside).map(|path| key(path)).collect();
    let photos = starts(unit).filter(|step| step.role == Role::Photo);
    // Files in the Trash can be named alike by chance.
    let mut photos = photos.filter(|step| !is_in_trash(&step.from));
    photos.any(|step| {
        let mut names = sidecar_names(&step.from).into_iter();
        names.any(|path| !known.contains(&key(&path)) && fs::symlink_metadata(path).is_ok())
    })
}

/// The sidecars for a photo file named `photo` that are not at one of the `known`
/// places: those where the work has put a file, or has still one to take. Another
/// app wrote them after the last look.
///
/// Asked for a name that a photo has just left: the next photo with this name
/// would get them, or nobody. And for one that a photo is about to take.
pub(super) fn new_sidecars_at<'p>(
    photo: &Path,
    known: impl Iterator<Item = &'p PathBuf>,
) -> Vec<PathBuf> {
    if is_in_trash(photo) {
        return Vec::new();
    }
    let names = sidecar_names(photo).into_iter();
    let mut there: Vec<PathBuf> = names
        .filter(|path| fs::symlink_metadata(path).is_ok())
        .collect();
    // Mostly there is none, and that is all it costs.
    if !there.is_empty() {
        let known: HashSet<_> = known.map(|path| place_key(path)).collect();
        there.retain(|path| !known.contains(&place_key(path)));
    }
    there
}

/// The name that the sidecar `new` of the photo file at `photo` has to get to be
/// that of the same file at `other`.
pub(super) fn sidecar_beside(new: &Path, photo: &Path, other: &Path) -> Option<PathBuf> {
    let mut names = sidecar_names(photo).into_iter().zip(sidecar_names(other));
    let fitting = names.find(|(name, _)| place_key(name) == place_key(new));
    fitting.map(|(_, name)| name)
}

/// The same for all spellings of a name.
pub(super) fn place_key(path: &Path) -> (PathBuf, String) {
    (folder(path).to_owned(), file_name_key(path))
}

/// Why a photo of the unit is not to go to the Trash as a reject, if it is not
/// certain that it still is one.
pub(super) fn why_kept(unit: &Unit, rejected: &HashMap<PhotoId, Rejected>) -> Option<&'static str> {
    let is_same = |(file, seen): &(PathBuf, Seen)| {
        let now = disk::stamp(file);
        now.is_ok_and(|now| (now.size, now.modified) == (seen.size, seen.modified))
    };
    unit.photos.iter().find_map(|id| match rejected.get(id) {
        Some(Ok(files)) if files.iter().all(is_same) => None,
        Some(Err(reason)) => Some(*reason),
        _ => Some(CHANGED_ELSEWHERE),
    })
}

/// Where a sidecar of this photo can be.
pub(super) fn sidecar_names(photo: &Path) -> [PathBuf; 2] {
    let long = photo.with_file_name(format!("{}.xmp", name(photo)));
    [photo.with_extension("xmp"), long]
}

/// Every file in the folders of the photos, or why a folder cannot be read.
fn sources(photos: &[Photo]) -> HashMap<PathBuf, Result<Vec<Entry>, String>> {
    let mut found = HashMap::new();
    for photo in photos {
        let folder = folder(&photo.primary);
        if !found.contains_key(folder) {
            found.insert(folder.to_owned(), list(folder));
        }
    }
    found
}

fn list(folder: &Path) -> Result<Vec<Entry>, String> {
    disk::list(folder).map_err(|error| {
        let problem = Problem::new(error, &[&folder.join("x")]);
        format!("“{}” cannot be read: {}", name(folder), problem.reason())
    })
}

/// The photos that can be worked on, with all their files. If they are to leave
/// their place, those that are locked in are left out: finding that out later
/// would mean to put their other files back.
fn movable(
    photos: &[Photo],
    sources: &HashMap<PathBuf, Result<Vec<Entry>, String>>,
    is_leaving: bool,
    skipped: &mut Vec<Skipped>,
) -> Vec<Group> {
    let listing = sources.values().flatten().flatten().cloned();
    let listing: Vec<Entry> = listing.collect();
    let mut locks = Locks::default();
    let mut found = Vec::new();
    for (photo, group) in photos.iter().zip(groups(photos, &listing)) {
        let group = match &sources[folder(&photo.primary)] {
            Err(reason) => Err(reason.clone()),
            Ok(_) => group.and_then(|group| {
                if is_leaving {
                    let members = group.members.iter();
                    locks.check(members.map(|member| member.path.as_path()))?;
                }
                Ok(group)
            }),
        };
        match group {
            Ok(group) => found.push(group),
            Err(reason) => skipped.push(Skipped {
                photo: photo.primary.clone(),
                reason,
            }),
        }
    }
    found
}

/// Remembers which folders can be written.
#[derive(Default)]
struct Locks(HashMap<PathBuf, Option<&'static str>>);

impl Locks {
    fn check<'p>(&mut self, files: impl Iterator<Item = &'p Path>) -> Result<(), String> {
        for file in files {
            if let Err(problem) = disk::check_unlocked(file) {
                return Err(format!("“{}”: {}", name(file), problem.reason()));
            }
            let folder = folder(file);
            let reason = self.0.entry(folder.to_owned()).or_insert_with(|| {
                let result = disk::check_writable(folder);
                result.err().map(|problem| problem.reason())
            });
            if let Some(reason) = reason {
                return Err((*reason).to_owned());
            }
        }
        Ok(())
    }
}

fn transfer(photos: &[Photo], to: &Path, how: How, on_clash: OnClash) -> Result<Prepared, String> {
    if !fs::metadata(to).is_ok_and(|target| target.is_dir()) {
        return Err(format!(
            "The folder “{}” is missing, or its drive was disconnected.",
            name(to)
        ));
    }
    if let Err(problem) = disk::check_writable(to) {
        return Err(match problem {
            Problem::ReadOnly => format!("The drive of “{}” is read-only.", name(to)),
            Problem::Unfit(reason) => format!("“{}”: {reason}.", name(to)),
            _ => format!("Nothing can be added to “{}”: it is locked.", name(to)),
        });
    }

    // The paths alone would not tell: a folder can be reached through a link.
    let mut is_there: HashMap<&Path, bool> = HashMap::new();
    let mut skipped = Vec::new();
    let mut leaving = Vec::new();
    for photo in photos {
        let own = folder(&photo.primary);
        let is_there = is_there
            .entry(own)
            .or_insert_with(|| disk::is_same_folder(own, to).unwrap_or(false));
        if *is_there {
            skipped.push(Skipped {
                photo: photo.primary.clone(),
                reason: "already there".to_owned(),
            });
        } else {
            leaving.push(photo.clone());
        }
    }
    if leaving.is_empty() && !skipped.is_empty() {
        return Err(format!("The photos are already in “{}”.", name(to)));
    }

    let mut folders = is_there.iter().filter(|(_, is_there)| !**is_there);
    let is_near = folders.all(|(own, _)| disk::is_same_drive(own, to).unwrap_or(false));
    let work = match how {
        How::Copy => Work::Copy,
        How::Auto | How::Move if is_near => Work::Move,
        How::Auto => Work::Copy,
        How::Move => Work::CopyThenRemove,
    };
    let is_leaving = work != Work::Copy;
    let groups = movable(&leaving, &sources(&leaving), is_leaving, &mut skipped);
    let target = list(to)?;
    let plan = plan_transfer(&groups, to, &target, work, on_clash);
    let mut found = prepared(plan, skipped);
    found.clashes = clashes(&groups, &target);
    found.free = free(to);
    check_space(&mut found);
    Ok(found)
}

fn free(folder: &Path) -> Option<u64> {
    crate::platform::file::free_space(folder)
}

pub(super) fn check_space(found: &mut Prepared) {
    if let Some(free) = found.free
        && is_copy(found.plan.work)
        && found.bytes > free
    {
        found.problem = Some(format!(
            "There is not enough free space: {} are needed, and {} are free.",
            size(found.bytes),
            size(free)
        ));
    }
}

fn size(bytes: u64) -> String {
    match bytes {
        ..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

fn rename(photos: &[Photo], names: &[(PhotoId, String)]) -> Result<Prepared, String> {
    let sources = sources(photos);
    let mut skipped = Vec::new();
    let groups = movable(photos, &sources, true, &mut skipped);
    let listing: Vec<Entry> = sources.into_values().flatten().flatten().collect();
    match plan_rename(&groups, names, &listing) {
        Ok(plan) => Ok(prepared(plan, skipped)),
        Err(wrong) => {
            skipped.extend(wrong);
            Ok(Prepared {
                problem: Some("Some of the new names cannot be used.".to_owned()),
                ..prepared(empty(Work::Rename), skipped)
            })
        }
    }
}

/// One unit without photos.
fn folder_plan(work: Work, from: PathBuf, to: Option<PathBuf>) -> FilePlan {
    let step = Step {
        from,
        to,
        role: Role::Companion,
        size: 0,
    };
    FilePlan {
        units: vec![Unit {
            photos: Vec::new(),
            steps: vec![step],
            bytes: 0,
            needs: Vec::new(),
            beside: Vec::new(),
        }],
        ..empty(work)
    }
}

fn new_folder(parent: &Path) -> Result<Prepared, String> {
    if let Err(problem) = disk::check_writable(parent) {
        let reason = problem.reason();
        return Err(format!("“{}”: {reason}.", name(parent)));
    }
    let numbered = (2..).map(|number| format!("New folder {number}"));
    let mut names = std::iter::once("New folder".to_owned()).chain(numbered);
    let is_free = |path: &PathBuf| {
        fs::symlink_metadata(path).is_err_and(|error| error.kind() == ErrorKind::NotFound)
    };
    let path = names
        .by_ref()
        .take(10_000)
        .map(|name| parent.join(name))
        .find(is_free)
        .ok_or("There is no free name for a new folder.")?;
    Ok(prepared(
        folder_plan(Work::NewFolder, path, None),
        Vec::new(),
    ))
}

fn name_folder(folder: &Path, new: &str) -> Result<Prepared, String> {
    if new.is_empty() || new.starts_with('.') || new.contains(['/', ':', '\0']) {
        return Err(format!("“{new}” cannot be used as a name."));
    }
    let to = folder.with_file_name(new);
    let is_itself = file_name_key(folder) == file_name_key(&to);
    if !is_itself && fs::symlink_metadata(&to).is_ok() {
        return Err(format!("There is already something named “{new}”."));
    }
    let plan = folder_plan(Work::NewFolder, folder.to_owned(), Some(to));
    Ok(prepared(plan, Vec::new()))
}

/// The folder and the base name, in the form in which names are compared.
fn stem_key(path: &Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default();
    folder(path).join(file_name_key(Path::new(stem)))
}

/// Which file type each sidecar of these photos names, as far as it was written
/// since the work. One that cannot be read is left out.
fn named(
    files: &[Entry],
    photos: &HashSet<PathBuf>,
    stamps: &HashMap<&Path, &Stamp>,
) -> HashMap<PathBuf, Option<String>> {
    let is_sidecar = |file: &&Entry| {
        let extension = file.path.extension().unwrap_or_default();
        extension.eq_ignore_ascii_case("xmp") && photos.contains(&stem_key(&file.path))
    };
    let is_old = |file: &Entry| {
        stamps.get(file.path.as_path()).is_some_and(|stamp| {
            (stamp.size, stamp.modified, stamp.number) == (file.size, file.modified, file.file.1)
        })
    };
    let sidecars = files.iter().filter(is_sidecar).filter(|file| !is_old(file));
    let read = |file: &Entry| {
        let data = culler_xmp::parse(&bytes_of(&file.path)?).ok()?;
        Some((file.path.clone(), data.sidecar_for_extension))
    };
    sidecars.filter_map(read).collect()
}

fn undo(work: Work, done: &[Done]) -> Result<Prepared, String> {
    if matches!(work, Work::NewFolder | Work::RemoveFolder) {
        let mut plan = plan_undo(work, done, &[]);
        for step in plan.units.iter_mut().flat_map(|unit| &mut unit.steps) {
            // It has its last name.
            if let Some(to) = step.to.take() {
                step.from = to;
            }
        }
        return Ok(prepared(plan, Vec::new()));
    }
    let steps = || done.iter().flat_map(|done| &done.unit.steps);
    // Photos that came out of the Trash go back there by way of macOS, which
    // decides on their place. For the plan that is as with copies.
    let is_from_trash = work == Work::Move && steps().any(|step| is_in_trash(&step.from));
    let work = if is_from_trash { Work::Copy } else { work };

    let mut paths = HashSet::new();
    for step in steps() {
        paths.insert(folder(&step.from));
        if work != Work::Trash {
            paths.extend(step.to.as_deref().map(folder));
        }
    }
    let stamps = done.iter().flat_map(|done| {
        let ends = done.unit.steps.iter().map(|step| step.to.as_deref());
        ends.zip(&done.stamps)
    });
    let stamps: HashMap<&Path, &Stamp> = stamps.filter_map(|(to, s)| Some((to?, s))).collect();
    let photos = steps().filter(|step| step.role == Role::Photo);
    let photos: HashSet<PathBuf> = photos
        .filter_map(|step| Some(stem_key(step.to.as_deref()?)))
        .collect();
    let folders = paths.into_iter().filter_map(|path| {
        let files = if is_in_trash(path) {
            Vec::new()
        } else {
            disk::list(path).ok()?
        };
        let path = path.to_owned();
        let named = named(&files, &photos, &stamps);
        Some(Folder { path, files, named })
    });
    let folders: Vec<Folder> = folders.collect();
    let plan = plan_undo(work, done, &folders);

    // By the places of the copies.
    let is_copied = work == Work::Copy && !is_from_trash;
    let originals = steps().filter(|step| step.role == Role::Photo);
    let originals: HashMap<PathBuf, &Step> = originals
        .filter_map(|step| Some((composed_path(step.to.as_deref()?), step)))
        .collect();

    let mut locks = Locks::default();
    let is_leaving = plan.work != Work::Copy;
    let plan = without(plan, |unit| {
        let files: Vec<&Path> = starts(unit).map(|step| step.from.as_path()).collect();
        if is_copied {
            for step in starts(unit).filter(|step| step.role == Role::Photo) {
                let original = originals.get(&composed_path(&step.from)).copied();
                check_original(original, stamps.get(step.from.as_path()).copied())?;
            }
        }
        if work == Work::Trash {
            for file in &files {
                check_in_trash(file, stamps.get(file).copied())?;
            }
        }
        if is_leaving {
            locks.check(files.into_iter())?;
        }
        Ok(())
    });
    let mut found = prepared(plan, Vec::new());
    if let Some(step) = found.plan.units.first().and_then(|unit| unit.steps.first()) {
        found.free = step.to.as_deref().and_then(|to| free(folder(to)));
    }
    check_space(&mut found);
    Ok(found)
}

pub(crate) fn is_in_trash(path: &Path) -> bool {
    crate::platform::file::is_in_trash(path)
}

/// A copy goes to the Trash only while its original is there: photos of one camera
/// often have the same size, but not the same time. `copy` is as it was made.
fn check_original(step: Option<&Step>, copy: Option<&Stamp>) -> Result<(), String> {
    /// Some drives keep only every other second.
    const TOLERANCE: Duration = Duration::from_secs(2);
    let is_there = |step: &Step, copy: &Stamp| {
        disk::stamp(&step.from).is_ok_and(|now| {
            let apart = now.modified.duration_since(copy.modified);
            let apart = apart.unwrap_or_else(|earlier| earlier.duration());
            now.size == step.size && apart <= TOLERANCE
        })
    };
    match step.zip(copy) {
        Some((step, copy)) if is_there(step, copy) => Ok(()),
        _ => Err("its original is not where it was, so this can be the only one".to_owned()),
    }
}

/// The planning cannot see into the Trash.
fn check_in_trash(file: &Path, stamp: Option<&Stamp>) -> Result<(), String> {
    match disk::stamp(file) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            Err(crate::words::own("it is no longer in the Trash").to_owned())
        }
        Err(error) => Err(Problem::new(error, &[file]).reason().to_owned()),
        // The number of an empty file does not last on every drive.
        Ok(now) if stamp.is_some_and(|stamp| disk::is_same_state(stamp, &now)) => Ok(()),
        Ok(_) => Err("it has changed since".to_owned()),
    }
}

/// The plan without the units that `check` refuses and those that need them.
fn without(plan: FilePlan, mut check: impl FnMut(&Unit) -> Result<(), String>) -> FilePlan {
    let mut places: Vec<Option<usize>> = Vec::new();
    let mut units = Vec::new();
    let mut skipped = plan.skipped;
    for mut unit in plan.units {
        let needs: Option<Vec<usize>> = unit.needs.iter().map(|&need| places[need]).collect();
        let result = match needs {
            Some(needs) => {
                unit.needs = needs;
                check(&unit)
            }
            None => Err(NEEDED.to_owned()),
        };
        match result {
            Ok(()) => {
                places.push(Some(units.len()));
                units.push(unit);
            }
            Err(reason) => {
                places.push(None);
                skipped.extend(photos_in(&unit).into_iter().map(|photo| Skipped {
                    photo,
                    reason: reason.clone(),
                }));
            }
        }
    }
    FilePlan {
        units,
        skipped,
        ..plan
    }
}

/// The steps of a unit whose files are there before it. Those that come from a
/// parking name are not: an earlier step puts the file there.
fn starts(unit: &Unit) -> impl Iterator<Item = &Step> {
    let mut ends = HashSet::new();
    unit.steps.iter().filter(move |step| {
        let is_start = !ends.contains(step.from.as_path());
        ends.extend(step.to.as_deref());
        is_start
    })
}

/// The photo files of a unit where they are before it, or the folder.
pub(super) fn photos_in(unit: &Unit) -> Vec<PathBuf> {
    let is_photo = |step: &&Step| step.role == Role::Photo || unit.photos.is_empty();
    let photos = starts(unit).filter(is_photo);
    photos.map(|step| step.from.clone()).collect()
}

/// Fails unless each file that the unit starts from is there and has the size
/// that it is planned with: a repair recognizes it by that. Returns a stamp for
/// each step.
pub(super) fn before(unit: &Unit) -> Result<Vec<Stamp>, (String, bool)> {
    let mut stamps: Vec<Stamp> = Vec::new();
    // What the steps so far have put at a path.
    let mut there: HashMap<&Path, Stamp> = HashMap::new();
    for (index, step) in unit.steps.iter().enumerate() {
        if let Some((to, stamp)) = index
            .checked_sub(1)
            .and_then(|last| Some((unit.steps[last].to.as_deref()?, stamps[last])))
        {
            there.insert(to, stamp);
        }
        if let Some(stamp) = there.get(step.from.as_path()) {
            stamps.push(*stamp);
            continue;
        }
        match disk::stamp(&step.from) {
            Ok(stamp) if stamp.size == step.size => stamps.push(stamp),
            Ok(_) => return Err((CHANGED.to_owned(), false)),
            Err(error) => {
                return Err(match Problem::new(error, &[&step.from]) {
                    Problem::Io(error) if error.kind() == ErrorKind::NotFound => {
                        (CHANGED.to_owned(), false)
                    }
                    problem => (problem.reason().to_owned(), problem.ends_all()),
                });
            }
        }
    }
    Ok(stamps)
}
