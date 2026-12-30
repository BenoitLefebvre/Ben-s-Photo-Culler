//! What differs between operating systems.

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub use macos::{prepare_window, tag_display_p3, volumes};

#[cfg(not(target_os = "macos"))]
pub use other::{prepare_window, tag_display_p3, volumes};

#[cfg(not(target_os = "macos"))]
mod other {
    use crate::tree::Root;

    pub fn prepare_window(_: &eframe::CreationContext<'_>) {}

    pub fn tag_display_p3(_: &eframe::Frame) {}

    pub fn volumes() -> Vec<Root> {
        Vec::new()
    }
}
