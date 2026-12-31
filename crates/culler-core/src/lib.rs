//! Culling logic: photos, folders and selection. No I/O libraries, no UI.

#![forbid(unsafe_code)]

pub mod files;
mod kind;
mod photo;
mod scan;
mod selection;
mod undo;
mod view;

pub use kind::{FileKind, kind_of};
pub use photo::{Photo, PhotoId, SharedSidecar, SidecarPath};
pub use scan::{file_name_key, resolve_sidecar, scan, subfolders};
pub use selection::{Selection, step};
pub use undo::{Edit, Item, Step, UndoStack, Values};
pub use view::{Filter, RatingFilter, RejectFilter, Sort, SortKey, visible};
