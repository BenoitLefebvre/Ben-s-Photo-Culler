//! Carries a plan out.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::ops::Range;
use std::panic::resume_unwind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use culler_core::files::{Done, FilePlan, NEEDED, OnClash, Role, Skipped, Stamp, Step, Unit, Work};
use culler_core::{Photo, PhotoId};

use super::disk::{self, Copied, Moment, Placed, Problem, folder};
use super::journal::Journal;
use super::prepare::{
    before, has_new_sidecar, is_simple, new_sidecars_at, photos_in, place_key, prepare,
    sidecar_beside, why_kept,
};
use super::{
    CHANGED, FileEvent, HAS_NO_TRASH, INTERNAL, Lot, Mover, Moves, NO_TRASH, NOT_REJECTED,
    NotTrashed, Order,
    Outcome, Rejected, STOPPED, Tools, is_copy, name, repair,
};
use crate::platform::file::open_folder;

/// How many photos the journal is flushed for at once. A copy is slow enough to
/// have a lot of its own.
const LOT: usize = 256;

pub(super) const NO_JOURNAL: &str =
    "the note that is needed to repair file work after a crash cannot be written";
const UNREPAIRED: &str = "earlier file work is not finished or must be repaired first";
const NOT_REMOVED: &str = "it was copied, but the original is still there";
pub(super) const AWAY: &str =
    "a drive was disconnected, and what was begun there must be put right first";
const UNFINISHED: &str = "the files of another photo must be put right first";
/// Units with more steps than this report how far they are, each time that so
/// many are done.
const MANY_STEPS: usize = 64;
/// How often a photo is copied again since its sidecar was saved meanwhile.
const TRIES: usize = 4;

pub(super) struct Runner<'a> {
    pub tools: &'a Tools,
    pub stop: &'a AtomicBool,
    /// `None` for work on folders, and once the wait for a lot was stopped.
    pub mover: Option<Mover>,
    /// As they were when they were last asked for.
    pub photos: HashMap<PhotoId, Photo>,
    /// If only photos that are still rejected may go: what is known of that.
    pub rejected: Option<HashMap<PhotoId, Rejected>>,
    pub spared: Spared,
    /// What the plan was made from, if photos are only copied. They are not held, so
    /// their sidecars can change until their turn comes.
    pub order: Option<(Order, OnClash)>,
    settle: Settle<'a>,
    pub events: &'a dyn Fn(FileEvent),
    pub outcome: Outcome,
    /// For each unit of the plan, once it is reported, whether it was done.
    finished: Vec<Option<bool>>,
    /// Why all the rest is not done.
    end: Option<String>,
    /// The names that the files of the plan had when the work began, by their
    /// `place_key`, each with its unit and where it goes. And the files beside
    /// them that stay. Not for copies.
    left: HashMap<(PathBuf, String), (usize, Option<PathBuf>)>,
    beside: HashSet<(PathBuf, String)>,
}

/// Rejects that the user has given another rating since they were asked for last.
/// Locked only to look or to change it, never while a file is worked on.
pub(super) type Spared = Arc<Mutex<HashSet<PhotoId>>>;

/// Waits until the photos can be moved. `None` if that was stopped.
pub(super) type Settle<'a> = &'a mut dyn FnMut(Mover) -> Option<Settled>;

/// The answer to `FileEvent::Freeze` and `FileEvent::Settle`.
pub(super) struct Settled {
    pub photos: Vec<Photo>,
    pub rejected: HashMap<PhotoId, Rejected>,
    pub mover: Mover,
}

/// Why a unit was not done.
struct Failure {
    reason: String,
    ends_all: bool,
    /// Something of it is not where it should be, or nobody can tell. Only the
    /// journal knows what.
    is_unfinished: bool,
    /// A folder went away in the middle of it.
    is_away: bool,
    /// Only a sidecar was not as planned, and nothing was done.
    is_other_sidecar: bool,
    /// If all of it was copied.
    copied: Option<Box<Done>>,
}

impl From<Problem> for Failure {
    fn from(problem: Problem) -> Self {
        Self {
            is_away: matches!(problem, Problem::Gone),
            ..Self::new(problem.reason(), problem.ends_all())
        }
    }
}

impl Failure {
    /// The files are not as they were planned.
    fn changed() -> Self {
        Self {
            is_other_sidecar: true,
            ..Self::new(CHANGED, false)
        }
    }

    /// While the file of this step was read or copied.
    fn at(step: &Step, problem: Problem) -> Self {
        let is_other_sidecar = matches!(problem, Problem::Changed) && step.role == Role::Sidecar;
        Self {
            is_other_sidecar,
            ..problem.into()
        }
    }

    fn new(reason: impl Into<String>, ends_all: bool) -> Self {
        Self {
            reason: reason.into(),
            ends_all,
            is_unfinished: false,
            is_away: false,
            is_other_sidecar: false,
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
            rejected: None,
            spared: Spared::default(),
            order: None,
            settle,
            events,
            outcome: Outcome::nothing(work),
            finished: Vec::new(),
            end: None,
            left: HashMap::new(),
            beside: HashSet::new(),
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
        if !is_copy(plan.work) {
            for (index, unit) in plan.units.iter().enumerate() {
                let ends: Vec<_> = unit.steps.iter().map(|step| step.to.clone()).collect();
                let files = places(&unit.steps, &ends).into_iter();
                let files = files.map(|(from, to)| (place_key(&from), (index, to)));
                self.left.extend(files);
            }
            let beside = plan.units.iter().flat_map(|unit| &unit.beside);
            self.beside = beside.map(|path| place_key(path)).collect();
        }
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
        let Some(settled) = settled else {
            return self.stopped();
        };
        let photos = settled.photos.into_iter();
        self.photos.extend(photos.map(|p| (p.id, p)));
        if let Some(rejected) = &mut self.rejected {
            rejected.extend(settled.rejected);
        }
        self.mover = Some(settled.mover);
    }

    fn begin(&self, plan: &FilePlan, path: &Path) -> Result<Journal<'a>, &'static str> {
        let photos = plan.units.iter().map(|unit| unit.photos.len()).sum();
        let begin = || Journal::begin(path, plan.work, photos, &*self.tools.hook);
        let begun = begin().or_else(|error| {
            // One that has nothing to repair is in nobody's way.
            if error.kind() == ErrorKind::AlreadyExists && repair::remove_whole(path) {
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
        self.outcome.needs_repair = repair::leftover(journal).is_some_and(|left| !left.is_whole);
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
        let needs_repair = failure.is_unfinished || failure.is_away;
        self.outcome.needs_repair |= needs_repair;
        if !needs_repair {
            self.outcome.copied.extend(failure.copied.map(|done| *done));
        }
        if failure.reason == STOPPED {
            self.stopped();
        } else if failure.is_away {
            self.end = Some(AWAY.to_owned());
        } else if failure.is_unfinished {
            self.end = Some(UNFINISHED.to_owned());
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
                    self.pass(journal, index);
                    continue;
                }
                if !self.can_start(unit, &(0..0)) {
                    self.pass(journal, index);
                    self.report(index, unit, Err(Failure::new(NEEDED, false)));
                    continue;
                }
                let Some(stamps) = stamps.take().or_else(|| self.look(index, unit)) else {
                    self.pass(journal, index);
                    continue;
                };
                if has_new_sidecar(unit) {
                    self.pass(journal, index);
                    self.report(index, unit, Err(Failure::new(CHANGED, false)));
                    continue;
                }
                let why_kept =
                    (self.rejected.as_ref()).and_then(|rejected| why_kept(unit, rejected));
                // Last, since the user can change it at any time.
                let why_kept = why_kept.or_else(|| self.why_spared(unit));
                if let Some(reason) = why_kept {
                    self.pass(journal, index);
                    self.report(index, unit, Err(Failure::new(reason, false)));
                    continue;
                }
                let mut result = None;
                let mut kept = Vec::new();
                self.unit(moved, unit, || {
                    let (moves, unit) = self.move_unit(journal, index, unit, &stamps);
                    kept = unfinished(&moves, &unit);
                    result = Some(unit);
                    moves
                });
                moved.keep(kept);
                if let Some(result) = result {
                    self.report(index, unit, result);
                }
            }
        });
        let units = begun.iter().map(|(index, _)| (*index, &plan.units[*index]));
        self.end_lot(journal, &units.collect::<Vec<_>>());
    }

    fn why_spared(&self, unit: &Unit) -> Option<&'static str> {
        let spared = self.spared.lock().unwrap_or_else(PoisonError::into_inner);
        let is_spared = unit.photos.iter().any(|id| spared.contains(id));
        is_spared.then_some(NOT_REJECTED)
    }

    fn pass(&mut self, journal: &mut Journal, index: usize) {
        if journal.passed(index).is_err() && self.end.is_none() {
            self.end = Some(NO_JOURNAL.to_owned());
        }
    }

    fn unit(&self, lot: &mut Lot, unit: &Unit, work: impl FnOnce() -> Moves) {
        let mains = mains(unit, &self.photos);
        let mains: Vec<&Path> = mains.iter().map(PathBuf::as_path).collect();
        lot.unit(&mains, work);
    }

    fn end_lot(&mut self, journal: &mut Journal, units: &[(usize, &Unit)]) {
        let units = || units.iter().copied();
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
        let all = unit.steps.len();
        for (number, step) in unit.steps.iter().enumerate() {
            if all > MANY_STEPS && number.is_multiple_of(MANY_STEPS) {
                (self.events)(FileEvent::Together { done: number, all });
            }
            let later = &unit.steps[number + 1..];
            let is_photo = step.role == Role::Photo;
            // A name that another photo has left: what was written for that one
            // since then must not get this one.
            let taken = step.to.as_ref().filter(|_| is_photo);
            let taken = taken.and_then(|to| Some((to, self.left.get(&place_key(to))?)));
            let to_come = later.iter().map(|step| &step.from);
            let known = to_come.chain(ends.iter().flatten());
            let new = taken.map_or(Vec::new(), |(to, _)| new_sidecars_at(to, known));
            let mut new = new.iter();
            let new = new.find(|new| !self.beside.contains(&place_key(new)));
            if let (Some(new), Some((to, (unit_of, now)))) = (new, taken) {
                // Its own unit goes back as a whole, and the photo is beside it again.
                let now = now.as_ref().filter(|_| *unit_of != index);
                let named = now.and_then(|now| Some((now, sidecar_beside(new, to, now)?)));
                let reason = named.map_or(CHANGED.to_owned(), |(now, fitting)| {
                    // Never a word that leads to one sidecar replacing another.
                    let is_taken = fs::symlink_metadata(&fitting).is_ok();
                    let (new, now, fitting) = (name(new), name(now), name(&fitting));
                    match is_taken {
                        true => format!(
                            "{new} was just written for the photo that is now {now}, which has \
                             {fitting} already; keep the one you want under that name and move \
                             the other away, then try again"
                        ),
                        false => format!(
                            "{new} was just written for the photo that is now {now}; rename it \
                             to {fitting}, then try again"
                        ),
                    }
                });
                failed = Some(Failure::new(reason, false));
                break;
            }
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
            // What is at the name that it has left was written since the look. The
            // start of a step that is done is free, so it is not among the known.
            let to_come = later.iter().map(|step| &step.from);
            let known = to_come.chain(ends.iter().flatten()).chain(&unit.beside);
            if is_photo && !new_sidecars_at(&step.from, known).is_empty() {
                failed = Some(Failure::new(CHANGED, false));
                break;
            }
        }
        let Some(mut failure) = failed else {
            let places = places(&unit.steps, &ends);
            let done = done(unit, &ends, stamps);
            return (self.moves(unit, &places), Ok(done));
        };
        self.put_back(&unit.steps, &mut ends);
        let places = places(&unit.steps, &ends);
        if !places.is_empty() {
            failure.is_unfinished = true;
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
            // Not done, and nothing goes on: the file is gone, and not to the
            // Trash.
            Err(NotTrashed::Deleted(reason)) => {
                return Err(Failure::new(reason.trim_end_matches('.'), true));
            }
            Err(NotTrashed::Unknown(reason)) => reason,
        };
        // It can have gone there all the same.
        match fs::symlink_metadata(&step.from) {
            Ok(_) if reason == NO_TRASH => Err(Failure::new(crate::words::own(HAS_NO_TRASH), true)),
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
        let mut unit = Cow::Borrowed(&plan.units[index]);
        for number in 1.. {
            let result = self.copy_once(journal, mover, plan.work, index, &unit);
            let Some(result) = result else { return };
            let is_changed = result
                .as_ref()
                .is_err_and(|failure| failure.is_other_sidecar && !failure.is_unfinished);
            // The user can have rated it since the plan was made, or just now.
            if is_changed
                && number < TRIES
                && !self.stop.load(Ordering::Relaxed)
                && let Some(fresh) = self.planned_again(&unit)
            {
                unit = Cow::Owned(fresh);
                continue;
            }
            self.report(index, &unit, result);
            return self.end_lot(journal, &[(index, &unit)]);
        }
    }

    /// The unit of photos that are only copied, with their sidecars as they are now.
    /// `None` if anything else about them is different.
    fn planned_again(&self, unit: &Unit) -> Option<Unit> {
        let (order, on_clash) = self.order.as_ref()?;
        let photos = unit.photos.iter().map(|id| self.photos.get(id).cloned());
        let found = prepare(&photos.collect::<Option<Vec<_>>>()?, order, *on_clash);
        let mut units = found.plan.units;
        let is_same_work = found.problem.is_none() && found.plan.work == Work::Copy;
        let fresh = units.pop().filter(|_| is_same_work && units.is_empty())?;
        let others = |unit: &Unit| {
            let steps = unit.steps.iter().filter(|step| step.role != Role::Sidecar);
            steps.cloned().collect::<Vec<_>>()
        };
        (others(&fresh) == others(unit)).then_some(fresh)
    }

    /// Returns how it ended, unless the work has to end here.
    fn copy_once(
        &mut self,
        journal: &mut Journal,
        mover: &Mover,
        work: Work,
        index: usize,
        unit: &Unit,
    ) -> Option<Result<Done, Failure>> {
        if !self.can_start(unit, &(0..0)) {
            return Some(Err(Failure::new(NEEDED, false)));
        }
        let stamps = match before(unit) {
            Ok(stamps) => stamps,
            Err((reason, _)) if reason == CHANGED => return Some(Err(Failure::changed())),
            Err((reason, ends_all)) => return Some(Err(Failure::new(reason, ends_all))),
        };
        if has_new_sidecar(unit) {
            return Some(Err(Failure::changed()));
        }
        let targets: Vec<&Path> = unit.steps.iter().filter_map(|s| s.to.as_deref()).collect();
        let temporary = targets.iter().map(|to| disk::temporary_path(to));
        let temporary: Vec<PathBuf> = temporary.collect();
        if journal.lot([(index, unit)], &temporary).is_err() {
            self.end = Some(NO_JOURNAL.to_owned());
            return None;
        }
        // Outside of the lot: nothing can be seen of it yet, and it takes long.
        let mut result = None;
        match self.copy_files(journal, unit, &targets, &temporary) {
            Err(failure) => result = Some(Err(failure)),
            Ok(copied) => run_lot(mover, |lot| {
                let mut kept = Vec::new();
                self.unit(lot, unit, || {
                    let (moves, unit) = self.place(work, unit, copied, &stamps);
                    kept = unfinished(&moves, &unit);
                    result = Some(unit);
                    moves
                });
                lot.keep(kept);
            }),
        }
        // The one that failed has a temporary file. So this also finds out that the
        // copies before it could not be looked for.
        if let Some(Err(failure)) = &mut result
            && !temporary.iter().all(|path| is_surely_gone(path))
        {
            failure.is_unfinished = true;
        }
        result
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
            let copy = disk::copy(from, to, temporary, self.stop, &bytes, hook);
            copied.push(copy.map_err(|problem| Failure::at(step, problem))?);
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
            let result = (self.tools.hook)(Moment::Step, &step.from);
            // The photo was rated for the first time since the copying began.
            if work == Work::Copy && result.is_ok() && placed.is_empty() && has_new_sidecar(unit) {
                return (Vec::new(), Err(Failure::changed()));
            }
            let result = result
                .map_err(|error| Problem::new(error, &[&step.from]))
                .and_then(|()| copied.place());
            match result {
                Ok(copy) => placed.push(copy),
                Err(problem) => {
                    let mut failure = Failure::at(step, problem);
                    failure.is_other_sidecar &= placed.is_empty();
                    let (stayed, deleted) = self.trash_copies(&unit.steps[..placed.len()]);
                    for reason in deleted {
                        // Only a copy, but the user was promised the Trash.
                        let reason = reason.trim_end_matches('.');
                        failure.reason = format!("{}. {reason}", failure.reason);
                    }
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
        let result = result.map(|()| done.clone()).map_err(|problem| {
            let mut failure = Failure::from(problem);
            let reason = failure.reason;
            if removed == 0 {
                failure.reason = format!("{NOT_REMOVED}: {reason}");
                failure.copied = Some(Box::new(done));
                return failure;
            }
            // The last ones go first. Of a drive that is away, nothing else is known.
            let rest = sources[..sources.len() - removed].iter().copied();
            let mut stayed = rest.filter(|source| !is_surely_gone(source)).peekable();
            failure.reason = if stayed.peek().is_some() {
                format!(
                    "it was copied, but not all of the original could be removed. Still in \
                     “{}”: {}. The reason: {reason}",
                    folder(sources[0]).display(),
                    list(stayed)
                )
            } else {
                format!("it was copied, and then files of the original went away: {reason}")
            };
            failure.is_unfinished = true;
            failure
        });
        // Once a file of it is gone from the old place, only the new one has all.
        let places = if removed > 0 {
            places(&unit.steps, &ends)
        } else {
            Vec::new()
        };
        (self.moves(unit, &places), result)
    }

    /// Puts needless copies in the Trash. Returns those that stayed, and what
    /// the system said about those that it deleted instead.
    fn trash_copies(&self, steps: &[Step]) -> (Vec<PathBuf>, Vec<String>) {
        let copies = steps.iter().rev().filter_map(|step| step.to.as_ref());
        let (mut stayed, mut deleted) = (Vec::new(), Vec::new());
        for copy in copies {
            match (self.tools.trash)(copy) {
                Ok(_) => {}
                Err(NotTrashed::Deleted(reason)) => deleted.push(reason),
                Err(NotTrashed::Unknown(_)) if copy.exists() => stayed.push(copy.clone()),
                Err(NotTrashed::Unknown(_)) => {}
            }
        }
        (stayed, deleted)
    }

    /// What the library has to know.
    fn moves(&self, unit: &Unit, places: &[(PathBuf, Option<PathBuf>)]) -> Moves {
        let places = places
            .iter()
            .map(|(from, now)| (from.as_path(), now.as_deref()));
        let places: HashMap<&Path, Option<&Path>> = places.collect();
        let photos = unit.photos.iter().filter_map(|id| self.photos.get(id));
        let mut moves: Moves = photos.filter_map(|photo| follow(photo, &places)).collect();
        for now in moves.iter_mut().filter_map(|(_, now)| now.as_mut()) {
            if let Ok(metadata) = fs::metadata(&now.primary) {
                // Another drive can have rounded them.
                now.modified = metadata.modified().unwrap_or(now.modified);
                now.created = metadata.created().ok();
            }
        }
        moves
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
                    _ => {
                        let problem = Problem::new(error, &[&step.from]);
                        // Nothing can be left of it.
                        Failure::new(problem.reason(), problem.ends_all())
                    }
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
    let own: HashSet<&PathBuf> = files.iter().collect();
    let known = unit.photos.iter().filter_map(|id| photos.get(id));
    let known = known.map(|photo| photo.primary.clone());
    let known: Vec<PathBuf> = known.filter(|main| own.contains(main)).collect();
    // Undo can bring back photos that the open folder does not know.
    if known.len() == unit.photos.len() && !known.is_empty() {
        known
    } else {
        files
    }
}

/// The photos that a repair will look at, where they are now.
fn unfinished(moves: &Moves, result: &Result<Done, Failure>) -> Vec<PathBuf> {
    let is_unfinished = result.as_ref().is_err_and(|failure| failure.is_unfinished);
    let now = moves.iter().filter(|_| is_unfinished);
    now.filter_map(|(_, now)| Some(now.as_ref()?.primary.clone()))
        .collect()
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
        let _ = open_folder(folder).and_then(|folder| disk::flush(&folder));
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

/// Whether there is no such file. On a drive that is away, nobody knows.
fn is_surely_gone(path: &Path) -> bool {
    is_gone(path) && folder(path).is_dir()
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
    // Which of them is at a path now.
    let mut there: HashMap<&Path, usize> = HashMap::new();
    for (step, end) in steps.iter().zip(ends) {
        let index = there.remove(step.from.as_path()).unwrap_or(places.len());
        match places.get_mut(index) {
            Some((_, now)) => now.clone_from(end),
            None => places.push((step.from.clone(), end.clone())),
        }
        if let Some(end) = end {
            there.insert(end, index);
        }
    }
    places
}

fn in_two_places(places: &[(PathBuf, Option<PathBuf>)]) -> String {
    let moved = places.iter().map(|(from, now)| match now {
        Some(now) => format!("{} is now {}", name(from), now.display()),
        None => format!("{} is in the {}", name(from), crate::words::trash()),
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
    // A parked file has two steps, and both count for its last place. So from
    // the last step on: where a file at some path will end.
    let mut last: HashMap<&Path, Option<&Path>> = HashMap::new();
    let steps = unit.steps.iter().zip(before).rev();
    let stamps = steps.map(|(step, before)| {
        let to = step.to.as_deref();
        let end = to.and_then(|to| last.get(to).copied().unwrap_or(Some(to)));
        last.insert(&step.from, end);
        // If it cannot be read, undo will find that out, too.
        let now = end.and_then(|end| disk::stamp(end).ok());
        now.unwrap_or(*before)
    });
    let mut stamps: Vec<Stamp> = stamps.collect();
    stamps.reverse();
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

/// As the library may not have heard of it: where the steps have put the photo.
pub(crate) fn follow_steps(photo: &Photo, steps: &[Step]) -> Option<Photo> {
    let mut places: Vec<(&Path, Option<&Path>)> = Vec::new();
    for step in steps {
        let to = step.to.as_deref();
        match places.iter_mut().find(|(_, now)| *now == Some(&step.from)) {
            Some((_, now)) => *now = to,
            None => places.push((&step.from, to)),
        }
    }
    follow(photo, &places.into_iter().collect())?.1
}

/// The photo with the new places of its files, if its main file has moved.
fn follow(
    photo: &Photo,
    places: &HashMap<&Path, Option<&Path>>,
) -> Option<(PathBuf, Option<Photo>)> {
    let find = |path: &Path| places.get(path).copied();
    let Some(main) = find(&photo.primary)? else {
        return Some((photo.primary.clone(), None));
    };
    let mut now = photo.clone();
    now.primary = main.to_owned();
    for path in &mut now.paired {
        if let Some(Some(to)) = find(path) {
            *path = to.to_owned();
        }
    }
    let sidecar = &mut now.sidecar.path;
    if let Some(to) = find(sidecar) {
        if let Some(to) = to {
            *sidecar = to.to_owned();
            // It can be newer than what is known of the photo.
            now.sidecar.exists = true;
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
    Some((photo.primary.clone(), Some(now)))
}
