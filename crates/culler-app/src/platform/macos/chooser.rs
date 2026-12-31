//! The panels in which the user chooses an app or a folder.

use std::cell::Cell;
use std::path::Path;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSModalResponse, NSModalResponseOK, NSOpenPanel};
use objc2_foundation::{NSArray, NSString, NSURL};

use crate::tree::Chosen;

/// Lets the user choose a folder in a sheet of the window, beginning in `start`.
/// `message` says what it is for. Returns at once.
pub fn choose_folder(start: &Path, message: &str, chosen: Chosen) {
    let (start, message) = (start.to_owned(), message.to_owned());
    show(chosen, move |panel| {
        panel.setCanChooseDirectories(true);
        panel.setCanChooseFiles(false);
        panel.setDirectoryURL(NSURL::from_directory_path(start).as_deref());
        panel.setPrompt(Some(&NSString::from_str("Choose")));
        panel.setMessage(Some(&NSString::from_str(&message)));
    });
}

/// Lets the user choose an app in a sheet of the window. Returns at once.
pub fn choose_app(chosen: Chosen) {
    show(chosen, |panel| {
        panel.setCanChooseDirectories(false);
        panel.setCanChooseFiles(true);
        let apps = NSArray::from_retained_slice(&[NSString::from_str("app")]);
        #[expect(
            deprecated,
            reason = "its successor needs one more crate, for this alone"
        )]
        panel.setAllowedFileTypes(Some(&apps));
        panel.setDirectoryURL(NSURL::from_directory_path("/Applications").as_deref());
        panel.setPrompt(Some(&NSString::from_str("Open")));
        let message = "Choose the app to open the photos in.";
        panel.setMessage(Some(&NSString::from_str(message)));
    });
}

fn show(chosen: Chosen, set_up: impl FnOnce(&NSOpenPanel) + Send + 'static) {
    // Only this thread may show windows, and not while it draws one: the panel
    // can handle events of the app while it opens.
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else {
            return chosen(None);
        };
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setAllowsMultipleSelection(false);
        set_up(&panel);
        let (shown, chosen) = (panel.clone(), Cell::new(Some(chosen)));
        let done = RcBlock::new(move |response: NSModalResponse| {
            let url = shown.URL().filter(|_| response == NSModalResponseOK);
            if let Some(chosen) = chosen.take() {
                chosen(url.and_then(|url| url.to_file_path()));
            }
        });
        match NSApplication::sharedApplication(mtm).mainWindow() {
            Some(window) => panel.beginSheetModalForWindow_completionHandler(&window, &done),
            None => panel.beginWithCompletionHandler(&done),
        }
    });
}
