//! The thread that works on files.

use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use culler_core::files::{FilePlan, OnClash, Skipped, Step, Work, left_behind};
use culler_core::{Photo, PhotoId, composed_path, kind_of, scan};

use super::disk::{Moment, folder, stamp};
use super::prepare::{photos_in, prepare};
use super::repair::{
    Leftover, contents, forget_leftover, is_away, is_readable, leftover, repair_noting,
};
use super::run::{Runner, Settled, Spared, mains};
use super::{
    CHANGED, FileEvent, INTERNAL, Mover, Order, Outcome, Prepared, Rejected, STOPPED, Tools,
};

/// How often to look whether the drive is back that a repair needs.
const LOOK: Duration = Duration::from_secs(2);

/// How long to wait for the end when it is dropped.
const LEAVE: Duration = Duration::from_secs(60);

/// Works on files on a thread of its own, one order after the other. Dropping it
/// stops the work after the photo that it is at, and waits for that, though not
/// for ever.
///
/// The course of an order: `prepare`, wait for `Prepared` and ask the user,
/// `run` with its plan, wait for `Freeze`, freeze these photos and wait until
/// their ratings are saved, `settled`, and the same for each `Settle` until
/// `Finished` comes.
pub struct FileWorker {
    /// `None` only while it is dropped.
    commands: Option<Sender<Command>>,
    /// Of the run that was asked for last.
    stop: Mutex<Arc<AtomicBool>>,
    spared: Spared,
    thread: Option<JoinHandle<()>>,
}

enum Command {
    Prepare(Vec<Photo>, Order, OnClash),
    Run(FilePlan, Arc<AtomicBool>),
    Settled(Settled),
    Repair,
    Forget,
    /// Only wakes the thread.
    Stop,
}

impl FileWorker {
    /// `journal` is the file to note the work in, always the same one. `events`
    /// is called on the thread of the worker.
    pub fn new(journal: PathBuf, events: Box<dyn Fn(FileEvent) + Send>) -> Self {
        Self::with_tools(journal, events, Tools::default())
    }

    pub(crate) fn with_tools(
        journal: PathBuf,
        events: Box<dyn Fn(FileEvent) + Send>,
        tools: Tools,
    ) -> Self {
        Self::start(journal, events, tools, None)
    }

    /// As right after a run that has left the files of these photos in two places.
    #[cfg(test)]
    pub(crate) fn holding(
        journal: PathBuf,
        events: Box<dyn Fn(FileEvent) + Send>,
        tools: Tools,
        held: (Mover, HashMap<PhotoId, Photo>),
    ) -> Self {
        Self::start(journal, events, tools, Some(held))
    }

    fn start(
        journal: PathBuf,
        events: Box<dyn Fn(FileEvent) + Send>,
        tools: Tools,
        held: Option<(Mover, HashMap<PhotoId, Photo>)>,
    ) -> Self {
        let (commands, received) = channel();
        let spared = Spared::default();
        let same = Arc::clone(&spared);
        let work = move || {
            Thread {
                journal,
                events,
                tools,
                spared: same,
                received,
                waiting: VecDeque::new(),
                last: None,
                last_folder: None,
                is_drive_away: false,
                held,
            }
            .work();
        };
        let thread = thread::Builder::new().name("files".to_owned()).spawn(work);
        Self {
            commands: Some(commands),
            stop: Mutex::default(),
            spared,
            // Without a thread, each command says so by a missing answer.
            thread: thread.ok(),
        }
    }

    /// As if the Mac had no thread left.
    #[cfg(test)]
    pub(crate) fn without_thread() -> Self {
        Self {
            commands: Some(channel().0),
            stop: Mutex::default(),
            spared: Spared::default(),
            thread: None,
        }
    }

    /// Finds out what `order` would do to `photos`, without doing any of it. The
    /// answer is `FileEvent::Prepared`.
    pub fn prepare(&self, photos: Vec<Photo>, order: Order, on_clash: OnClash) {
        self.send(Command::Prepare(photos, order, on_clash));
    }

    /// Carries out the plan of the last `Prepared`. If it is about photos, that
    /// begins only after `settled`, since saving a rating can make a new sidecar.
    pub fn run(&self, plan: FilePlan) {
        self.spared().clear();
        let stop = Arc::<AtomicBool>::default();
        *self.stop.lock().unwrap_or_else(PoisonError::into_inner) = Arc::clone(&stop);
        self.send(Command::Run(plan, stop));
    }

    /// The answer to `FileEvent::Freeze` and `FileEvent::Settle`: the photos as
    /// they are now, with their sidecars, and what freezing them returned. Those
    /// that are not listed any more can be left out.
    pub fn settled(&self, photos: Vec<Photo>, mover: Mover) {
        self.settled_rejects(photos, HashMap::new(), mover);
    }

    /// The same for `Order::TrashRejects`, with what is known now of each of the
    /// photos. One about which nothing was ever told here stays.
    pub fn settled_rejects(
        &self,
        photos: Vec<Photo>,
        rejected: HashMap<PhotoId, Rejected>,
        mover: Mover,
    ) {
        self.send(Command::Settled(Settled {
            photos,
            rejected,
            mover,
        }));
    }

    /// Whether this photo of a run of `Order::TrashRejects` is to stay after all.
    /// Unlike `settled_rejects`, this counts at once, for all that is not on its
    /// way yet.
    pub fn spare(&self, id: PhotoId, is_spared: bool) {
        match is_spared {
            true => self.spared().insert(id),
            false => self.spared().remove(&id),
        };
    }

    fn spared(&self) -> MutexGuard<'_, HashSet<PhotoId>> {
        self.spared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends the last run after the photo that it is at. A photo that is only
    /// copied in part is given up. `Finished` still comes.
    pub fn stop(&self) {
        let stop = self.stop.lock().unwrap_or_else(PoisonError::into_inner);
        stop.store(true, Ordering::Relaxed);
        self.send(Command::Stop);
    }

    /// Looks for work that was cut off or not put back, and puts it right. The
    /// answer is `FileEvent::Repairing`, then `Repaired`. If a drive is missing,
    /// the same comes once more as soon as it is back.
    pub fn repair(&self) {
        self.send(Command::Repair);
    }

    /// Leaves the files as they are, see `forget_leftover`. The answer is that of
    /// `repair`, with nothing found.
    pub fn forget_leftover(&self) {
        self.send(Command::Forget);
    }

    /// Takes no more orders, and ends the run as `stop` does. It does not wait:
    /// `is_alive` says when all is done.
    pub fn close(&mut self) {
        self.stop();
        self.commands = None;
    }

    /// Does not wait when this is dropped. If the drive never answers, nothing
    /// else is left to do; the note about the work is there for the next start.
    pub fn leave(&mut self) {
        self.thread = None;
    }

    /// Whether it can answer at all.
    pub fn is_alive(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }
}

impl Drop for FileWorker {
    fn drop(&mut self) {
        self.close();
        let start = Instant::now();
        while self.is_alive() && start.elapsed() < LEAVE {
            thread::sleep(Duration::from_millis(1));
        }
    }
}

struct Thread {
    journal: PathBuf,
    events: Box<dyn Fn(FileEvent) + Send>,
    tools: Tools,
    spared: Spared,
    received: Receiver<Command>,
    /// What came while a run waited for its photos.
    waiting: VecDeque<Command>,
    /// What was prepared last.
    last: Option<Last>,
    /// The same for a new folder or its name, which can be asked for in between.
    last_folder: Option<Last>,
    /// A repair waits for it.
    is_drive_away: bool,
    /// Holds the ratings of photos whose files are in two places. With all photos
    /// of that run as they were before it.
    held: Option<(Mover, HashMap<PhotoId, Photo>)>,
}

struct Last {
    photos: Vec<Photo>,
    order: Order,
    on_clash: OnClash,
    plan: FilePlan,
}

impl Thread {
    fn work(&mut self) {
        while let Some(command) = self.next() {
            match command {
                Command::Prepare(photos, order, on_clash) => {
                    let prepared = plan(&photos, &order, on_clash);
                    let last = match order {
                        Order::NewFolder { .. } | Order::NameFolder { .. } => &mut self.last_folder,
                        _ => &mut self.last,
                    };
                    *last = Some(Last {
                        photos,
                        order,
                        on_clash,
                        plan: prepared.plan.clone(),
                    });
                    (self.events)(FileEvent::Prepared(prepared));
                }
                Command::Run(plan, stop) => {
                    self.held = None;
                    let run = || self.run(&plan, &stop);
                    let result = catch_unwind(AssertUnwindSafe(run));
                    let outcome = result.unwrap_or_else(|_| self.lost(&plan));
                    (self.events)(FileEvent::Finished(outcome));
                }
                // Too late. Dropping the mover releases the photos.
                Command::Settled(..) | Command::Stop => {}
                Command::Repair => self.repair(),
                Command::Forget => {
                    forget_leftover(&self.journal);
                    self.repair();
                }
            }
        }
        // The app ends. The ratings go where the photos are then.
        if self.held.is_some() {
            self.repair();
        }
    }

    /// The next command, or a repair once its drive is back.
    fn next(&mut self) -> Option<Command> {
        if let Some(command) = self.waiting.pop_front() {
            return Some(command);
        }
        if !self.is_drive_away {
            return self.received.recv().ok();
        }
        loop {
            match self.received.recv_timeout(LOOK) {
                Ok(command) => return Some(command),
                Err(RecvTimeoutError::Disconnected) => return None,
                Err(RecvTimeoutError::Timeout) if self.is_away() => {}
                Err(RecvTimeoutError::Timeout) => return Some(Command::Repair),
            }
        }
    }

    fn repair(&mut self) {
        let look = || {
            let _ = (self.tools.hook)(Moment::Look, &self.journal);
            contents(&self.journal)
        };
        let (folders, photos, steps) = caught(look).unwrap_or_default();
        let stamps = photos.iter().filter_map(|photo| {
            let stamp = stamp(photo).ok()?;
            Some((photo.clone(), (stamp.size, stamp.modified)))
        });
        let files = stamps.collect();
        let (go_on, is_quiet) = channel();
        let has_photos = !photos.is_empty();
        (self.events)(FileEvent::Repairing {
            folders,
            photos,
            files,
            steps,
            go_on,
        });
        let given = is_quiet.recv().ok();
        let mut taken_back = Vec::new();
        let work = |taken_back: &mut Vec<Step>| match leftover(&self.journal) {
            None => (Vec::new(), Vec::new(), true),
            Some(Leftover {
                lines,
                is_whole: true,
                ..
            }) => {
                // The user is told once.
                forget_leftover(&self.journal);
                (lines, Vec::new(), true)
            }
            Some(Leftover { lines, .. }) => {
                let repaired = repair_noting(&self.journal, &self.tools, taken_back);
                (lines, repaired.lines, repaired.is_over)
            }
        };
        // The app ends, and something may still be on its way to where they are.
        if has_photos && given.is_none() {
            let left = caught(|| leftover(&self.journal)).flatten();
            (self.events)(FileEvent::Repaired {
                found: left.map(|left| left.lines).unwrap_or_default(),
                left: Vec::new(),
                is_over: false,
                can_repair: true,
            });
            return;
        }
        // That of the run before knows the photos better.
        let (held, given) = match self.held.take() {
            Some(held) => (Some(held), given),
            None => (given.map(|mover| (mover, HashMap::new())), None),
        };
        let result = match held {
            None => caught(|| work(&mut taken_back)),
            // The library has to hear where they are before they are released.
            Some((mover, photos)) => {
                let mut result = None;
                let _ = mover.run(|lot| {
                    result = caught(|| work(&mut taken_back));
                    lot.unit(&[], || placed(&photos, &taken_back));
                });
                result
            }
        };
        let (found, left, is_over) = result.unwrap_or_else(|| {
            let line = format!("Earlier file work could not be put right: {INTERNAL}.");
            (vec![line], Vec::new(), false)
        });
        drop(given);
        self.is_drive_away = !is_over && self.is_away();
        (self.events)(FileEvent::Repaired {
            found,
            left,
            is_over,
            can_repair: !is_over && caught(|| is_readable(&self.journal)).unwrap_or(false),
        });
    }

    fn is_away(&self) -> bool {
        caught(|| is_away(&self.journal)).unwrap_or(false)
    }

    /// The outcome after a panic outside of all that is prepared for one.
    fn lost(&self, plan: &FilePlan) -> Outcome {
        let photos = plan.units.iter().flat_map(photos_in);
        Outcome {
            failed: photos
                .map(|photo| Skipped {
                    photo,
                    reason: INTERNAL.to_owned(),
                })
                .collect(),
            needs_repair: caught(|| leftover(&self.journal))
                .is_none_or(|left| left.is_some_and(|left| !left.is_whole)),
            ..Outcome::nothing(plan.work)
        }
    }

    fn run(&mut self, plan: &FilePlan, stop: &AtomicBool) -> Outcome {
        let events = &*self.events;
        let (received, waiting) = (&self.received, &mut self.waiting);
        // Also freezes the photos, when it is called for the first time.
        let mut settle = |ask: FileEvent| {
            events(ask);
            wait(received, waiting, stop)
        };
        let is_it = |last: &mut Last| last.plan == *plan;
        let last = self.last_folder.take_if(is_it);
        let last = last.or_else(|| self.last.take().filter(|last| last.plan == *plan));
        let is_about_folders = matches!(plan.work, Work::NewFolder | Work::RemoveFolder);
        let is_about_photos = !is_about_folders && !plan.units.is_empty();
        let mut photos = HashMap::new();
        let mut settled = None;
        if let Some(last) = &last
            && is_about_photos
        {
            photos = last.photos.iter().map(|p| (p.id, p.clone())).collect();
            let mains = plan.units.iter().flat_map(|unit| mains(unit, &photos));
            settled = settle(FileEvent::Freeze(mains.collect()));
        }

        let mut settle = |mover| settle(FileEvent::Settle(mover));
        let mut runner = Runner::new(plan.work, &self.tools, stop, &mut settle, events);
        let Some(last) = last else {
            runner.fail_rest(plan, CHANGED);
            return runner.outcome;
        };
        let mut now = plan.clone();
        if is_about_photos {
            let Some(settled) = settled else {
                runner.photos = photos;
                runner.stopped();
                runner.fail_rest(plan, STOPPED);
                return runner.outcome;
            };
            // The folder may not be open any more. Then the photos are as they were.
            let fresh = settled.photos.into_iter();
            photos.extend(fresh.map(|photo| (photo.id, photo)));
            let again = again(plan, &photos, &last.order, last.on_clash);
            runner.photos = photos;
            runner.mover = Some(settled.mover);
            if plan.work == Work::Copy {
                runner.order = Some((last.order.clone(), last.on_clash));
            }
            if let Order::TrashRejects = last.order {
                runner.rejected = Some(settled.rejected);
                runner.spared = Arc::clone(&self.spared);
            }
            match again {
                Ok((plan, lost)) => {
                    now = plan;
                    runner.lost(lost);
                }
                Err(reason) => {
                    runner.fail_rest(plan, &reason);
                    return runner.outcome;
                }
            }
        }
        let work = || runner.carry_out(&now, &self.journal);
        if catch_unwind(AssertUnwindSafe(work)).is_err() {
            runner.give_up(&now, &self.journal);
        }
        // Else the mover is dropped here, before anyone hears of the end.
        if runner.outcome.needs_repair {
            let photos = std::mem::take(&mut runner.photos);
            self.held = runner.mover.take().map(|mover| (mover, photos));
        }
        let mut outcome = runner.outcome;
        if matches!(plan.work, Work::Move | Work::CopyThenRemove) {
            outcome.left = left_behind(&now, outcome.done.iter().map(|done| &done.unit));
        }
        outcome
    }
}

/// The photos that a repair has moved, by where their main files were before it.
/// `None` for one that is not found. A JPEG that was listed alone belongs to its pair
/// now. `photos` are as they were before the run.
pub(super) fn placed(
    photos: &HashMap<PhotoId, Photo>,
    steps: &[Step],
) -> Vec<(PathBuf, Option<Photo>)> {
    let mut listed: HashMap<PathBuf, Vec<Photo>> = HashMap::new();
    let mut find = |to: &Path| {
        let is_it = |path: &PathBuf| path == to;
        let mut before = photos.values();
        if let Some(photo) =
            before.find(|photo| is_it(&photo.primary) || photo.paired.iter().any(is_it))
        {
            return Some(photo.clone());
        }
        let folder = folder(to);
        let there = listed.entry(folder.to_owned()).or_insert_with(|| {
            let found = caught(|| scan(folder, false).ok());
            found.flatten().unwrap_or_default()
        });
        // A drive can list accents in another form.
        let name = composed_path(to);
        let mut there = there.iter();
        let is_it = |path: &PathBuf| composed_path(path) == name;
        there
            .find(|photo| is_it(&photo.primary) || photo.paired.iter().any(is_it))
            .cloned()
    };
    let ends = ends(steps).into_iter();
    let ends = ends.filter(|(from, _)| kind_of(from).is_some());
    let mut placed: Vec<_> = ends.map(|(from, to)| (from, find(&to))).collect();
    // The rest of a pair can have been listed alone where it is.
    let moved: HashSet<PathBuf> = placed.iter().map(|(from, _)| from.clone()).collect();
    let found = placed.iter().filter_map(|(_, photo)| photo.as_ref());
    let rest = found.flat_map(|photo| photo.paired.iter().map(move |path| (path, photo)));
    let rest = rest.filter(|(path, _)| !moved.contains(*path));
    let rest: Vec<_> = rest
        .map(|(path, photo)| (path.clone(), Some(photo.clone())))
        .collect();
    placed.extend(rest);
    placed
}

/// Where the files that `steps` move were before all of them, and are after.
fn ends(steps: &[Step]) -> Vec<(PathBuf, PathBuf)> {
    let mut ends: Vec<(PathBuf, PathBuf)> = Vec::new();
    for step in steps {
        let Some(to) = &step.to else { continue };
        match ends.iter_mut().find(|(_, now)| *now == step.from) {
            Some((_, now)) => now.clone_from(to),
            None => ends.push((step.from.clone(), to.clone())),
        }
    }
    ends.retain(|(from, to)| from != to);
    ends
}

/// `None` after a panic.
fn caught<T>(work: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(work)).ok()
}

/// `None` if it was stopped before the photos were ready.
fn wait(
    received: &Receiver<Command>,
    waiting: &mut VecDeque<Command>,
    stop: &AtomicBool,
) -> Option<Settled> {
    while !stop.load(Ordering::Relaxed) {
        match received.recv() {
            Ok(Command::Settled(settled)) => return Some(settled),
            Ok(Command::Stop) => {}
            Ok(command) => waiting.push_back(command),
            Err(_) => return None,
        }
    }
    None
}

/// A panic while planning has changed nothing.
fn plan(photos: &[Photo], order: &Order, on_clash: OnClash) -> Prepared {
    let result = catch_unwind(AssertUnwindSafe(|| prepare(photos, order, on_clash)));
    result.unwrap_or_else(|_| Prepared {
        plan: FilePlan {
            work: Work::Copy,
            units: Vec::new(),
            skipped: Vec::new(),
            left: Vec::new(),
        },
        clashes: 0,
        bytes: 0,
        free: None,
        protected: 0,
        problem: Some(format!("This cannot be done: {INTERNAL}.")),
    })
}

/// Makes the plan again for its photos, as they are now. Also returns those that
/// are no longer in it.
fn again(
    old: &FilePlan,
    photos: &HashMap<PhotoId, Photo>,
    order: &Order,
    on_clash: OnClash,
) -> Result<(FilePlan, Vec<Skipped>), String> {
    let mut ids = HashSet::new();
    let own = old.units.iter().flat_map(|unit| &unit.photos);
    let own = own.filter(|id| ids.insert(**id));
    let fresh: Vec<Photo> = own.filter_map(|id| photos.get(id)).cloned().collect();
    let mut order = order.clone();
    if let Order::Rename(names) = &mut order {
        names.retain(|(id, _)| ids.contains(id));
    }
    let now = plan(&fresh, &order, on_clash);
    if let Some(problem) = now.problem {
        return Err(problem.trim_end_matches('.').to_owned());
    }
    if now.plan.work != old.work {
        return Err("the drives have changed; try again".to_owned());
    }
    let known: HashSet<&Path> = old.skipped.iter().map(|s| s.photo.as_path()).collect();
    let skipped = now.plan.skipped.iter();
    let mut lost: Vec<Skipped> = skipped
        .filter(|skipped| !known.contains(skipped.photo.as_path()))
        .cloned()
        .collect();
    let mut told: HashSet<PathBuf> = lost.iter().map(|lost| lost.photo.clone()).collect();
    told.extend(now.plan.units.iter().flat_map(photos_in));
    for unit in &old.units {
        let files = photos_in(unit);
        if !files.iter().any(|file| told.contains(file)) {
            lost.extend(files.into_iter().map(|photo| Skipped {
                photo,
                reason: CHANGED.to_owned(),
            }));
        }
    }
    Ok((now.plan, lost))
}
