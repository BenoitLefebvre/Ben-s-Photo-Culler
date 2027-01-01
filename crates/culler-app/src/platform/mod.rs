//! What differs between operating systems.

use std::path::PathBuf;

use eframe::egui::{Modifiers, Pos2};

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

/// How a drag out of the window ended.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragResult {
    /// Somebody took the files, which may have been our own window.
    pub was_dropped: bool,
    /// Where the button was let go, in the window and in points of the system. By
    /// now the pointer can be elsewhere.
    pub at: Option<Pos2>,
    /// The keys that were held then.
    pub keys: Modifiers,
}

pub(crate) mod file;

#[cfg(not(target_os = "macos"))]
mod desktop;
#[cfg(all(unix, not(target_os = "macos")))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(all(unix, not(target_os = "macos")))]
use linux as system;
#[cfg(windows)]
use windows as system;

#[cfg(target_os = "macos")]
pub use macos::{
    apps_for, ask_at_end, child_processes, choose_app, choose_folder, end_drag_input, fetch,
    folders, for_display, icon, is_left_out, is_package, is_plain_folder, memory_of, modifiers,
    name_app, open_in, open_page, pointer, prepare_window, show_in_finder, start_drag,
    tag_display_p3, take_notice, title_bar, trash, volumes,
};

#[cfg(not(target_os = "macos"))]
pub use desktop::{
    child_processes, choose_folder, end_drag_input, fetch, for_display, icon, is_package,
    memory_of, modifiers, name_app, pointer, prepare_window, start_drag, tag_display_p3,
    take_notice, title_bar,
};
#[cfg(not(target_os = "macos"))]
pub use system::{
    apps_for, ask_at_end, choose_app, folders, is_left_out, is_plain_folder, open_in, open_page,
    show_in_finder, trash, volumes,
};
