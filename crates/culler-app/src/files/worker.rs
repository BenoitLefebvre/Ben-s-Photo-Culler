//! The thread that works on files.

use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use culler_core::files::{FilePlan, OnClash, Skipped, Work};
use culler_core::{Photo, PhotoId};

use super::prepare::{photos_in, prepare};
use super::run::{Runner, mains};
use super::{CHANGED, FileEvent, INTERNAL, Mover, Order, Outcome, Prepared, STOPPED, Tools};

/// Works on files on a thread of its own, one order after the other. Dropping it
/// stops the work after the photo that it is at, and waits for that.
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
    thread: Option<JoinHandle<()>>,
}

enum Command {
    Prepare(Vec<Photo>, Order, OnClash),
    Run(FilePlan, Arc<AtomicBool>),
    Settled(Vec<Photo>, Mover),
    /// Only wakes the thread.
    Stop,
}

impl FileWorker {
    /// `journal` is the file to note the work in, always the same one. `events`
    /// is called on the thread of the worker.
    pub fn new(journal: PathBuf, events: Box<dyn Fn(FileEvent) + Send>) -> Self {
        Self::with_tools(journal, events, Tools::default())
    }

    pub(super) fn with_tools(
        journal: PathBuf,
        events: Box<dyn Fn(FileEvent) + Send>,
        tools: Tools,
    ) -> Self {
        let (commands, received) = channel();
        let work = move || {
            Thread {
                journal,
                events,
                tools,
                received,
                waiting: VecDeque::new(),
                last: None,
            }
            .work();
        };
        let thread = thread::Builder::new().name("files".to_owned()).spawn(work);
        Self {
            commands: Some(commands),
            stop: Mutex::default(),
            // Without a thread, each command says so by a missing answer.
            thread: thread.ok(),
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
        let stop = Arc::<AtomicBool>::default();
        *self.stop.lock().unwrap_or_else(PoisonError::into_inner) = Arc::clone(&stop);
        self.send(Command::Run(plan, stop));
    }

    /// The answer to `FileEvent::Freeze` and `FileEvent::Settle`: the photos as
    /// they are now, with their sidecars, and what freezing them returned. Those
    /// that are not listed any more can be left out.
    pub fn settled(&self, photos: Vec<Photo>, mover: Mover) {
        self.send(Command::Settled(photos, mover));
    }

    /// Ends the last run after the photo that it is at. A photo that is only
    /// copied in part is given up. `Finished` still comes.
    pub fn stop(&self) {
        let stop = self.stop.lock().unwrap_or_else(PoisonError::into_inner);
        stop.store(true, Ordering::Relaxed);
        self.send(Command::Stop);
    }

    fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }
}

impl Drop for FileWorker {
    fn drop(&mut self) {
        self.stop();
        self.commands = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Thread {
    journal: PathBuf,
    events: Box<dyn Fn(FileEvent) + Send>,
    tools: Tools,
    received: Receiver<Command>,
    /// What came while a run waited for its photos.
    waiting: VecDeque<Command>,
    /// What was prepared last.
    last: Option<Last>,
}

struct Last {
    photos: Vec<Photo>,
    order: Order,
    on_clash: OnClash,
    plan: FilePlan,
}

impl Thread {
    fn work(&mut self) {
        while let Some(command) = self
            .waiting
            .pop_front()
            .or_else(|| self.received.recv().ok())
        {
            match command {
                Command::Prepare(photos, order, on_clash) => {
                    let prepared = plan(&photos, &order, on_clash);
                    self.last = Some(Last {
                        photos,
                        order,
                        on_clash,
                        plan: prepared.plan.clone(),
                    });
                    (self.events)(FileEvent::Prepared(prepared));
                }
                Command::Run(plan, stop) => {
                    let outcome = self.run(&plan, &stop);
                    (self.events)(FileEvent::Finished(outcome));
                }
                // Too late. Dropping the mover releases the photos.
                Command::Settled(..) | Command::Stop => {}
            }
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
        let last = self.last.take().filter(|last| last.plan == *plan);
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
            let Some((fresh, mover)) = settled else {
                runner.photos = photos;
                runner.stopped();
                runner.fail_rest(plan, STOPPED);
                return runner.outcome;
            };
            // The folder may not be open any more. Then the photos are as they were.
            photos.extend(fresh.into_iter().map(|photo| (photo.id, photo)));
            let again = again(plan, &photos, &last.order, last.on_clash);
            runner.photos = photos;
            runner.mover = Some(mover);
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
        // The mover is dropped before anyone hears of the end.
        runner.outcome
    }
}

/// `None` if it was stopped before the photos were ready.
fn wait(
    received: &Receiver<Command>,
    waiting: &mut VecDeque<Command>,
    stop: &AtomicBool,
) -> Option<(Vec<Photo>, Mover)> {
    while !stop.load(Ordering::Relaxed) {
        match received.recv() {
            Ok(Command::Settled(photos, mover)) => return Some((photos, mover)),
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
