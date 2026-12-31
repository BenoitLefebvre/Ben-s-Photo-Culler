//! What differs between operating systems.

use std::path::PathBuf;

/// The usual folders of a user.
pub struct Folders {
    pub home: PathBuf,
    pub pictures: PathBuf,
    /// For the settings of all apps.
    pub config: PathBuf,
}

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub use macos::{child_processes, memory_of};
#[cfg(target_os = "macos")]
pub use macos::{
    choose_folder, folders, icon, is_left_out, is_package, is_plain_folder, name_app, pointer,
    prepare_window, tag_display_p3, volumes,
};
#[cfg(not(target_os = "macos"))]
pub use other::{child_processes, memory_of};

#[cfg(not(target_os = "macos"))]
pub use other::{
    choose_folder, folders, icon, is_left_out, is_package, is_plain_folder, name_app, pointer,
    prepare_window, tag_display_p3, volumes,
};

#[cfg(not(target_os = "macos"))]
mod other {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use eframe::egui::{ColorImage, Pos2};

    use super::Folders;
    use crate::icons::IconSize;
    use crate::tree::{Chosen, Root};

    pub fn folders() -> Option<Folders> {
        let home = std::env::home_dir()?;
        Some(Folders {
            pictures: home.join("Pictures"),
            config: home.join(".config"),
            home,
        })
    }

    pub fn name_app(_: &str) {}

    pub fn prepare_window(_: &eframe::CreationContext<'_>, _: Arc<AtomicBool>) {}

    pub fn tag_display_p3(_: &eframe::Frame) {}

    pub fn volumes() -> Vec<Root> {
        Vec::new()
    }

    pub fn is_left_out(_: &Path) -> bool {
        false
    }

    pub fn is_package(_: &Path) -> bool {
        false
    }

    pub fn is_plain_folder(_: &Path) -> bool {
        false
    }

    pub fn choose_folder(_: PathBuf, chosen: Chosen) {
        chosen(None);
    }

    pub fn icon(_: &Path, _: IconSize) -> Option<ColorImage> {
        None
    }

    pub fn pointer(_: &eframe::Frame) -> Option<Pos2> {
        None
    }

    pub fn child_processes() -> Vec<u32> {
        Vec::new()
    }

    pub fn memory_of(_: u32) -> Option<u64> {
        None
    }
}
