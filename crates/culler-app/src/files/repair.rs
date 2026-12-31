//! Puts right what file work left when it was cut off.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use culler_core::file_name_key;
use culler_core::files::{Begun, Found, Repair, Role, Step, Work, repair};

use super::disk::{self, Moment, Problem, folder};
use super::journal::{Left, Record, Started};
use super::prepare::{is_in_trash, photos_in, sidecar_names};
use super::run::{flush_folders, is_gone, remove_sources, rename};
use super::{Tools, is_copy, name};

/// File work that was cut off by a crash, or that could not be put back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leftover {
    /// What to tell the user, one sentence or more each.
    pub lines: Vec<String>,
    /// Whether `repair_leftover` can do anything now.
    pub can_repair: bool,
    /// The files of each photo are together. Only the user does not know yet that
    /// the work did not end.
    pub is_whole: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repaired {
    /// What could not be repaired and why. Empty if all is well.
    pub lines: Vec<String>,
    /// Whether other file work can start. If not, trying again can help, for
    /// example once a drive is connected.
    pub is_over: bool,
}

/// What the journal at `path` says about earlier work. Removes a journal that
/// has nothing to tell. `None` too if another instance of the app is at work.
/// Looks at files on other drives, so do not call it on the window's thread.
pub fn leftover(path: &Path) -> Option<Leftover> {
    let left = match Left::open(path) {
        Ok(left) => left?,
        Err(_) => {
            return Some(Leftover {
                lines: vec![
                    "File work was cut off, and the note about it cannot be read. Look for \
                     photos that are missing or have “(renaming)” in their names."
                        .to_owned(),
                ],
                can_repair: false,
                is_whole: false,
            });
        }
    };
    let record = left.record.as_ref();
    let Some(record) = record.filter(|record| !record.is_done()) else {
        let _ = left.remove();
        return None;
    };
    let view = View::new(record);
    let is_whole = view.is_whole();
    Some(Leftover {
        can_repair: view.can_repair(),
        is_whole,
        lines: if is_whole {
            vec![record.end()]
        } else {
            view.lines()
        },
    })
}

/// The folders that earlier work is about.
pub(super) fn folders(path: &Path) -> Vec<PathBuf> {
    let Ok(Some(Left {
        record: Some(record),
        ..
    })) = Left::open(path)
    else {
        return Vec::new();
    };
    let steps = record.lot.iter().flat_map(|s| &s.begun.unit.steps);
    let ends = steps.flat_map(|step| [Some(step.from.as_path()), step.to.as_deref()]);
    let folders: HashSet<PathBuf> = ends.flatten().map(|end| folder(end).to_owned()).collect();
    folders.into_iter().collect()
}

/// Whether a folder that the repair needs is missing.
pub(super) fn is_away(path: &Path) -> bool {
    let left = Left::open(path).ok().flatten();
    let record = left.and_then(|left| left.record);
    record.is_some_and(|record| away(&record.lot).is_some())
}

/// Whether what the note says can be understood. If not, there is no repair.
pub(super) fn is_readable(path: &Path) -> bool {
    Left::open(path).is_ok()
}

/// Drops the note about earlier work, with the files left as they are. For a
/// user who does not want the repair or has done it by hand. A note that cannot
/// be read is only put aside, under another name in the same folder: it is the
/// one record of where the files are.
pub fn forget_leftover(path: &Path) {
    // Not one that is in use.
    match Left::open(path) {
        Ok(Some(left)) => drop(left.remove()),
        Ok(None) => {}
        Err(_) => put_aside(path),
    }
}

/// Removes the note about earlier work if there is nothing to repair. Returns
/// whether it did. It is not opened twice, so this cannot be another note than
/// the one that was looked at.
pub(super) fn remove_whole(path: &Path) -> bool {
    let Ok(Some(left)) = Left::open(path) else {
        return false;
    };
    let is_whole = |record: &Record| record.is_done() || View::new(record).is_whole();
    left.record.as_ref().is_none_or(is_whole) && left.remove().is_ok()
}

fn put_aside(path: &Path) {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ending = path.extension().unwrap_or_default().to_string_lossy();
    for number in 1..1_000 {
        let aside = path.with_file_name(format!("{stem} (unreadable {number}).{ending}"));
        match disk::rename_with(path, &aside, &|_, _| Ok(())) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            _ => return,
        }
    }
}

/// Brings the files of each photo together again: back to where they were, or,
/// if all are at the new place already, only there. If this is cut off too, it
/// can be called again. Can take as long as copying a photo, so do not call it
/// on the window's thread.
pub fn repair_leftover(path: &Path) -> Repaired {
    repair_with(path, &Tools::default())
}

pub(super) fn repair_with(path: &Path, tools: &Tools) -> Repaired {
    let over = |lines| Repaired {
        lines,
        is_over: true,
    };
    let left = match Left::open(path) {
        Ok(Some(left)) => left,
        Ok(None) => return over(Vec::new()),
        Err(_) => {
            return Repaired {
                lines: vec!["The note about the earlier work cannot be read.".to_owned()],
                is_over: false,
            };
        }
    };
    let Some(record) = &left.record else {
        let _ = left.remove();
        return over(Vec::new());
    };
    if let Some(line) = away(&record.lot) {
        return Repaired {
            lines: vec![line],
            is_over: false,
        };
    }
    let mut lines = Vec::new();
    let mut can_try_again = false;
    let mut add = |result: Result<(), Trouble>| match result {
        Ok(()) => {}
        Err(Trouble::Unclear(line)) => lines.push(line),
        Err(Trouble::Failed(line)) => {
            lines.push(line);
            can_try_again = true;
        }
    };
    for (started, index, temporary) in temporaries(&record.lot) {
        add(settle_temporary(started, index, temporary, tools));
    }
    let view = View::new(record);
    // The last unit first, as it can have the name of one before it.
    let known = known(&record.lot);
    for (started, repair) in view.units.iter().rev() {
        add(carry_out(&started.begun, repair, &known, tools));
    }
    flush_folders(
        record
            .lot
            .iter()
            .flat_map(|started| &started.begun.unit.steps),
    );
    if !can_try_again {
        let _ = left.remove();
    }
    Repaired {
        lines,
        is_over: !can_try_again,
    }
}

/// Every place that the work knows of.
fn known(lot: &[Started]) -> HashSet<PathBuf> {
    let units = lot.iter().map(|started| &started.begun.unit);
    let paths = units.flat_map(|unit| {
        let ends = unit.steps.iter();
        let ends = ends.flat_map(|step| [Some(&step.from), step.to.as_ref()]);
        ends.flatten().chain(&unit.beside)
    });
    paths.map(|path| key(path)).collect()
}

/// The same for all spellings of a name.
fn key(path: &Path) -> PathBuf {
    folder(path).join(file_name_key(path))
}

/// Fails if a photo of the unit has got a sidecar since the work was cut off, at
/// the end of the steps or at their start: moving or removing the photo would
/// part it from what was written there.
fn check_sidecars(begun: &Begun, at_end: bool, known: &HashSet<PathBuf>) -> Result<(), Trouble> {
    let photos = begun.unit.steps.iter().filter(|s| s.role == Role::Photo);
    let places = photos.filter_map(|step| match at_end {
        true => step.to.as_deref(),
        false => Some(step.from.as_path()),
    });
    let is_there = |path: &Path| fs::symlink_metadata(path).is_ok();
    let places = places.filter(|place| !is_in_trash(place) && is_there(place) || !at_end);
    let mut sidecars = places.flat_map(sidecar_names);
    let new = sidecars.find(|path| !known.contains(&key(path)) && is_there(path));
    let Some(new) = new else {
        return Ok(());
    };
    let steps = begun.unit.steps.iter();
    let ends = steps.flat_map(|step| [Some(&step.from), step.to.as_ref()]);
    let ends = ends.flatten().filter(|path| is_there(path));
    let mut ends: Vec<String> = ends.map(|path| path.display().to_string()).collect();
    ends.sort_unstable();
    ends.dedup();
    Err(Trouble::Unclear(format!(
        "{} was written after the work was cut off, so nothing of {} was changed. Its files \
         must be put together by hand: {}.",
        new.display(),
        photo_of(begun),
        ends.join(", ")
    )))
}

enum Trouble {
    /// Nothing more can be done but to tell.
    Unclear(String),
    /// It can work the next time.
    Failed(String),
}

/// What is there of the last lot.
struct View<'a> {
    record: &'a Record,
    /// A folder that is missing. Nothing can be said about any unit then.
    away: Option<String>,
    units: Vec<(&'a Started, Repair)>,
}

impl<'a> View<'a> {
    fn new(record: &'a Record) -> Self {
        let away = away(&record.lot);
        let mut units = Vec::new();
        if away.is_none() {
            let begun: Vec<Begun> = record.lot.iter().map(|s| s.begun.clone()).collect();
            let found = look(&begun);
            let find = |path: &Path| found.get(path).cloned();
            let repairs = repair(&begun, record.work, find);
            units = record.lot.iter().zip(repairs).collect();
        }
        Self {
            record,
            away,
            units,
        }
    }

    fn is_whole(&self) -> bool {
        self.away.is_none()
            && self.units.iter().all(|(_, r)| *r == Repair::Nothing)
            && temporaries(&self.record.lot).next().is_none()
    }

    fn can_repair(&self) -> bool {
        let can_be =
            |repair: &Repair| matches!(repair, Repair::Back { .. } | Repair::InBothPlaces { .. });
        self.away.is_none()
            && (self.units.iter().any(|(_, repair)| can_be(repair))
                || temporaries(&self.record.lot).next().is_some())
    }

    fn lines(&self) -> Vec<String> {
        let (verb, photos) = (self.record.verb(), photos(self.record.photos));
        let mut lines = vec![format!("{verb} of {photos} was cut off.")];
        if let Some(away) = &self.away {
            lines.push(away.clone());
        }
        let half: HashSet<usize> = temporaries(&self.record.lot)
            .map(|(started, ..)| started.begun.index)
            .collect();
        for (started, repair) in &self.units {
            let photo = photo_of(&started.begun);
            match repair {
                Repair::Nothing if half.contains(&started.begun.index) => {
                    lines.push(format!("{photo} was being copied."));
                }
                Repair::Nothing => {}
                Repair::Back { steps, .. } if steps.is_empty() => {
                    lines.push(format!("{photo} was about to be moved."));
                }
                Repair::Back { .. } if is_copy(self.record.work) => {
                    lines.push(format!("{photo} was copied only in part."));
                }
                Repair::Back { .. } => {
                    lines.push(format!("The files of {photo} are in two places."));
                }
                Repair::InBothPlaces { .. } => {
                    lines.push(format!("{photo} was copied, but its original is not gone."));
                }
                Repair::Unclear(places) => lines.push(unclear(&photo, places)),
            }
        }
        lines
    }
}

impl Record {
    fn is_done(&self) -> bool {
        self.lot.is_empty() && self.done >= self.photos
    }

    fn verb(&self) -> &'static str {
        match self.work {
            Work::Move | Work::CopyThenRemove => "Moving",
            Work::Copy => "Copying",
            Work::Rename => "Renaming",
            Work::Trash => "Moving to the Trash",
            Work::NewFolder | Work::RemoveFolder => "Work on folders",
        }
    }

    /// How far it got, for work that needs no repair.
    fn end(&self) -> String {
        let (verb, all) = (self.verb(), photos(self.photos));
        match (self.done, self.lot.is_empty()) {
            (0, true) => format!("{verb} was cut off before the first of {all}."),
            (0, false) => format!(
                "{verb} of {all} was cut off. The files of each photo are together, but maybe \
                 not all photos were done."
            ),
            (done, is_exact) => format!(
                "{verb} was cut off when {}{done} of {all} were done. The files of each photo \
                 are together.",
                if is_exact { "" } else { "at least " }
            ),
        }
    }
}

fn photos(count: usize) -> String {
    match count {
        1 => "1 photo".to_owned(),
        count => format!("{count} photos"),
    }
}

fn unclear(photo: &str, places: &[PathBuf]) -> String {
    let places: Vec<String> = places.iter().map(|p| p.display().to_string()).collect();
    format!(
        "{photo} must be looked at by hand, since files are missing or not as expected: {}. \
         Look in the Trash, too.",
        places.join(", ")
    )
}

fn photo_of(begun: &Begun) -> String {
    let photos = photos_in(&begun.unit);
    let names: Vec<String> = photos.iter().map(|photo| name(photo)).collect();
    names.join(", ")
}

/// The first folder of the lot that is missing, as a sentence.
fn away(lot: &[Started]) -> Option<String> {
    let steps = lot.iter().flat_map(|started| &started.begun.unit.steps);
    let ends = steps.flat_map(|step| [Some(step.from.as_path()), step.to.as_deref()]);
    let folders: HashSet<&Path> = ends.flatten().map(folder).collect();
    let mut missing: Vec<&Path> = folders.into_iter().filter(|f| !f.is_dir()).collect();
    missing.sort_unstable();
    let folder = missing.first()?;
    let names = lot.iter().map(|started| photo_of(&started.begun));
    let mut names: Vec<String> = names.take(3).collect();
    if lot.len() > names.len() {
        names.push("others".to_owned());
    }
    Some(format!(
        "The folder “{}” is missing, and files of some photos may still be there. If it is on a \
         drive, connect that; the app then puts them right. It is about {}.",
        folder.display(),
        names.join(", ")
    ))
}

/// What is under each name in the steps.
fn look(lot: &[Begun]) -> HashMap<PathBuf, Found> {
    let steps = lot.iter().flat_map(|begun| &begun.unit.steps);
    let paths = steps.flat_map(|step| [Some(&step.from), step.to.as_ref()]);
    let paths: HashSet<&PathBuf> = paths.flatten().collect();
    let paths: Vec<PathBuf> = paths.into_iter().cloned().collect();
    let listed = disk::listed_names(&paths);
    let found = paths.into_iter().zip(listed).filter_map(|(path, listed)| {
        let found = Found {
            name: listed.file_name().map(OsString::from).unwrap_or_default(),
            ..found(&path)?
        };
        Some((path, found))
    });
    found.collect()
}

fn found(path: &Path) -> Option<Found> {
    let metadata = fs::symlink_metadata(path).ok()?;
    Some(Found {
        name: OsString::new(),
        // A link or folder is nothing that the work has put there.
        size: if metadata.is_file() {
            metadata.len()
        } else {
            u64::MAX
        },
        file: (metadata.dev(), metadata.ino()),
    })
}

/// The temporary files that are there, with the step that each belongs to.
fn temporaries(lot: &[Started]) -> impl Iterator<Item = (&Started, usize, &Path)> {
    let all = lot.iter().flat_map(|started| {
        let paths = started.temporary.iter().enumerate();
        paths.map(move |(index, path)| (started, index, path.as_path()))
    });
    all.filter(|(_, _, path)| fs::symlink_metadata(path).is_ok())
}

/// Deletes a temporary file, unless it can be the only copy. One that was
/// verified can be: after a power cut, the original can be gone and another photo
/// have its name.
fn settle_temporary(
    started: &Started,
    index: usize,
    temporary: &Path,
    tools: &Tools,
) -> Result<(), Trouble> {
    let step = &started.begun.unit.steps[index];
    let photo = name(&step.from);
    let failed = |problem: Problem| {
        Trouble::Failed(format!("{}: {}", temporary.display(), problem.reason()))
    };
    let hook = |path: &Path| {
        let result = (tools.hook)(Moment::Step, path);
        result.map_err(|error| failed(Problem::new(error, &[path])))
    };
    if found(&step.from).is_some_and(|source| source.size == step.size) {
        hook(temporary)?;
        if started.is_verified {
            match disk::compare(temporary, &step.from, &*tools.hook) {
                Ok(_) => {}
                Err(Problem::Different | Problem::Changed) => {
                    return Err(Trouble::Unclear(format!(
                        "{} is a complete copy of {photo}, but another file has that name now. \
                         Both were left there.",
                        temporary.display()
                    )));
                }
                Err(problem) => return Err(failed(problem)),
            }
        }
        return match fs::remove_file(temporary) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err(failed(Problem::new(error, &[temporary])))
            }
            _ => Ok(()),
        };
    }
    let is_ours = |copy: Found| {
        let number = started.begun.placed.get(index).copied().flatten();
        copy.size == step.size && (copy.size == 0 || number == Some(copy.file.1))
    };
    let is_whole = started.is_verified && found(temporary).is_some_and(is_ours);
    let to = step.to.as_deref().filter(|to| is_gone(to));
    let (true, true, Some(to)) = (is_whole, is_gone(&step.from), to) else {
        return Err(Trouble::Unclear(format!(
            "{photo} is missing or was changed. {} is what was copied of it{}. It was left \
             there.",
            temporary.display(),
            if is_whole { "" } else { ", maybe not all" }
        )));
    };
    // The drive kept that the original was deleted, and not the name of the copy.
    hook(temporary)?;
    let stamp = disk::stamp(temporary).map_err(|e| failed(Problem::new(e, &[temporary])))?;
    rename(temporary, to, &stamp, tools).map_err(failed)
}

fn carry_out(
    begun: &Begun,
    repair: &Repair,
    known: &HashSet<PathBuf>,
    tools: &Tools,
) -> Result<(), Trouble> {
    let photo = photo_of(begun);
    let failed = |path: &Path, problem: Problem| {
        Trouble::Failed(format!(
            "{photo}: {} could not be put back: {}.",
            path.display(),
            problem.reason()
        ))
    };
    match repair {
        Repair::Nothing => Ok(()),
        Repair::Unclear(places) => Err(Trouble::Unclear(unclear(&photo, places))),
        Repair::Back { claims, steps } => {
            check_sidecars(begun, true, known)?;
            for claim in claims {
                (tools.hook)(Moment::Step, claim)
                    .map_err(|e| failed(claim, Problem::new(e, &[claim])))?;
                // Something can have been written into it meanwhile.
                match found(claim) {
                    None => {}
                    Some(file) if file.size == 0 => fs::remove_file(claim)
                        .map_err(|e| failed(claim, Problem::new(e, &[claim])))?,
                    Some(_) => {
                        return Err(Trouble::Unclear(unclear(
                            &photo,
                            std::slice::from_ref(claim),
                        )));
                    }
                }
            }
            for step in steps {
                back(step, tools).map_err(|problem| failed(&step.from, problem))?;
            }
            Ok(())
        }
        Repair::InBothPlaces { to_compare } => {
            check_sidecars(begun, false, known)?;
            finish_move(&photo, to_compare, tools)
        }
    }
}

fn back(step: &Step, tools: &Tools) -> Result<(), Problem> {
    let from_failed = |error| Problem::new(error, &[&step.from]);
    (tools.hook)(Moment::Step, &step.from).map_err(from_failed)?;
    match &step.to {
        Some(to) => {
            let stamp = disk::stamp(&step.from).map_err(from_failed)?;
            rename(&step.from, to, &stamp, tools)
        }
        // A needless copy.
        None => match (tools.trash)(&step.from) {
            Err(_) if !is_gone(&step.from) => Err(Problem::Locked),
            _ => Ok(()),
        },
    }
}

/// All files are at the new place, and these are at the old one, too.
fn finish_move(photo: &str, steps: &[Step], tools: &Tools) -> Result<(), Trouble> {
    let hook = &*tools.hook;
    let both = steps
        .iter()
        .filter_map(|s| Some((s.from.as_path(), s.to.as_deref()?)));
    let both: Vec<(&Path, &Path)> = both.collect();
    let told = |problem: Problem| {
        let places = both.iter().flat_map(|(a, b)| [a, b]);
        let places: Vec<String> = places.map(|p| p.display().to_string()).collect();
        let line = format!(
            "{photo} was copied, but the original is still there: {}. Both were left: {}.",
            problem.reason(),
            places.join(", ")
        );
        match problem {
            Problem::Gone | Problem::Io(_) => Trouble::Failed(line),
            _ => Trouble::Unclear(line),
        }
    };
    let mut placed = Vec::new();
    for (from, to) in &both {
        placed.push(disk::compare(from, to, hook).map_err(told)?);
    }
    let sources: Vec<&Path> = both.iter().map(|(from, _)| *from).collect();
    remove_sources(&sources, &placed, &mut 0).map_err(told)
}
