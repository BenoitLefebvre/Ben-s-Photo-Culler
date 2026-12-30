//! The parts that only macOS has.
#![allow(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::CreationContext;
use eframe::egui::{self, ViewportCommand, ViewportId};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, NSObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSMenu, NSView};
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceDisplayP3};
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSFileManager, NSProcessInfo, NSString,
    NSVolumeEnumerationOptions,
};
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

/// Gives the app the name that its menu and its "About" window show, which is
/// otherwise that of the program file. To be called before the window opens.
pub fn name_app(name: &str) {
    NSProcessInfo::processInfo().setProcessName(&NSString::from_str(name));
}

/// To be called once, when the window has been made. `is_unsaved` says whether
/// something would be lost if the app ended now.
///
/// macOS ends an app in two ways that the window is not asked about: with "Quit"
/// in the menu, and with the event that the Dock, a logout and other programs
/// send. Here both ask the window to close, so that it can save first.
pub fn prepare_window(cc: &CreationContext<'_>, is_unsaved: Arc<AtomicBool>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let ctx = cc.egui_ctx.clone();
    let handler = QuitHandler::new(mtm, Quitting { ctx, is_unsaved });
    if let Some(menu) = NSApplication::sharedApplication(mtm).mainMenu() {
        redirect_quit(&menu, &handler);
    }
    // SAFETY: the handler has this method, with the two arguments that a
    // handler gets, and it is never freed. By now, the application has started
    // and set the handler that this one replaces.
    unsafe {
        NSAppleEventManager::sharedAppleEventManager()
            .setEventHandler_andSelector_forEventClass_andEventID(
                &handler,
                sel!(handleQuit:reply:),
                CORE_EVENT,
                QUIT_EVENT,
            );
    }
    // The menu and the event manager do not keep it alive.
    std::mem::forget(handler);
}

const CORE_EVENT: u32 = u32::from_be_bytes(*b"aevt");
const QUIT_EVENT: u32 = u32::from_be_bytes(*b"quit");
/// Where a reply says what went wrong, and what it says if the user objects.
const ERROR_NUMBER: u32 = u32::from_be_bytes(*b"errn");
const USER_CANCELED: i32 = -128;
/// What there is in place of a reply if nobody waits for one.
const NO_REPLY: u32 = u32::from_be_bytes(*b"null");

struct Quitting {
    ctx: egui::Context,
    is_unsaved: Arc<AtomicBool>,
}

impl Quitting {
    fn ask_window(&self) {
        let window = ViewportId::ROOT;
        self.ctx
            .send_viewport_cmd_to(window, ViewportCommand::Close);
    }
}

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Quitting]
    struct QuitHandler;

    impl QuitHandler {
        /// What the menu does.
        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            self.ivars().ask_window();
        }

        /// If something is not saved yet, the reply calls off a logout. The
        /// window then says what it waits for, and closes when it is done.
        #[unsafe(method(handleQuit:reply:))]
        fn handle_quit(&self, _event: &NSAppleEventDescriptor, reply: &NSAppleEventDescriptor) {
            let is_unsaved = self.ivars().is_unsaved.load(Ordering::SeqCst);
            if is_unsaved && reply.descriptorType() != NO_REPLY {
                let canceled = NSAppleEventDescriptor::descriptorWithInt32(USER_CANCELED);
                reply.setParamDescriptor_forKeyword(&canceled, ERROR_NUMBER);
            }
            self.ivars().ask_window();
        }
    }
);

impl QuitHandler {
    fn new(mtm: MainThreadMarker, quitting: Quitting) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(quitting);
        // SAFETY: the signature of `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }
}

fn redirect_quit(menu: &NSMenu, handler: &QuitHandler) {
    for item in menu.itemArray() {
        if item.action() == Some(sel!(terminate:)) {
            // SAFETY: the handler has this method, with the one argument that
            // actions have, and it is never freed.
            unsafe {
                item.setTarget(Some(handler));
                item.setAction(Some(sel!(quit:)));
            }
        }
        if let Some(submenu) = item.submenu() {
            redirect_quit(&submenu, handler);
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
    fn the_app_can_be_named() {
        super::name_app(crate::app::TITLE);
        let name = super::NSProcessInfo::processInfo().processName();
        assert_eq!(name.to_string(), "Ben's Photo Culler");
    }

    #[test]
    fn the_startup_disk_is_a_volume() {
        let volumes = super::volumes();
        let root = volumes.iter().find(|root| root.path == Path::new("/"));
        assert!(root.is_some_and(|root| !root.name.is_empty() && root.name != "/"));
    }
}
