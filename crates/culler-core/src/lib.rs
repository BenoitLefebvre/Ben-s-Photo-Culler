//! Culling logic: photos, folders and selection. No I/O libraries, no UI.

#![forbid(unsafe_code)]

mod clocks;
mod exposure;
pub mod files;
mod filter;
mod kind;
mod photo;
mod progress;
mod rename;
mod scan;
mod search;
mod selection;
mod stack;
mod undo;
mod view;

pub use clocks::{ClockStep, Clocks, Correction, Mismatch, Reading, match_clock};
pub use exposure::{Aperture, Focal, Shutter};
pub use filter::{
    ColorMode, Facts, Filter, Name, Options, ReadFacts, Section, Sharpness, Sidecar, Tally, Value,
};
pub use kind::{FileKind, kind_of};
pub use photo::{Photo, PhotoId, SharedSidecar, SidecarPath};
pub use progress::{NextUnreviewed, Progress, is_reviewed, next_unreviewed, progress};
pub use rename::{
    DATE_FORMATS, PatternError, RenameBatch, RenameNotice, RenamePattern, RenamePhoto,
    RenameProblem, RenameValues, RenamedFile, RenamedPhoto, TIME_FORMATS, Variable, add_companions,
    camera_part, plan_names,
};
pub use scan::{
    LARGEST_SIDECAR, composed_path, decomposed_path, file_name_key, resolve_sidecar, scan,
    sort_folders, subfolders,
};
pub use search::{NameIndex, NameMatches, copied_names};
pub use selection::{Selection, step};
pub use stack::{CameraKey, Shot, Stack, StackId, Stacks};
pub use undo::{Edit, Entry, Item, Step, UndoStack, Values};
pub use view::{Sort, SortKey, Taken, visible};
