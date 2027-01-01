//! The parts that only macOS has.
#![allow(unsafe_code)]

#[allow(dead_code, reason = "for the work on files, which is still to come")]
mod apps;
mod ask;
#[allow(dead_code, reason = "for the work on files, which is still to come")]
mod chooser;
mod drag;
mod fetch;
mod title_bar;
mod trash;

use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::CreationContext;
use eframe::egui::{self, ColorImage, Pos2, ViewportCommand, ViewportId, pos2};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, NSObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSGraphicsContext, NSMenu, NSView, NSWorkspace};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, kCGColorSpaceDisplayP3,
};
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSArray, NSFileManager, NSNumber, NSPoint,
    NSProcessInfo, NSRect, NSSize, NSString, NSURL, NSURLIsHiddenKey, NSURLIsPackageKey,
    NSURLResourceKey, NSVolumeEnumerationOptions,
};
use objc2_quartz_core::{CALayer, CAMetalLayer};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::Folders;
use crate::icons::IconSize;
use crate::quit::calls_off;
use crate::tree::Root;

pub use apps::{apps_for, open_in, open_page, show_in_finder};
pub use ask::ask_at_end;
pub use chooser::{choose_app, choose_folder};
pub use drag::{end_drag_input, modifiers, start_drag};
pub use fetch::fetch;
pub use title_bar::title_bar;
pub use trash::trash;

/// `None` if the home folder is not known.
pub fn folders() -> Option<Folders> {
    let home = std::env::home_dir()?;
    Some(Folders {
        pictures: home.join("Pictures"),
        config: home.join("Library/Application Support"),
        home,
    })
}

/// Gives the app the name that its menu and its "About" window show, which is
/// otherwise that of the program file. To be called before the window opens.
pub fn name_app(name: &str) {
    NSProcessInfo::processInfo().setProcessName(&NSString::from_str(name));
}

/// To be called once, when the window has been made. `is_unsaved` says whether
/// something would be lost if the app ended now. `is_logout` is set before the
/// window is asked to close because the user logs out or shuts the Mac down.
///
/// macOS ends an app in two ways that the window is not asked about: with "Quit"
/// in the menu, and with the event that the Dock, a logout and other programs
/// send. Here both ask the window to close, so that it can save first.
pub fn prepare_window(
    cc: &CreationContext<'_>,
    is_unsaved: Arc<AtomicBool>,
    is_handing_over: Arc<AtomicBool>,
    is_logout: Arc<AtomicBool>,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    title_bar::prepare(cc);
    let ctx = cc.egui_ctx.clone();
    let quitting = Quitting {
        ctx,
        is_unsaved,
        is_handing_over,
        is_logout,
    };
    let handler = QuitHandler::new(mtm, quitting);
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
/// Where a quit event says why it was sent. Only macOS does, when it ends all apps.
const QUIT_REASON: u32 = u32::from_be_bytes(*b"why?");
/// Where a reply says what went wrong, and what it says if the user objects.
const ERROR_NUMBER: u32 = u32::from_be_bytes(*b"errn");
const USER_CANCELED: i32 = -128;
/// What there is in place of a reply if nobody waits for one.
const NO_REPLY: u32 = u32::from_be_bytes(*b"null");

struct Quitting {
    ctx: egui::Context,
    is_unsaved: Arc<AtomicBool>,
    is_handing_over: Arc<AtomicBool>,
    is_logout: Arc<AtomicBool>,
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
        fn handle_quit(&self, event: &NSAppleEventDescriptor, reply: &NSAppleEventDescriptor) {
            let quitting = self.ivars();
            let is_unsaved = quitting.is_unsaved.load(Ordering::SeqCst);
            let is_handing_over = quitting.is_handing_over.load(Ordering::SeqCst);
            let is_logout = is_logout(event);
            let calls_off = calls_off(is_unsaved, is_handing_over, is_logout);
            if calls_off && reply.descriptorType() != NO_REPLY {
                let canceled = NSAppleEventDescriptor::descriptorWithInt32(USER_CANCELED);
                reply.setParamDescriptor_forKeyword(&canceled, ERROR_NUMBER);
            }
            if is_logout {
                quitting.is_logout.store(true, Ordering::SeqCst);
            }
            quitting.ask_window();
        }
    }
);

/// Whether macOS ends all apps, and not somebody this one.
fn is_logout(event: &NSAppleEventDescriptor) -> bool {
    let reason = event.attributeDescriptorForKeyword(QUIT_REASON);
    reason
        .or_else(|| event.paramDescriptorForKeyword(QUIT_REASON))
        .is_some()
}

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

/// The colors of a photo stay as they are: macOS makes those of the display
/// of them, see `tag_display_p3`.
pub fn for_display(_: &mut ColorImage) {}

/// The Mac always has its windows for choosing.
pub fn take_notice() -> Option<String> {
    None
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

/// What a message calls `file`.
#[allow(dead_code, reason = "for the work on files, which is still to come")]
fn file_name(file: &Path) -> String {
    let name = file.file_name().unwrap_or(file.as_os_str());
    name.to_string_lossy().into_owned()
}

/// Whether `folder` is one that the Finder does not show as a folder: it is
/// hidden, or a package such as an app or a photo library. Not for the window's
/// thread, as this reads the disk.
pub fn is_left_out(folder: &Path) -> bool {
    // SAFETY: constants of the system, valid as long as the app runs.
    let keys = unsafe { [NSURLIsHiddenKey, NSURLIsPackageKey] };
    is_any(folder, &keys)
}

/// Whether the Finder shows `folder` as a single file. Not for the window's
/// thread.
pub fn is_package(folder: &Path) -> bool {
    // SAFETY: as above.
    let keys = unsafe { [NSURLIsPackageKey] };
    is_any(folder, &keys)
}

/// Whether `folder` is no link, and on the same drive as the folder it is in.
/// Reads the disk.
pub fn is_plain_folder(folder: &Path) -> bool {
    let place = folder
        .parent()
        .and_then(|place| std::fs::metadata(place).ok());
    let found = std::fs::symlink_metadata(folder).ok();
    found
        .zip(place)
        .is_some_and(|(found, place)| found.is_dir() && found.dev() == place.dev())
}

fn is_any(folder: &Path, keys: &[&NSURLResourceKey]) -> bool {
    autoreleasepool(|_| {
        let path = NSString::from_str(&folder.to_string_lossy());
        let url = NSURL::fileURLWithPath_isDirectory(&path, true);
        // Without an answer, it is better to show it.
        let Ok(values) = url.resourceValuesForKeys_error(&NSArray::from_slice(keys)) else {
            return false;
        };
        let values = values.allValues();
        let mut values = values.iter();
        values.any(|value| {
            let number = value.downcast_ref::<NSNumber>();
            number.is_some_and(NSNumber::boolValue)
        })
    })
}

/// The icon that the Finder shows for `folder`, in Display P3. Not for the
/// window's thread: the drive may have to answer first.
///
/// Apple's documentation allows `iconForFile:` on any thread, and to draw an
/// image on another thread than the main one, in a context of its own.
pub fn icon(folder: &Path, size: IconSize) -> Option<ColorImage> {
    // For a folder that is gone, there would be the icon of a document.
    if !folder.is_dir() {
        return None;
    }
    autoreleasepool(|_| {
        let path = NSString::from_str(&folder.to_string_lossy());
        let icon = NSWorkspace::sharedWorkspace().iconForFile(&path);
        let side = size.pixels as usize;
        let mut pixels = vec![0u8; side * side * 4];
        // SAFETY: a constant of the system, valid as long as the app runs.
        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceDisplayP3 }))?;
        // SAFETY: `pixels` has room for `side` rows of 4 bytes per pixel, and is
        // neither moved nor read before the context is gone.
        let context = unsafe {
            CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                side,
                side,
                8,
                side * 4,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0,
            )
        }?;
        // In points, so that the drawing made for this scale is chosen.
        let scale = f64::from(size.scale);
        CGContext::scale_ctm(Some(&context), scale, scale);
        let points = f64::from(size.pixels) / scale;
        let area = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(points, points));
        let graphics = NSGraphicsContext::graphicsContextWithCGContext_flipped(&context, false);
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&graphics));
        icon.drawInRect(area);
        graphics.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        drop((graphics, context));
        Some(ColorImage::from_rgba_premultiplied([side, side], &pixels))
    })
}

/// Where the pointer is in the window, in points of the system. While something
/// is dragged in from another app, the window is not told.
pub fn pointer(frame: &eframe::Frame) -> Option<Pos2> {
    let view = view(frame)?;
    let at = view.window()?.mouseLocationOutsideOfEventStream();
    Some(in_view(&view, at))
}

/// A point of the window of `view`, from the top left of `view`.
fn in_view(view: &NSView, at: NSPoint) -> Pos2 {
    let at = view.convertPoint_fromView(at, None);
    let y = if view.isFlipped() {
        at.y
    } else {
        view.bounds().size.height - at.y
    };
    pos2(at.x as f32, y as f32)
}

/// The processes that this one has started and that still run.
pub fn child_processes() -> Vec<u32> {
    let mut children = [0_i32; 256];
    let size = size_of_val(&children) as i32;
    // SAFETY: the system writes no more than `size` bytes, which `children` has.
    let count = unsafe {
        let own = libc::getpid();
        libc::proc_listchildpids(own, children.as_mut_ptr().cast(), size)
    };
    let count = usize::try_from(count).unwrap_or(0).min(children.len());
    let found = children[..count].iter();
    found.filter_map(|&id| u32::try_from(id).ok()).collect()
}

/// The bytes of memory that a process of this user takes up, as the Activity
/// Monitor shows them. `None` if it has ended.
pub fn memory_of(process: u32) -> Option<u64> {
    let process = i32::try_from(process).ok()?;
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: this flavor writes one `rusage_info_v2`. All zeros are a valid
    // one, so it can be read whatever the system wrote.
    let (result, usage) = unsafe {
        let place = usage.as_mut_ptr().cast();
        let result = libc::proc_pid_rusage(process, libc::RUSAGE_INFO_V2, place);
        (result, usage.assume_init())
    };
    (result == 0).then_some(usage.ri_phys_footprint)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use objc2_foundation::NSAppleEventDescriptor;

    use crate::icons::IconSize;

    #[test]
    fn a_logout_is_told_from_quitting_in_the_dock() {
        let event = NSAppleEventDescriptor::appleEventWithEventClass_eventID_targetDescriptor_returnID_transactionID(
            super::CORE_EVENT,
            super::QUIT_EVENT,
            None,
            -1,
            0,
        );
        assert!(!super::is_logout(&event));
        let reason = u32::from_be_bytes(*b"rlgo");
        let reason = NSAppleEventDescriptor::descriptorWithTypeCode(reason);
        event.setAttributeDescriptor_forKeyword(&reason, super::QUIT_REASON);
        assert!(super::is_logout(&event));
    }

    #[test]
    fn hidden_folders_and_packages_are_left_out() {
        let folder = tempfile::tempdir().unwrap();
        let make = |name: &str| {
            let path = folder.path().join(name);
            fs::create_dir(&path).unwrap();
            path
        };
        assert!(!super::is_left_out(&make("Été d'or")));
        assert!(!super::is_left_out(&make("2026.01.02")));
        for name in ["Editor.app", "Mine.photoslibrary"] {
            let package = make(name);
            assert!(super::is_left_out(&package), "{name}");
            assert!(super::is_package(&package), "{name}");
        }
        let hidden = make("hidden");
        let mut chflags = std::process::Command::new("/usr/bin/chflags");
        assert!(
            chflags
                .arg("hidden")
                .arg(&hidden)
                .status()
                .unwrap()
                .success()
        );
        assert!(super::is_left_out(&hidden));
        assert!(!super::is_package(&hidden));
        assert!(!super::is_left_out(&folder.path().join("gone")));
    }

    #[test]
    fn a_folder_is_told_from_a_drive_or_a_link() {
        let place = tempfile::tempdir().unwrap();
        let folder = place.path().join("a");
        assert!(!super::is_plain_folder(&folder));
        fs::create_dir(&folder).unwrap();
        assert!(super::is_plain_folder(&folder));
        let link = place.path().join("link");
        std::os::unix::fs::symlink(&folder, &link).unwrap();
        assert!(!super::is_plain_folder(&link));
        assert!(!super::is_plain_folder(Path::new("/dev")));
    }

    #[test]
    fn folders_have_an_icon_in_every_size() {
        let folder = tempfile::tempdir().unwrap();
        for (pixels, scale) in [(16, 1), (32, 2), (32, 1), (192, 2), (512, 2)] {
            let size = IconSize { pixels, scale };
            // As the app does it, on another thread.
            let path = folder.path().to_owned();
            let icon = std::thread::spawn(move || super::icon(&path, size));
            let icon = icon.join().unwrap().unwrap();
            let side = pixels as usize;
            assert_eq!(icon.resolution(), [side; 2]);
            let at = |x: usize, y: usize| icon.pixels()[y * side + x];
            assert_eq!(at(0, 0).a(), 0, "around it, nothing is drawn");
            let middle = at(side / 2, side / 2);
            assert_eq!(middle.a(), 255);
            assert!(middle.b() > middle.r(), "folders are blue: {middle:?}");
        }
        let size = IconSize {
            pixels: 16,
            scale: 1,
        };
        assert!(super::icon(&folder.path().join("gone"), size).is_none());
    }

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

    #[test]
    fn the_memory_of_this_process_and_its_children_is_known() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("60")
            .spawn()
            .unwrap();
        assert!(super::child_processes().contains(&child.id()));
        assert!(super::memory_of(child.id()).is_some_and(|bytes| bytes > 0));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!super::child_processes().contains(&child.id()));
        assert_eq!(super::memory_of(child.id()), None);

        const MORE: usize = 300_000_000;
        let own = || super::memory_of(std::process::id()).unwrap();
        let before = own();
        let block = std::hint::black_box(vec![1_u8; MORE]);
        assert!(own() > before + MORE as u64 / 2);
        drop(block);
    }
}
