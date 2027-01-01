//! The title bar of the window, which is see-through and lies over our own.

use std::ffi::CString;

use objc2::encode::Encode;
use objc2::runtime::{AnyObject, Bool, Imp, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, ffi, sel};
use objc2_app_kit::{
    NSApplication, NSToolbar, NSView, NSWindow, NSWindowButton, NSWindowStyleMask,
    NSWindowToolbarStyle,
};
use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize, NSUserDefaults, ns_string};
use raw_window_handle::HasWindowHandle;

use super::view;
use crate::title_bar::{DoubleClick, HEIGHT, TitleBar};

/// To be called once. An empty toolbar makes macOS reserve a title bar as high as
/// ours, with its three buttons in the middle.
pub fn prepare(window: &impl HasWindowHandle) {
    let Some(view) = view(window) else {
        return;
    };
    keep_presses(&view);
    if let Some(window) = view.window() {
        let toolbar = NSToolbar::init(NSToolbar::alloc(view.mtm()));
        // Or a right click on it offers a menu. macOS 14 does not know this yet.
        if toolbar.respondsToSelector(sel!(setAllowsDisplayModeCustomization:)) {
            toolbar.setAllowsDisplayModeCustomization(false);
        }
        window.setToolbarStyle(NSWindowToolbarStyle::Unified);
        window.setToolbar(Some(&toolbar));
    }
}

/// Lets only our own bar move the window. Otherwise macOS does it too, for a press
/// anywhere at the top, also on a button.
fn keep_presses(view: &NSView) {
    extern "C-unwind" fn no(_: &AnyObject, _: Sel) -> Bool {
        Bool::NO
    }
    let types = CString::new(format!("{}@:", Bool::ENCODING)).expect("no zero byte");
    // SAFETY: `no` has the signature of this method, which `types` says too, and
    // the class is that of an object that exists. If it had the method itself,
    // nothing would change.
    unsafe {
        let class = ffi::object_getClass(std::ptr::from_ref(view).cast());
        let no: extern "C-unwind" fn(&AnyObject, Sel) -> Bool = no;
        let no: Imp = std::mem::transmute(no);
        ffi::class_addMethod(
            class.cast_mut(),
            sel!(mouseDownCanMoveWindow),
            no,
            types.as_ptr(),
        );
    }
}

/// `None` if there is no window.
pub fn title_bar(frame: &eframe::Frame) -> Option<TitleBar> {
    let mtm = MainThreadMarker::new()?;
    let window = view(frame)?.window()?;
    let is_full = window.styleMask().contains(NSWindowStyleMask::FullScreen);
    // In full screen it would come down over our bar.
    if let Some(toolbar) = window.toolbar()
        && toolbar.isVisible() == is_full
    {
        toolbar.setVisible(!is_full);
    }
    Some(TitleBar {
        height: HEIGHT,
        buttons_end: match is_full {
            true => 0.0,
            false => buttons_end(&window),
        },
        covers: match is_full {
            true => plain_height(mtm) + menu_over(&window, mtm),
            false => 0.0,
        },
        is_full_screen: is_full,
        is_zoomed: window.isZoomed(),
        double_click: double_click(),
    })
}

/// How high the system makes one without a toolbar, as in full screen.
fn plain_height(mtm: MainThreadMarker) -> f32 {
    let content = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 400.0));
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Resizable;
    let whole = NSWindow::frameRectForContentRect_styleMask(content, style, mtm);
    (whole.size.height - content.size.height) as f32
}

fn buttons_end(window: &NSWindow) -> f32 {
    let Some(last) = window.standardWindowButton(NSWindowButton::ZoomButton) else {
        return 0.0;
    };
    let place = last.convertRect_toView(last.bounds(), None);
    let end = (place.origin.x + place.size.width) as f32;
    // In some languages they are at the right.
    if end > 200.0 { 0.0 } else { end }
}

/// How much of the window the menu bar hides when it comes. None beside a
/// camera, where the window begins below it.
fn menu_over(window: &NSWindow, mtm: MainThreadMarker) -> f32 {
    let menu = NSApplication::sharedApplication(mtm).mainMenu();
    let (Some(menu), Some(screen)) = (menu, window.screen()) else {
        return 0.0;
    };
    let top = |rect: NSRect| rect.origin.y + rect.size.height;
    let below_menu = top(screen.frame()) - menu.menuBarHeight();
    (top(window.frame()) - below_menu).max(0.0) as f32
}

fn double_click() -> DoubleClick {
    let settings = NSUserDefaults::standardUserDefaults();
    let action = settings.stringForKey(ns_string!("AppleActionOnDoubleClick"));
    match action.map(|action| action.to_string()).as_deref() {
        Some("Minimize") => DoubleClick::Minimize,
        Some("None") => DoubleClick::Nothing,
        _ => DoubleClick::Zoom,
    }
}
