//! What differs between operating systems.

use std::path::PathBuf;

/// The usual folders of a user.
pub struct Folders {
    pub home: PathBuf,
    pub pictures: PathBuf,
    /// For the settings of all apps.
    pub config: PathBuf,
}

/// An app that opens photos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub path: PathBuf,
    pub name: String,
}

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
#[allow(
    unused_imports,
    reason = "for the work on files, which is still to come"
)]
pub use macos::{apps_for, choose_app, open_in, show_in_finder, trash};
#[cfg(not(target_os = "macos"))]
#[allow(
    unused_imports,
    reason = "for the work on files, which is still to come"
)]
pub use other::{apps_for, choose_app, open_in, show_in_finder, trash};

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

    use super::{App, Folders};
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

    pub fn prepare_window(
        _: &eframe::CreationContext<'_>,
        _: Arc<AtomicBool>,
        _: Arc<AtomicBool>,
        _: Arc<AtomicBool>,
    ) {
    }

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

    pub fn choose_folder(_: &Path, _: &str, chosen: Chosen) {
        chosen(None);
    }

    pub fn choose_app(chosen: Chosen) {
        chosen(None);
    }

    pub fn trash(_: &Path) -> Result<PathBuf, String> {
        Err("This system has no Trash that the app can use.".into())
    }

    pub fn apps_for(_: &[PathBuf]) -> Vec<App> {
        Vec::new()
    }

    pub fn open_in(
        _: &Path,
        _: &[PathBuf],
        _: &dyn Fn() -> bool,
        done: Box<dyn Fn(Option<String>) + Send>,
    ) {
        done(Some("The app cannot do this on this system.".into()));
    }

    pub fn show_in_finder(_: &[PathBuf], _: &dyn Fn() -> bool) {}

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
