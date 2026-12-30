//! Culling logic: photos, folders and selection. No I/O libraries, no UI.

#![forbid(unsafe_code)]

mod kind;
mod photo;
mod scan;

pub use kind::{FileKind, kind_of};
pub use photo::{Photo, PhotoId, SidecarPath};
pub use scan::{resolve_sidecar, scan, subfolders};
