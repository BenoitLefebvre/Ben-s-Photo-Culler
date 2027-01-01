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

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub use macos::{end_drag_input, modifiers, start_drag};
#[cfg(not(target_os = "macos"))]
pub use other::{end_drag_input, modifiers, start_drag};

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
pub use macos::{
    ask_at_end, choose_folder, folders, icon, is_left_out, is_package, is_plain_folder, name_app,
    pointer, prepare_window, tag_display_p3, title_bar, volumes,
};
#[cfg(target_os = "macos")]
pub use macos::{child_processes, fetch, memory_of, open_page};
#[cfg(not(target_os = "macos"))]
pub use other::{child_processes, fetch, memory_of, open_page};

#[cfg(not(target_os = "macos"))]
pub use other::{
    ask_at_end, choose_folder, folders, icon, is_left_out, is_package, is_plain_folder, name_app,
    pointer, prepare_window, tag_display_p3, title_bar, volumes,
};

#[cfg(not(target_os = "macos"))]
mod other {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use eframe::egui::{ColorImage, Modifiers, Pos2, RawInput};

    use super::{App, DragResult, Folders};
    use crate::icons::IconSize;
    use crate::tree::{Chosen, Root};
    use crate::unsaved::{Answer, Question};
    use crate::update::Answered;

    pub fn folders() -> Option<Folders> {
        let home = std::env::home_dir()?;
        Some(Folders {
            pictures: home.join("Pictures"),
            config: home.join(".config"),
            home,
        })
    }

    pub fn name_app(_: &str) {}

    pub fn ask_at_end(_: &Question) -> Answer {
        Answer::Nothing
    }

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

    pub fn start_drag(
        _: &eframe::Frame,
        _: &[PathBuf],
        _: &str,
        _: Box<dyn FnOnce(DragResult)>,
    ) -> bool {
        false
    }

    pub fn modifiers() -> Modifiers {
        Modifiers::NONE
    }

    pub fn end_drag_input(_: &mut RawInput) {}

    pub fn title_bar(_: &eframe::Frame) -> Option<crate::title_bar::TitleBar> {
        None
    }

    pub fn icon(_: &Path, _: IconSize) -> Option<ColorImage> {
        None
    }

    pub fn pointer(_: &eframe::Frame) -> Option<Pos2> {
        None
    }

    pub fn fetch(_: &str, _: usize, answered: Answered) {
        answered(None);
    }

    pub fn open_page(_: &str) {}

    pub fn child_processes() -> Vec<u32> {
        Vec::new()
    }

    pub fn memory_of(_: u32) -> Option<u64> {
        None
    }
}
