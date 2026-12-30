//! What differs between operating systems.

use std::path::PathBuf;

/// The usual folders of a user.
pub struct Folders {
    pub home: PathBuf,
    pub pictures: PathBuf,
    /// For the settings of all apps.
    pub config: PathBuf,
    /// For what all apps can make again.
    pub cache: PathBuf,
}

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub use macos::{folders, name_app, prepare_window, tag_display_p3, volumes};

#[cfg(not(target_os = "macos"))]
pub use other::{folders, name_app, prepare_window, tag_display_p3, volumes};

#[cfg(not(target_os = "macos"))]
mod other {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use super::Folders;
    use crate::tree::Root;

    pub fn folders() -> Option<Folders> {
        let home = std::env::home_dir()?;
        Some(Folders {
            pictures: home.join("Pictures"),
            config: home.join(".config"),
            cache: home.join(".cache"),
            home,
        })
    }

    pub fn name_app(_: &str) {}

    pub fn prepare_window(_: &eframe::CreationContext<'_>, _: Arc<AtomicBool>) {}

    pub fn tag_display_p3(_: &eframe::Frame) {}

    pub fn volumes() -> Vec<Root> {
        Vec::new()
    }
}
