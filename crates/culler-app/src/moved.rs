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
//! must not hold up another folder. The window's thread never takes one.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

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
    /// saved yet go there. `None` if that is not known, and then they are given
    /// up. What the photo looks like and how it is rated is not taken from this.
    pub to: Option<Photo>,
}

/// The moves in one open folder that its watcher does not know yet, by lot: only
/// within a lot can photos swap their names.
#[derive(Default)]
pub(crate) struct Gate(Mutex<Vec<Vec<Moved>>>);

/// The gate of the folder that is open now.
pub(crate) type SharedGate = Arc<Mutex<Arc<Gate>>>;

impl Gate {
    pub fn hold(&self) -> MutexGuard<'_, Vec<Vec<Moved>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub fn is_held(&self) -> bool {
        self.0.try_lock().is_err()
    }
}

/// For the thread that moves photos.
#[derive(Clone)]
pub struct Mover {
    gate: SharedGate,
    outbox: Arc<Outbox>,
}

impl Mover {
    pub(crate) fn new(gate: SharedGate, outbox: Arc<Outbox>) -> Self {
        Self { gate, outbox }
    }

    /// Does one lot. `work` moves photos, all files of each, and returns the main
    /// file of each before and the photo now, as in [`Moved`]. The photos must be
    /// settled, see `Library::freeze`; once the library knows where they are,
    /// their ratings are saved again.
    pub fn run(&self, work: impl FnOnce() -> Vec<(PathBuf, Option<Photo>)>) {
        let gate = Arc::clone(&self.gate.lock().unwrap_or_else(PoisonError::into_inner));
        let mut moves = gate.hold();
        let moved = work().into_iter().map(|(from, mut to)| {
            // As the folder watcher does with what it lists.
            if let Some(to) = &mut to {
                to.modified_day = day_of(to.modified, &Local);
            }
            Moved { from, to }
        });
        let moved: Vec<_> = moved.collect();
        moves.push(moved.clone());
        self.outbox.send(Finished::Moved(moved));
    }
}
