//! Moving, copying, renaming and trashing photos.
//!
//! `culler_core::files` decides what happens to which file. [`FileWorker`] looks
//! at the disk for it and carries the plan out on a thread of its own, one photo
//! with all its files at a time: all of them arrive, or all stay. Before it
//! touches anything it notes in a journal what it is about to do. That file is
//! there only while work is going on, so one found at the start of the app means
//! that it was cut off: see [`leftover`] and [`repair_leftover`].

mod disk;
mod journal;
mod prepare;
mod repair;
mod run;
#[cfg(test)]
pub(crate) mod tests;
mod worker;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::SystemTime;
use std::{fmt, io};

use culler_core::files::{Done, FilePlan, Skipped, Work};
use culler_core::{Photo, PhotoId};

pub(crate) use crate::moved::{Lot, Mover};
pub(crate) use prepare::is_in_trash;
pub use repair::{Leftover, Repaired, forget_leftover, leftover, repair_leftover};
pub use worker::FileWorker;

pub(crate) use disk::{Moment, flush, remove, stamp};
pub(crate) use run::follow_steps;

/// The reason with a capital and a full stop. Kept, since there are only a few.
#[cfg(not(target_os = "macos"))]
fn as_sentence(reason: &'static str) -> &'static str {
    use std::collections::BTreeMap;
    use std::sync::{Mutex, PoisonError};
    static KNOWN: Mutex<BTreeMap<&'static str, &'static str>> = Mutex::new(BTreeMap::new());
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    known.entry(reason).or_insert_with(|| {
        let mut letters = reason.chars();
        let first = letters.next().map(|first| first.to_uppercase().to_string());
        let sentence = format!("{}{}.", first.unwrap_or_default(), letters.as_str());
        Box::leak(sentence.into_boxed_str())
    })
}

/// Why no folder can be made in `folder`, as a sentence. Reads the disk.
pub(crate) fn why_not_writable(folder: &Path) -> Option<&'static str> {
    use disk::Problem;
    let problem = disk::check_writable(folder).err()?;
    Some(match problem {
        Problem::Locked => "This folder is read-only or locked.",
        Problem::ReadOnly => "This drive is read-only.",
        #[cfg(target_os = "macos")]
        Problem::Unfit(_) => {
            "Nothing is moved, renamed or made on a FAT or exFAT drive: the system does not \
             keep the numbers that files are told apart by."
        }
        // There are more kinds of such drives there, each with its reason.
        #[cfg(not(target_os = "macos"))]
        Problem::Unfit(reason) => as_sentence(reason),
        Problem::Gone => "This folder was not found.",
        _ => "This drive reported an error, or was disconnected.",
    })
}

/// What the user wants.
#[derive(Debug, Clone)]
pub enum Order {
    Transfer {
        to: PathBuf,
        how: How,
    },
    /// The new base names, without extension.
    Rename(Vec<(PhotoId, String)>),
    Trash,
    /// The same for photos that are rejected, and only as long as they are: see
    /// `Rejected`.
    TrashRejects,
    /// Makes "New folder", with a number if there is one.
    NewFolder {
        parent: PathBuf,
    },
    /// Gives a folder that was just made its name. What it reports takes the
    /// place of the new folder in the history: undoing it removes the folder.
    NameFolder {
        folder: PathBuf,
        name: String,
    },
    /// Takes back what an earlier [`Outcome`] says was done, also that of an undo.
    Undo {
        work: Work,
        done: Vec<Done>,
    },
}

/// The state of a file when it was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub size: u64,
    pub modified: SystemTime,
}

/// The files that say that a photo is rejected, as they were when the app read
/// that. Another app may have changed the rating since. Or why the photo has to
/// stay.
pub type Rejected = Result<Vec<(PathBuf, Seen)>, &'static str>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// Moves within a drive and copies to another.
    Auto,
    Copy,
    Move,
}

/// What an order would do.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub plan: FilePlan,
    /// Photos whose name is taken in the target folder.
    pub clashes: usize,
    /// The size of all files in the plan.
    pub bytes: u64,
    /// The free space on the drive of the target folder.
    pub free: Option<u64>,
    /// Why nothing can be done, as a sentence. The plan is not to be run then.
    pub problem: Option<String>,
    /// Photos going to the Recycle Bin with a file that Windows marks as
    /// read-only. They go like the others, so the question names them.
    pub protected: usize,
}

#[derive(Debug)]
pub enum FileEvent {
    Prepared(Prepared),
    /// The work begins. Freeze the photos with these main files, all at once,
    /// and answer with `FileWorker::settled` as soon as they are settled. If they are
    /// only copied, they can be saved again right after that.
    Freeze(Vec<PathBuf>),
    /// The next lot begins. Answer as before, also to give a scan that waits its
    /// turn.
    Settle(Mover),
    /// So many more bytes were copied. Reading them back takes as long again.
    Copied(u64),
    /// Photos that take over each other's names are moved together, all or none,
    /// so `stop` has to wait for the end. This many of all steps are done. Only
    /// sent if there are so many that it takes long.
    Together {
        done: usize,
        all: usize,
    },
    UnitDone(Done),
    UnitFailed {
        photos: Vec<PathBuf>,
        reason: String,
    },
    /// Comes once for each `run`, whatever happened, after the `Mover` was
    /// dropped. Only if it `needs_repair`, the mover is dropped after that.
    Finished(Outcome),
    /// Work that was cut off is looked for, or put right.
    Repairing {
        folders: Vec<PathBuf>,
        /// The main files, before and after.
        photos: Vec<PathBuf>,
        /// The sizes and dates of those that are there.
        files: HashMap<PathBuf, (u64, SystemTime)>,
        /// From where to where each was to be moved, in this order.
        steps: Vec<(PathBuf, PathBuf)>,
        /// Nothing is moved before this gets what freezing the photos returned,
        /// once no rating of theirs is still to be saved. If it is dropped although
        /// there are photos, the repair waits for the next start.
        go_on: Sender<Mover>,
    },
    /// `found` is what there was, one sentence or more each; nothing if all is
    /// well. `left` is what could not be put right. Unless that `is_over`, no
    /// other work can start, and the same is told at each start, until it was
    /// put right or `forget_leftover` is called.
    Repaired {
        found: Vec<String>,
        left: Vec<String>,
        is_over: bool,
        /// If not over, trying again can help.
        can_repair: bool,
    },
}

#[derive(Debug, Clone)]
pub struct Outcome {
    pub work: Work,
    /// In the order in which it was done.
    pub done: Vec<Done>,
    /// Photos that should have moved to another drive and are complete there,
    /// but whose originals are not all gone. They are in `failed` as well. To
    /// undo them is to undo a `Work::Copy`.
    pub copied: Vec<Done>,
    pub failed: Vec<Skipped>,
    /// Files of the photos in `done` that a move has left where they were.
    pub left: Vec<PathBuf>,
    pub is_stopped: bool,
    /// The files of a photo are in two places and could not be put together
    /// again, or a drive went away in the middle of one, so that something may be
    /// left there. The journal is still there: offer `leftover`. No other work
    /// can start before that.
    pub needs_repair: bool,
}

impl Outcome {
    /// Of work that has not done anything.
    pub(crate) fn nothing(work: Work) -> Self {
        Self {
            work,
            done: Vec::new(),
            copied: Vec::new(),
            failed: Vec::new(),
            left: Vec::new(),
            is_stopped: false,
            needs_repair: false,
        }
    }
}

/// For each photo its main file before, and the photo now. `None` if it is not
/// known where it is.
type Moves = Vec<(PathBuf, Option<Photo>)>;

pub(crate) type Trash = dyn Fn(&Path) -> Result<PathBuf, NotTrashed> + Send + Sync;

/// Why a file is not known to be in the Trash, in words for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotTrashed {
    /// The file is where it was, or it went to the Trash and the system did not
    /// say where: whoever asked looks whether it is still there.
    Unknown(String),
    /// The system deleted the file instead. Nothing brings it back, so this
    /// must reach the user.
    Deleted(String),
}

impl NotTrashed {
    pub fn reason(&self) -> &str {
        match self {
            Self::Unknown(reason) | Self::Deleted(reason) => reason,
        }
    }
}

impl From<String> for NotTrashed {
    fn from(reason: String) -> Self {
        Self::Unknown(reason)
    }
}

impl From<&str> for NotTrashed {
    fn from(reason: &str) -> Self {
        Self::Unknown(reason.to_owned())
    }
}

/// What that says if the drive has none. No other file of it can go there either.
pub const NO_TRASH: &str = "This drive has no Trash.";
pub(crate) const HAS_NO_TRASH: &str = "this drive has no Trash";

/// What puts a file in the Trash of its drive and returns where it is there. By
/// default it is macOS. Tests must not reach the user's Trash.
#[derive(Clone)]
pub struct TrashCan(Arc<Trash>);

impl TrashCan {
    pub fn new(trash: impl Fn(&Path) -> Result<PathBuf, String> + Send + Sync + 'static) -> Self {
        Self(Arc::new(move |file| trash(file).map_err(Into::into)))
    }
}

impl Default for TrashCan {
    // Only Windows answers with the type itself.
    #[allow(clippy::useless_conversion)]
    fn default() -> Self {
        Self(Arc::new(|file| {
            crate::platform::trash(file).map_err(Into::into)
        }))
    }
}

impl fmt::Debug for TrashCan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TrashCan")
    }
}

pub(crate) type Step = dyn Fn(Moment, &Path) -> io::Result<()> + Send + Sync;

/// What the tests replace: they must not reach the user's Trash, and step in at
/// certain moments.
pub(crate) struct Tools {
    pub(crate) trash: Box<Trash>,
    pub(crate) hook: Box<Step>,
}

impl Tools {
    pub(crate) fn with_trash(TrashCan(trash): TrashCan) -> Self {
        Self {
            trash: Box::new(move |file| trash(file)),
            ..Self::default()
        }
    }
}

impl Default for Tools {
    // Only Windows answers with the type itself.
    #[allow(clippy::useless_conversion)]
    fn default() -> Self {
        Self {
            trash: Box::new(|file| crate::platform::trash(file).map_err(Into::into)),
            hook: Box::new(|_, _| Ok(())),
        }
    }
}

pub(crate) const STOPPED: &str = "it was stopped";
const CHANGED: &str = "its files have just changed; try again";
pub(crate) const CHANGED_ELSEWHERE: &str = "it was changed by another app";
pub(crate) const NOT_REJECTED: &str = "it is not rejected any more";
const INTERNAL: &str = "this app made an internal error";

/// The name of a file or folder, for a message.
pub(crate) fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

pub(crate) fn is_copy(work: Work) -> bool {
    matches!(work, Work::Copy | Work::CopyThenRemove)
}
