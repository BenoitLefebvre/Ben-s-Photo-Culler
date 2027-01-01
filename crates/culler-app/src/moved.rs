//! How the library and the folder watcher learn that the app itself has moved
//! photos, so that neither takes them for deleted and new ones.
//!
//! The thread that moves files works in lots. For each it holds the [`Gate`] of
//! the open folder, and before it lets go, it leaves the moves in it for the
//! watcher and sends them to the library. A scan holds the gate too, from before
//! it lists until it has reported. So no scan sees half of a photo's files, and
//! whatever the library hears about a folder comes in the order it happened.
//!
//! Each open folder has a gate of its own: a scan that is stuck on a dead drive
//! must not hold up another folder. If a lot is moving photos of a folder that is
//! just being opened, its first scan waits for the end of that lot, whichever
//! folder the lot began in. The window's thread never waits for either.

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread;

use chrono::Local;
use culler_core::Photo;

use crate::day::day_of;
use crate::jobs::{Finished, Outbox};

/// A photo that has another place or name now.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Moved {
    /// Its main file before.
    pub from: PathBuf,
    /// Its files now, also if they are no longer in the open folder: ratings not
    /// saved yet go there. `None` if that is not known. Then they are given up,
    /// which the user is told, and what is found there later is a new photo.
    ///
    /// What the photo looks like and how it is rated is not taken from this.
    pub to: Option<Photo>,
}

/// The moves in one open folder that its watcher does not know yet, by lot: only
/// within a lot can photos swap their names.
#[derive(Default)]
pub(crate) struct Gate {
    lots: Mutex<Vec<Vec<Moved>>>,
    /// The lots that were moving photos of this folder when it was opened.
    before: Vec<Running>,
}

/// Locked until the library has been sent what the lot has moved.
type Running = Arc<Mutex<()>>;

/// What the window and the thread that moves photos share. Its lock is only ever
/// held for a moment.
#[derive(Default)]
pub(crate) struct Current {
    /// That of the folder that is open now.
    pub gate: Arc<Gate>,
    /// The lots going on, with the number of the mover. A lot belongs to the
    /// folder that was open when it began, which may be another one by now.
    running: Vec<(u64, Running)>,
}

pub(crate) type Shared = Arc<Mutex<Current>>;

pub(crate) fn lock(shared: &Shared) -> MutexGuard<'_, Current> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Current {
    /// Makes the gate for a folder that is being opened. `is_of` says whether a
    /// mover has photos in it.
    pub fn open(&mut self, is_of: impl Fn(u64) -> bool) -> Arc<Gate> {
        let before = self.running.iter().filter(|(mover, _)| is_of(*mover));
        let before = before.map(|(_, running)| Arc::clone(running)).collect();
        self.gate = Arc::new(Gate {
            before,
            ..Gate::default()
        });
        Arc::clone(&self.gate)
    }
}

impl Gate {
    /// Waits for lots begun before the folder was opened. Else a scan could list
    /// an old name that the library hears of after the move. Not to be called
    /// while the gate is held, as the next lot could need it.
    pub fn wait_for_lots_before(&self) {
        for running in &self.before {
            drop(running.lock().unwrap_or_else(PoisonError::into_inner));
        }
    }

    /// Whether `wait_for_lots_before` would wait.
    pub fn has_lots_before(&self) -> bool {
        let is_running =
            |running: &Running| matches!(running.try_lock(), Err(TryLockError::WouldBlock));
        self.before.iter().any(is_running)
    }

    pub fn hold(&self) -> MutexGuard<'_, Vec<Vec<Moved>>> {
        self.lots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub fn is_held(&self) -> bool {
        self.lots.try_lock().is_err()
    }
}

/// For the thread that moves photos. It comes from `Library::freeze`, and until
/// it is dropped, changes to those photos are held. The library hears of that
/// drop after all moves, so nothing is saved to where a photo no longer is.
#[must_use = "dropping it means that the photos can be saved again"]
pub struct Mover {
    number: u64,
    shared: Shared,
    outbox: Arc<Outbox>,
}

impl Mover {
    pub(crate) fn new(number: u64, shared: Shared, outbox: Arc<Outbox>) -> Self {
        Self {
            number,
            shared,
            outbox,
        }
    }

    pub(crate) fn number(&self) -> u64 {
        self.number
    }

    /// Does one lot. `work` moves photos, each in a `unit` of the lot. The photos
    /// must be settled, see `Library::settled`. Those that were moved can be saved
    /// again as soon as the library knows where they are, so none may be moved
    /// twice.
    ///
    /// Returns the panic if there was one in `work`. What was done until then is
    /// known all the same.
    pub fn run(&self, work: impl FnOnce(&mut Lot)) -> thread::Result<()> {
        let running = Running::default();
        let is_running = running.lock().unwrap_or_else(PoisonError::into_inner);
        let mut gate = Arc::clone(&lock(&self.shared).gate);
        let mut lots = gate.hold();
        // Another folder may have been opened while this waited. From here on, a
        // folder that is opened knows of the lot.
        loop {
            let mut current = lock(&self.shared);
            if Arc::ptr_eq(&current.gate, &gate) {
                current.running.push((self.number, Arc::clone(&running)));
                break;
            }
            let now = Arc::clone(&current.gate);
            drop(current);
            drop(lots);
            gate = now;
            lots = gate.hold();
        }
        let mut lot = Lot::default();
        let result = catch_unwind(AssertUnwindSafe(|| work(&mut lot)));
        let kept = std::mem::take(&mut lot.kept);
        let moved = lot.finish();
        lots.push(moved.clone());
        self.outbox.send(Finished::Moved {
            mover: self.number,
            gate: Arc::clone(&gate),
            moved,
            kept,
        });
        drop(is_running);
        let is_other = |(_, other): &(u64, Running)| !Arc::ptr_eq(other, &running);
        lock(&self.shared).running.retain(is_other);
        result
    }
}

impl fmt::Debug for Mover {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Mover({})", self.number)
    }
}

impl Drop for Mover {
    fn drop(&mut self) {
        self.outbox.send(Finished::Thaw(self.number));
    }
}

/// What was moved together.
#[derive(Default)]
pub struct Lot {
    done: Vec<Moved>,
    /// Of the unit begun but not ended.
    begun: Vec<PathBuf>,
    kept: Vec<PathBuf>,
}

impl Lot {
    /// Photos with these main files, as they are now, are not finished: they can
    /// be moved once more, and until then nothing is saved.
    pub(crate) fn keep(&mut self, photos: impl IntoIterator<Item = PathBuf>) {
        self.kept.extend(photos);
    }

    /// Moves the photos with these main files, all or none. `work` returns for
    /// each that was moved the main file before and the photo now, as in
    /// [`Moved`]; what it leaves out must be where it was. If it panics, nobody
    /// knows where they are.
    pub fn unit(&mut self, photos: &[&Path], work: impl FnOnce() -> Vec<(PathBuf, Option<Photo>)>) {
        self.begun = photos.iter().map(|path| path.to_path_buf()).collect();
        let moved = work().into_iter().map(|(from, to)| Moved { from, to });
        self.done.extend(moved);
        self.begun.clear();
    }

    fn finish(self) -> Vec<Moved> {
        let lost = self.begun.into_iter().map(|from| Moved { from, to: None });
        let mut moved = self.done;
        moved.extend(lost);
        for to in moved.iter_mut().filter_map(|moved| moved.to.as_mut()) {
            // As the folder watcher does with what it lists.
            to.modified_day = day_of(to.modified, &Local);
        }
        moved
    }
}
