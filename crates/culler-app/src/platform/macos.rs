//! The parts that only macOS has.
#![allow(unsafe_code)]

use eframe::CreationContext;
use objc2::rc::{Retained, autoreleasepool};
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{NSApplication, NSMenu, NSView, NSWindow};
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceDisplayP3};
use objc2_foundation::{NSFileManager, NSVolumeEnumerationOptions};
use objc2_quartz_core::{CALayer, CAMetalLayer};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::Folders;
use crate::tree::Root;

/// `None` if the home folder is not known.
pub fn folders() -> Option<Folders> {
    let home = std::env::home_dir()?;
    Some(Folders {
        pictures: home.join("Pictures"),
        config: home.join("Library/Application Support"),
        cache: home.join("Library/Caches"),
        home,
    })
}

/// To be called once, when the window has been made.
///
/// "Quit" in the menu ends the app at once, without asking the window. Here it
/// closes the window instead, so that ratings can be saved first.
pub fn prepare_window(cc: &CreationContext<'_>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let window = view(cc).and_then(|view| view.window());
    let menu = NSApplication::sharedApplication(mtm).mainMenu();
    if let (Some(window), Some(menu)) = (window, menu) {
        redirect_quit(&menu, &window);
    }
}

fn redirect_quit(menu: &NSMenu, window: &NSWindow) {
    for item in menu.itemArray() {
        if item.action() == Some(sel!(terminate:)) {
            // SAFETY: `performClose:` is an action of NSWindow, with the one
            // argument that actions have. The item does not keep its target
            // alive, but the window lives until the app ends.
            unsafe {
                item.setTarget(Some(window));
                item.setAction(Some(sel!(performClose:)));
            }
        }
        if let Some(submenu) = item.submenu() {
            redirect_quit(&submenu, window);
        }
    }
}

/// Says that the colors in the window are Display P3, so that macOS converts
/// them to those of the display. To be called in every frame, because wgpu says
/// sRGB again whenever the window changes its size.
pub fn tag_display_p3(frame: &eframe::Frame) {
    let Some(layer) = view(frame).and_then(|view| view.layer()) else {
        return;
    };
    let Some(layer) = metal_layer(layer) else {
        return;
    };
    // SAFETY: a constant of the system, valid as long as the app runs.
    let name = unsafe { kCGColorSpaceDisplayP3 };
    let current = CGColorSpace::name(layer.colorspace().as_deref());
    if current.is_none_or(|current| *current != *name) {
        layer.setColorspace(CGColorSpace::with_name(Some(name)).as_deref());
    }
}

/// `layer` or the one inside it that wgpu draws on.
fn metal_layer(layer: Retained<CALayer>) -> Option<Retained<CAMetalLayer>> {
    let layer = match layer.downcast::<CAMetalLayer>() {
        Ok(layer) => return Some(layer),
        Err(layer) => layer,
    };
    // SAFETY: on the window's thread, and nothing changes the list meanwhile.
    let inside = unsafe { layer.sublayers() }?;
    inside.into_iter().find_map(metal_layer)
}

fn view(window: &impl HasWindowHandle) -> Option<Retained<NSView>> {
    MainThreadMarker::new()?;
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: the handle is that of a view that exists as long as `handle` is
    // borrowed, and this is the main thread.
    unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }
}

/// The volumes that the Finder shows. Not for the window's thread: a drive that
/// is asleep may have to answer first.
pub fn volumes() -> Vec<Root> {
    autoreleasepool(|_| {
        let files = NSFileManager::defaultManager();
        let options = NSVolumeEnumerationOptions::SkipHiddenVolumes;
        let urls = files.mountedVolumeURLsIncludingResourceValuesForKeys_options(None, options);
        let paths = urls.into_iter().flatten().filter_map(|url| url.path());
        paths
            .map(|path| Root {
                name: files.displayNameAtPath(&path).to_string(),
                path: path.to_string().into(),
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn the_startup_disk_is_a_volume() {
        let volumes = super::volumes();
        let root = volumes.iter().find(|root| root.path == Path::new("/"));
        assert!(root.is_some_and(|root| !root.name.is_empty() && root.name != "/"));
    }
}
