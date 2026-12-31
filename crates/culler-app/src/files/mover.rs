//! Stands in for `Library::freeze` and what it returns, until ratings can follow
//! a moved photo. The calls are the same.

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::thread;

use culler_core::Photo;

/// For each photo its main file before, and the photo now. `None` if it is not
/// known where it is.
pub type Moves = Vec<(PathBuf, Option<Photo>)>;

/// Tells others of moved photos. While it exists, changes to the photos are held
/// back; dropping it, also by a panic, releases those that were not moved.
#[must_use = "dropping it means that the photos can be saved again"]
pub struct Mover {
    tell: Box<dyn Fn(Moves) + Send>,
}

impl Mover {
    pub fn new(tell: Box<dyn Fn(Moves) + Send>) -> Self {
        Self { tell }
    }

    /// Does one lot, each photo in a `unit` of it. No photo may be moved twice.
    /// Returns the panic if there was one in `work`. What was done until then is
    /// known all the same.
    pub fn run(&self, work: impl FnOnce(&mut Lot)) -> thread::Result<()> {
        let mut lot = Lot::default();
        let result = catch_unwind(AssertUnwindSafe(|| work(&mut lot)));
        let lost = lot.begun.into_iter().map(|from| (from, None));
        let mut moves = lot.done;
        moves.extend(lost);
        (self.tell)(moves);
        result
    }
}

impl fmt::Debug for Mover {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Mover")
    }
}

#[derive(Default)]
pub struct Lot {
    done: Moves,
    /// Of the unit begun but not ended.
    begun: Vec<PathBuf>,
}

impl Lot {
    /// Moves the photos with these main files, all or none. What `work` leaves
    /// out of its answer must be where it was.
    pub fn unit(&mut self, photos: &[&Path], work: impl FnOnce() -> Moves) {
        self.begun = photos.iter().map(|path| path.to_path_buf()).collect();
        self.done.extend(work());
        self.begun.clear();
    }
}
