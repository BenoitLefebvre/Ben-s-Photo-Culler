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
//! must not hold up another folder. Only if two folders have photos in common,
//! the first scan of the later one waits for a lot begun before. The window's
//! thread never takes a gate.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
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
    /// which the user is told, and what is found there later is a new photo. What the photo looks like and how it is rated is not taken from this.
    pub to: Option<Photo>,
}

/// The moves in one open folder that its watcher does not know yet, by lot: only
/// within a lot can photos swap their names.
#[derive(Default)]
pub(crate) struct Gate {
    folder: PathBuf,
    lots: Mutex<Vec<Vec<Moved>>>,
    /// Those of folders open before, in which a lot may still be going on.
    earlier: Mutex<Vec<Arc<Gate>>>,
}

/// The gate of the folder that is open now.
pub(crate) type SharedGate = Arc<Mutex<Arc<Gate>>>;

impl Gate {
    /// For a folder that is opened after that of `last`.
    pub fn after(last: &Arc<Self>, folder: PathBuf) -> Self {
        let mut earlier = last.earlier().clone();
        earlier.push(Arc::clone(last));
        earlier.retain(|gate| folder.starts_with(&gate.folder) || gate.folder.starts_with(&folder));
        Self {
            folder,
            lots: Mutex::default(),
            earlier: Mutex::new(earlier),
        }
    }

    /// This lock is held only for a moment.
    fn earlier(&self) -> MutexGuard<'_, Vec<Arc<Self>>> {
        self.earlier.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for lots begun before the folder was opened.
    pub fn wait_for_earlier(&self) {
        // They stay in the list meanwhile, for a folder that is opened next.
        let earlier = self.earlier().clone();
        for gate in &earlier {
            drop(gate.hold());
        }
        self.earlier().clear();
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
    gate: SharedGate,
    outbox: Arc<Outbox>,
}

impl Mover {
    pub(crate) fn new(number: u64, gate: SharedGate, outbox: Arc<Outbox>) -> Self {
        Self {
            number,
            gate,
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
        let current = || Arc::clone(&self.gate.lock().unwrap_or_else(PoisonError::into_inner));
        let mut gate = current();
        let mut lots = gate.hold();
        // Another folder may have been opened while this waited. Its scan does
        // not wait for a lot that begins only now.
        loop {
            let now = current();
            if Arc::ptr_eq(&now, &gate) {
                break;
            }
            drop(lots);
            gate = now;
            lots = gate.hold();
        }
        let mut lot = Lot::default();
        let result = catch_unwind(AssertUnwindSafe(|| work(&mut lot)));
        let moved = lot.finish();
        lots.push(moved.clone());
        self.outbox.send(Finished::Moved {
            mover: self.number,
            gate: Arc::clone(&gate),
            moved,
        });
        result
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
}

impl Lot {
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
