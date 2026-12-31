//! Carries a plan out.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::ops::Range;
use std::panic::resume_unwind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use culler_core::files::{Done, FilePlan, NEEDED, Role, Skipped, Stamp, Step, Unit, Work};
use culler_core::{Photo, PhotoId};

use super::disk::{self, Copied, Moment, Placed, Problem, folder};
use super::journal::Journal;
use super::prepare::{before, has_new_sidecar, is_simple, photos_in};
use super::{
    CHANGED, FileEvent, INTERNAL, Lot, Mover, Moves, Outcome, STOPPED, Tools, is_copy, name, repair,
};

/// How many photos the journal is flushed for at once. A copy is slow enough to
/// have a lot of its own.
const LOT: usize = 256;

const NO_JOURNAL: &str =
    "the note that is needed to repair file work after a crash cannot be written";
const UNREPAIRED: &str = "earlier file work is not finished or must be repaired first";
const NOT_REMOVED: &str = "it was copied, but the original is still there";
const BROKEN: &str = "the files of another photo could not be put back";

pub(super) struct Runner<'a> {
    pub tools: &'a Tools,
    pub stop: &'a AtomicBool,
    /// `None` for work on folders, and once the wait for a lot was stopped.
    pub mover: Option<Mover>,
    /// As they were when they were last asked for.
    pub photos: HashMap<PhotoId, Photo>,
    settle: Settle<'a>,
    pub events: &'a dyn Fn(FileEvent),
    pub outcome: Outcome,
    /// For each unit of the plan, once it is reported, whether it was done.
    finished: Vec<Option<bool>>,
    /// Why all the rest is not done.
    end: Option<String>,
}

/// Waits until the photos can be moved. `None` if that was stopped.
pub(super) type Settle<'a> = &'a mut dyn FnMut(Mover) -> Option<(Vec<Photo>, Mover)>;

/// Why a unit was not done.
struct Failure {
    reason: String,
    ends_all: bool,
    /// Its files are in two places.
    is_broken: bool,
    /// If all of it was copied.
    copied: Option<Box<Done>>,
}

impl From<Problem> for Failure {
    fn from(problem: Problem) -> Self {
        Self::new(problem.reason(), problem.ends_all())
    }
}

impl Failure {
    fn new(reason: impl Into<String>, ends_all: bool) -> Self {
        Self {
            reason: reason.into(),
            ends_all,
            is_broken: false,
            copied: None,
        }
    }
}

/// Where a file was before the unit and where it is now. `None` if it is in the
/// Trash and macOS did not say where.
type Places = Vec<(PathBuf, Option<PathBuf>)>;

impl<'a> Runner<'a> {
    pub fn new(
        work: Work,
        tools: &'a Tools,
        stop: &'a AtomicBool,
        settle: Settle<'a>,
        events: &'a dyn Fn(FileEvent),
    ) -> Self {
        Self {
            tools,
            stop,
            mover: None,
            photos: HashMap::new(),
            settle,
            events,
            outcome: Outcome {
                work,
                done: Vec::new(),
                copied: Vec::new(),
                failed: Vec::new(),
                is_stopped: false,
                needs_repair: false,
            },
            finished: Vec::new(),
            end: None,
        }
    }

    /// If this panics, call `give_up`.
    pub fn carry_out(&mut self, plan: &FilePlan, journal: &Path) {
        self.finished = vec![None; plan.units.len()];
        if matches!(plan.work, Work::NewFolder | Work::RemoveFolder) {
            return self.folders(plan);
        }
        if plan.units.is_empty() {
            return;
        }
        let mut journal = match self.begin(plan, journal) {
            Ok(journal) => journal,
            Err(reason) => return self.fail_rest(plan, reason),
        };
        let size = if is_copy(plan.work) { 1 } else { LOT };
        for start in (0..plan.units.len()).step_by(size) {
            if self.end.is_none() && self.stop.load(Ordering::Relaxed) {
                self.stopped();
            }
            // Before the first lot, that was done already.
            if self.end.is_none() && start > 0 {
                self.settle();
            }
            if self.end.is_some() {
                break;
            }
            let Some(mover) = self.mover.take() else {
                self.end = Some(INTERNAL.to_owned());
                break;
            };
            if is_copy(plan.work) {
                self.copy(&mut journal, &mover, plan, start);
            } else {
                let lot = start..plan.units.len().min(start + size);
                self.lot(&mut journal, &mover, plan, lot);
            }
            self.mover = Some(mover);
        }
        if let Some(reason) = self.end.clone() {
            self.fail_rest(plan, &reason);
        }
        if !self.outcome.needs_repair {
            // If it stays, it says that nothing is left to do.
            let _ = journal.remove();
        }
    }

    fn settle(&mut self) {
        let settled = self.mover.take().and_then(|mover| (self.settle)(mover));
        let Some((photos, mover)) = settled else {
            return self.stopped();
        };
        self.photos.extend(photos.into_iter().map(|p| (p.id, p)));
        self.mover = Some(mover);
    }

    fn begin(&self, plan: &FilePlan, path: &Path) -> Result<Journal<'a>, &'static str> {
        let photos = plan.units.iter().map(|unit| unit.photos.len()).sum();
        let begin = || Journal::begin(path, plan.work, photos, &*self.tools.hook);
        let begun = begin().or_else(|error| {
            // One that has nothing to repair is removed by looking at it.
            if error.kind() == ErrorKind::AlreadyExists && repair::leftover(path).is_none() {
                begin()
            } else {
                Err(error)
            }
        });
        begun.map_err(|error| match error.kind() {
            ErrorKind::AlreadyExists => UNREPAIRED,
            _ => NO_JOURNAL,
        })
    }

    /// Reports photos that are not in the plan any more.
    pub fn lost(&mut self, lost: Vec<Skipped>) {
        for lost in lost {
            self.outcome.failed.push(lost.clone());
            (self.events)(FileEvent::UnitFailed {
                photos: vec![lost.photo],
                reason: lost.reason,
            });
        }
    }

    pub fn stopped(&mut self) {
        self.outcome.is_stopped = true;
        self.end = Some(STOPPED.to_owned());
    }

    /// Reports each unit that was not, with the same reason.
    pub fn fail_rest(&mut self, plan: &FilePlan, reason: &str) {
        self.finished.resize(plan.units.len(), None);
        for (index, unit) in plan.units.iter().enumerate() {
            if self.finished[index].is_none() {
                self.failed(index, unit, reason);
            }
        }
    }

    /// After a panic. Nobody knows how far it got; the journal does.
    pub fn give_up(&mut self, plan: &FilePlan, journal: &Path) {
        self.fail_rest(plan, INTERNAL);
        self.outcome.needs_repair = repair::leftover(journal).is_some();
    }

    fn failed(&mut self, index: usize, unit: &Unit, reason: &str) {
        self.finished[index] = Some(false);
        let photos = mains(unit, &self.photos);
        let failed = photos.iter().map(|photo| Skipped {
            photo: photo.clone(),
            reason: reason.to_owned(),
        });
        self.outcome.failed.extend(failed);
        let reason = reason.to_owned();
        (self.events)(FileEvent::UnitFailed { photos, reason });
    }

    fn report(&mut self, index: usize, unit: &Unit, result: Result<Done, Failure>) {
        let failure = match result {
            Ok(done) => {
                self.finished[index] = Some(true);
                self.outcome.done.push(done.clone());
                return (self.events)(FileEvent::UnitDone(done));
            }
            Err(failure) => failure,
        };
        self.failed(index, unit, &failure.reason);
        self.outcome.copied.extend(failure.copied.map(|done| *done));
        self.outcome.needs_repair |= failure.is_broken;
        if failure.is_broken {
            self.end = Some(BROKEN.to_owned());
        } else if failure.reason == STOPPED {
            self.stopped();
        } else if failure.ends_all {
            self.end = Some(failure.reason);
        }
    }

    /// Whether the units that this one needs are done, or can still be in `lot`.
    fn can_start(&self, unit: &Unit, lot: &Range<usize>) -> bool {
        unit.needs.iter().all(|need| match self.finished[*need] {
            Some(is_done) => is_done,
            None => lot.contains(need),
        })
    }

    /// Looks at the files of a unit right before the journal names it.
    fn look(&mut self, index: usize, unit: &Unit) -> Option<Vec<Stamp>> {
        match before(unit) {
            Ok(stamps) => Some(stamps),
            Err((reason, ends_all)) => {
                self.report(index, unit, Err(Failure::new(reason, ends_all)));
                None
            }
        }
    }

    /// Moves, renames or trashes the units of one lot.
    fn lot(&mut self, journal: &mut Journal, mover: &Mover, plan: &FilePlan, lot: Range<usize>) {
        let mut begun = Vec::new();
        for index in lot.clone() {
            let unit = &plan.units[index];
            if self.end.is_some() {
                break;
            }
            if !self.can_start(unit, &lot) {
                self.report(index, unit, Err(Failure::new(NEEDED, false)));
            } else if unit.needs.iter().any(|need| lot.contains(need)) {
                // Its names are in use until then. `look` comes right before it.
                begun.push((index, None));
            } else if let Some(stamps) = self.look(index, unit) {
                begun.push((index, Some(stamps)));
            }
        }
        if begun.is_empty() || self.end.is_some() {
            return;
        }
        let units = begun.iter().map(|(index, _)| (*index, &plan.units[*index]));
        if journal.lot(units, &[]).is_err() {
            self.end = Some(NO_JOURNAL.to_owned());
            return;
        }
        run_lot(mover, |moved| {
            for (index, stamps) in &mut begun {
                let (index, unit) = (*index, &plan.units[*index]);
                if self.end.is_none() && self.stop.load(Ordering::Relaxed) {
                    self.stopped();
                }
                // What is not carried out, a repair must not expect anything of.
                if self.end.is_some() {
                    let _ = journal.passed(index);
                    continue;
                }
                if !self.can_start(unit, &(0..0)) {
                    let _ = journal.passed(index);
                    self.report(index, unit, Err(Failure::new(NEEDED, false)));
                    continue;
                }
                let Some(stamps) = stamps.take().or_else(|| self.look(index, unit)) else {
                    let _ = journal.passed(index);
                    continue;
                };
                if has_new_sidecar(unit) {
                    let _ = journal.passed(index);
                    self.report(index, unit, Err(Failure::new(CHANGED, false)));
                    continue;
                }
                let mut result = None;
                self.unit(moved, unit, || {
                    let (moves, unit) = self.move_unit(journal, index, unit, &stamps);
                    result = Some(unit);
                    moves
                });
                if let Some(result) = result {
                    self.report(index, unit, result);
                }
            }
        });
        let indices: Vec<usize> = begun.iter().map(|(index, _)| *index).collect();
        self.end_lot(journal, plan, &indices);
    }

    fn unit(&self, lot: &mut Lot, unit: &Unit, work: impl FnOnce() -> Moves) {
        let mains = mains(unit, &self.photos);
        let mains: Vec<&Path> = mains.iter().map(PathBuf::as_path).collect();
        lot.unit(&mains, work);
    }

    fn end_lot(&mut self, journal: &mut Journal, plan: &FilePlan, indices: &[usize]) {
        let units = || indices.iter().map(|&index| (index, &plan.units[index]));
        flush_folders(units().flat_map(|(_, unit)| &unit.steps));
        if self.outcome.needs_repair {
            return;
        }
        let done = units().filter(|(index, _)| self.finished[*index] == Some(true));
        let done = done.map(|(_, unit)| unit.photos.len()).sum();
        if journal.ended(done).is_err() && self.end.is_none() {
            self.end = Some(NO_JOURNAL.to_owned());
        }
    }

    fn move_unit(
        &self,
        journal: &mut Journal,
        index: usize,
        unit: &Unit,
        stamps: &[Stamp],
    ) -> (Moves, Result<Done, Failure>) {
        // Where each step has put its file.
        let mut ends: Vec<Option<PathBuf>> = Vec::new();
        let mut failed = None;
        for (number, step) in unit.steps.iter().enumerate() {
            let end = match self.step(step, &stamps[number]) {
                Ok(end) => end,
                Err(failure) => {
                    failed = Some(failure);
                    break;
                }
            };
            if let (None, Some(place)) = (&step.to, &end) {
                // Without this note it would only be told, not repaired.
                let _ = journal.trashed(index, number, place);
            }
            ends.push(end);
        }
        let Some(mut failure) = failed else {
            let places = places(&unit.steps, &ends);
            let done = done(unit, &ends, stamps);
            return (self.moves(unit, &places), Ok(done));
        };
        self.put_back(&unit.steps, &mut ends);
        let places = places(&unit.steps, &ends);
        if !places.is_empty() {
            failure.is_broken = true;
            failure.reason = format!("{}. {}", failure.reason, in_two_places(&places));
        }
        (self.moves(unit, &places), Err(failure))
    }

    /// Returns where the file is now, or `None` if it is in the Trash and macOS
    /// did not say where.
    fn step(&self, step: &Step, stamp: &Stamp) -> Result<Option<PathBuf>, Failure> {
        let failed = |error| Problem::new(error, &[&step.from]);
        (self.tools.hook)(Moment::Step, &step.from).map_err(failed)?;
        if let Some(to) = &step.to {
            rename(&step.from, to, stamp, self.tools)?;
            return Ok(Some(to.clone()));
        }
        let reason = match (self.tools.trash)(&step.from) {
            Ok(place) => return Ok(Some(place)),
            Err(reason) => reason,
        };
        // It can have gone there all the same.
        match fs::symlink_metadata(&step.from) {
            Ok(_) => Err(Failure::new(reason.trim_end_matches('.'), false)),
            Err(error) => match failed(error) {
                Problem::Io(error) if error.kind() == ErrorKind::NotFound => Ok(None),
                problem => Err(problem.into()),
            },
        }
    }

    /// Takes back the steps that have an end, the last one first, and leaves in
    /// `ends` those that could not be. Stops at the first of them: a repair can
    /// go on only from a point that the steps have passed.
    fn put_back(&self, steps: &[Step], ends: &mut Vec<Option<PathBuf>>) {
        while let Some(Some(end)) = ends.last() {
            let from = &steps[ends.len() - 1].from;
            let is_back = disk::stamp(end).is_ok_and(|stamp| {
                (self.tools.hook)(Moment::Step, end).is_ok()
                    && rename(end, from, &stamp, self.tools).is_ok()
            });
            if !is_back {
                break;
            }
            ends.pop();
        }
    }

    /// Copies the files of a unit, and removes the originals if they are to move.
    fn copy(&mut self, journal: &mut Journal, mover: &Mover, plan: &FilePlan, index: usize) {
        let unit = &plan.units[index];
        if !self.can_start(unit, &(0..0)) {
            return self.report(index, unit, Err(Failure::new(NEEDED, false)));
        }
        let Some(stamps) = self.look(index, unit) else {
            return;
        };
        if has_new_sidecar(unit) {
            return self.report(index, unit, Err(Failure::new(CHANGED, false)));
        }
        let targets: Vec<&Path> = unit.steps.iter().filter_map(|s| s.to.as_deref()).collect();
        let temporary = targets.iter().map(|to| disk::temporary_path(to));
        let temporary: Vec<PathBuf> = temporary.collect();
        if journal.lot([(index, unit)], &temporary).is_err() {
            self.end = Some(NO_JOURNAL.to_owned());
            return;
        }
        // Outside of the lot: nothing can be seen of it yet, and it takes long.
        let mut result = None;
        match self.copy_files(journal, unit, &targets, &temporary) {
            Err(failure) => result = Some(Err(failure)),
            Ok(copied) => run_lot(mover, |lot| {
                self.unit(lot, unit, || {
                    let (moves, unit) = self.place(plan.work, unit, copied, &stamps);
                    result = Some(unit);
                    moves
                });
            }),
        }
        if let Some(result) = result {
            self.report(index, unit, result);
        }
        self.end_lot(journal, plan, &[index]);
    }

    fn copy_files(
        &self,
        journal: &mut Journal,
        unit: &Unit,
        targets: &[&Path],
        temporary: &[PathBuf],
    ) -> Result<Vec<Copied<'a>>, Failure> {
        let hook = &*self.tools.hook;
        let bytes = |bytes| (self.events)(FileEvent::Copied(bytes));
        let mut copied: Vec<Copied> = Vec::new();
        for ((step, to), temporary) in unit.steps.iter().zip(targets).zip(temporary) {
            let from = &step.from;
            hook(Moment::Step, from).map_err(|error| Problem::new(error, &[from]))?;
            copied.push(disk::copy(from, to, temporary, self.stop, &bytes, hook)?);
        }
        let numbers = copied.iter().map(Copied::number).collect();
        let noted = journal.verified(numbers);
        noted.map_err(|_| Failure::new(NO_JOURNAL, true))?;
        Ok(copied)
    }

    fn place(
        &self,
        work: Work,
        unit: &Unit,
        copied: Vec<Copied>,
        stamps: &[Stamp],
    ) -> (Moves, Result<Done, Failure>) {
        let mut placed: Vec<Placed> = Vec::new();
        for (step, copied) in unit.steps.iter().zip(copied) {
            let result = (self.tools.hook)(Moment::Step, &step.from)
                .map_err(|error| Problem::new(error, &[&step.from]))
                .and_then(|()| copied.place());
            match result {
                Ok(copy) => placed.push(copy),
                Err(problem) => {
                    let mut failure = Failure::from(problem);
                    let stayed = self.trash_copies(&unit.steps[..placed.len()]);
                    if let Some(first) = stayed.first() {
                        failure.reason = format!(
                            "{}. Copies of some of its files stayed in “{}”: {}",
                            failure.reason,
                            folder(first).display(),
                            list(stayed.iter().map(PathBuf::as_path))
                        );
                    }
                    return (Vec::new(), Err(failure));
                }
            }
        }
        let ends: Vec<Option<PathBuf>> = unit.steps.iter().map(|step| step.to.clone()).collect();
        let done = done(unit, &ends, stamps);
        if work == Work::Copy {
            return (Vec::new(), Ok(done));
        }
        let mut removed = 0;
        let sources: Vec<&Path> = unit.steps.iter().map(|step| step.from.as_path()).collect();
        let result = if has_new_sidecar(unit) {
            Err(Problem::Changed)
        } else {
            remove_sources(&sources, &placed, &mut removed)
        };
        let result = result.map(|()| done.clone()).map_err(|problem| Failure {
            reason: format!("{NOT_REMOVED}: {}", problem.reason()),
            ends_all: problem.ends_all(),
            is_broken: false,
            copied: Some(Box::new(done)),
        });
        // Once a file of it is gone from the old place, only the new one has all.
        let places = if removed > 0 {
            places(&unit.steps, &ends)
        } else {
            Vec::new()
        };
        (self.moves(unit, &places), result)
    }

    /// Puts needless copies in the Trash. Returns those that stayed.
    fn trash_copies(&self, steps: &[Step]) -> Vec<PathBuf> {
        let copies = steps.iter().rev().filter_map(|step| step.to.as_ref());
        let stays = |copy: &&PathBuf| (self.tools.trash)(copy).is_err() && copy.exists();
        copies.filter(stays).cloned().collect()
    }

    /// What the library has to know.
    fn moves(&self, unit: &Unit, places: &[(PathBuf, Option<PathBuf>)]) -> Moves {
        let photos = unit.photos.iter().filter_map(|id| self.photos.get(id));
        photos.filter_map(|photo| follow(photo, places)).collect()
    }

    /// Makes, names or removes folders. A crash leaves such a step done or not
    /// done, so it needs no journal.
    fn folders(&mut self, plan: &FilePlan) {
        for (index, unit) in plan.units.iter().enumerate() {
            let hook = &*self.tools.hook;
            let result = unit.steps.iter().try_for_each(|step| {
                let result = match (&step.to, plan.work) {
                    // Fails unless it is empty.
                    (_, Work::RemoveFolder) => fs::remove_dir(&step.from),
                    (Some(to), _) => disk::rename_folder(&step.from, to, hook),
                    (None, _) => fs::create_dir(&step.from),
                };
                result.map_err(|error| match error.kind() {
                    ErrorKind::DirectoryNotEmpty => Failure::new("it is not empty", false),
                    ErrorKind::AlreadyExists => Failure::new("the name is taken", false),
                    _ => Problem::new(error, &[&step.from]).into(),
                })
            });
            let result = result.map(|()| Done {
                unit: unit.clone(),
                stamps: Vec::new(),
            });
            self.report(index, unit, result);
        }
    }
}

/// The main files of the photos of a unit.
pub(super) fn mains(unit: &Unit, photos: &HashMap<PhotoId, Photo>) -> Vec<PathBuf> {
    let files = photos_in(unit);
    let known = unit.photos.iter().filter_map(|id| photos.get(id));
    let known = known.map(|photo| photo.primary.clone());
    let known: Vec<PathBuf> = known.filter(|main| files.contains(main)).collect();
    // Undo can bring back photos that the open folder does not know.
    if known.len() == unit.photos.len() && !known.is_empty() {
        known
    } else {
        files
    }
}

/// Lets the library and the folder watcher know of all moves in `work`.
fn run_lot(mover: &Mover, work: impl FnOnce(&mut Lot)) {
    if let Err(panic) = mover.run(work) {
        resume_unwind(panic);
    }
}

/// So that the new names outlast a power cut. The files are whole either way.
/// Some drives do not offer this.
pub(super) fn flush_folders<'s>(steps: impl Iterator<Item = &'s Step>) {
    let ends = steps.flat_map(|step| [Some(step.from.as_path()), step.to.as_deref()]);
    let folders: HashSet<&Path> = ends.flatten().map(folder).collect();
    for folder in folders {
        let _ = File::open(folder).and_then(|folder| disk::flush(&folder));
    }
}

/// Moves the file with this stamp to a free name on the same drive.
pub(super) fn rename(from: &Path, to: &Path, stamp: &Stamp, tools: &Tools) -> Result<(), Problem> {
    let Err(error) = disk::rename_with(from, to, &*tools.hook) else {
        return Ok(());
    };
    // A network drive can do it and report an error.
    if is_gone(from) && disk::stamp(to).is_ok_and(|now| disk::is_same_state(stamp, &now)) {
        return Ok(());
    }
    Err(Problem::new(error, &[from, to]))
}

pub(super) fn is_gone(path: &Path) -> bool {
    let is_missing = |error: io::Error| error.kind() == ErrorKind::NotFound;
    fs::symlink_metadata(path).is_err_and(is_missing)
}

/// Deletes the originals, none unless all can be. The sidecar goes last, so that
/// no photo is left there without it. `removed` counts them.
pub(super) fn remove_sources(
    sources: &[&Path],
    placed: &[Placed],
    removed: &mut usize,
) -> Result<(), Problem> {
    for (source, copy) in sources.iter().zip(placed) {
        disk::check_unlocked(source)?;
        disk::check_writable(folder(source))?;
        copy.can_remove_source()?;
    }
    for copy in placed.iter().rev() {
        copy.remove_source()?;
        *removed += 1;
    }
    Ok(())
}

/// Where each file that a step has moved was at first, and where it is now.
fn places(steps: &[Step], ends: &[Option<PathBuf>]) -> Places {
    let mut places: Places = Vec::new();
    for (step, end) in steps.iter().zip(ends) {
        let mut known = places.iter_mut();
        match known.find(|(_, now)| now.as_ref() == Some(&step.from)) {
            Some((_, now)) => now.clone_from(end),
            None => places.push((step.from.clone(), end.clone())),
        }
    }
    places
}

fn in_two_places(places: &[(PathBuf, Option<PathBuf>)]) -> String {
    let moved = places.iter().map(|(from, now)| match now {
        Some(now) => format!("{} is now {}", name(from), now.display()),
        None => format!("{} is in the Trash", name(from)),
    });
    let moved: Vec<String> = moved.collect();
    let home = folder(&places[0].0).display();
    format!(
        "Its files are in two places: {}; the others are still in “{home}”",
        moved.join(", ")
    )
}

fn list<'p>(paths: impl Iterator<Item = &'p Path>) -> String {
    let names: Vec<String> = paths.map(name).collect();
    names.join(", ")
}

/// With the places in the Trash filled in, and a stamp for each step.
fn done(unit: &Unit, ends: &[Option<PathBuf>], before: &[Stamp]) -> Done {
    let mut unit = unit.clone();
    for (step, end) in unit.steps.iter_mut().zip(ends) {
        step.to.clone_from(end);
    }
    let steps = &unit.steps;
    let stamps = steps.iter().enumerate().map(|(index, step)| {
        // A parked file has two steps, and both count for its last place.
        let mut end = step.to.as_ref();
        for later in &steps[index + 1..] {
            if Some(&later.from) == end {
                end = later.to.as_ref();
            }
        }
        // If it cannot be read, undo will find that out, too.
        let now = end.and_then(|end| disk::stamp(end).ok());
        now.unwrap_or(before[index])
    });
    let stamps: Vec<Stamp> = stamps.collect();
    if !is_simple(&unit) {
        return Done { unit, stamps };
    }
    // For undo, the main file comes first again.
    let steps = std::mem::take(&mut unit.steps);
    let mut both: Vec<(Step, Stamp)> = steps.into_iter().zip(stamps).collect();
    both.sort_by_key(|(step, _)| match step.role {
        Role::Photo => 0,
        Role::Sidecar => 1,
        Role::Companion => 2,
    });
    let stamps;
    (unit.steps, stamps) = both.into_iter().unzip();
    Done { unit, stamps }
}

/// The photo with the new places of its files, if its main file has moved.
fn follow(
    photo: &Photo,
    places: &[(PathBuf, Option<PathBuf>)],
) -> Option<(PathBuf, Option<Photo>)> {
    let find = |path: &Path| places.iter().find(|(from, _)| from == path);
    let (_, main) = find(&photo.primary)?;
    let Some(main) = main else {
        return Some((photo.primary.clone(), None));
    };
    let mut now = photo.clone();
    now.primary.clone_from(main);
    for path in &mut now.paired {
        if let Some((_, Some(to))) = find(path) {
            path.clone_from(to);
        }
    }
    let sidecar = &mut now.sidecar.path;
    if let Some((_, to)) = find(sidecar) {
        if let Some(to) = to {
            sidecar.clone_from(to);
        }
    } else if !photo.sidecar.exists {
        // Where a new one belongs.
        let is_long = sidecar.file_stem() == photo.primary.file_name();
        *sidecar = if is_long {
            main.with_file_name(format!("{}.xmp", name(main)))
        } else {
            main.with_extension("xmp")
        };
    }
    if let Ok(metadata) = fs::metadata(main) {
        // Another drive can have rounded them.
        now.modified = metadata.modified().unwrap_or(now.modified);
        now.created = metadata.created().ok();
    }
    Some((photo.primary.clone(), Some(now)))
}
