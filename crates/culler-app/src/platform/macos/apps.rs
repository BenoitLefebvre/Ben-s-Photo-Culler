//! Handing photos to other apps, and to the Finder.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::thread;

use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSArray, NSError, NSFileManager, NSString, NSURL};

use super::file_name;
use crate::platform::App;

/// The apps that open all of `files`, beginning with the one that opens the
/// first of them when it is double-clicked in the Finder. None if a file is
/// gone. Not for the window's thread, as this reads the disk.
pub fn apps_for(files: &[PathBuf]) -> Vec<App> {
    if files.iter().any(|file| is_gone(file)) {
        return Vec::new();
    }
    autoreleasepool(|_| {
        // The answer is the same for all files of a kind.
        let mut kinds = BTreeSet::new();
        let kind = |file: &&PathBuf| file.extension().map(|kind| kind.to_ascii_lowercase());
        let samples = files.iter().filter(|file| kinds.insert(kind(file)));
        let mut lists = samples.map(|file| apps_for_one(file));
        let mut apps = lists.next().unwrap_or_default();
        for others in lists {
            apps.retain(|app| others.contains(app));
        }
        let files = NSFileManager::defaultManager();
        let name = |app: &PathBuf| {
            let path = NSString::from_str(&app.to_string_lossy());
            let name = files.displayNameAtPath(&path).to_string();
            // It is there if the Finder is set to show it.
            name.strip_suffix(".app").unwrap_or(&name).to_owned()
        };
        apps.into_iter()
            .map(|path| App {
                name: name(&path),
                path,
            })
            .collect()
    })
}

fn apps_for_one(file: &Path) -> Vec<PathBuf> {
    let Some(url) = NSURL::from_file_path(file) else {
        return Vec::new();
    };
    let workspace = NSWorkspace::sharedWorkspace();
    let default = workspace.URLForApplicationToOpenURL(&url);
    let all = workspace.URLsForApplicationsToOpenURL(&url);
    let mut apps = Vec::new();
    for app in default.into_iter().chain(all) {
        if let Some(app) = app.to_file_path().filter(|app| !apps.contains(app)) {
            apps.push(app);
        }
    }
    apps
}

/// Opens all of `files` in `app`, as one request. Returns once macOS was asked.
/// If `may_ask` says no at the last moment, nothing happens, also to `done`.
/// `done` gets what went wrong, if anything did, on any thread. Not for the
/// window's thread, as this reads the disk.
pub fn open_in(
    app: &Path,
    files: &[PathBuf],
    may_ask: &dyn Fn() -> bool,
    done: Box<dyn Fn(Option<String>) + Send>,
) {
    // Otherwise, macOS could open some of them, or show a message itself.
    let mut all = std::iter::once(app).chain(files.iter().map(PathBuf::as_path));
    if let Some(problem) = all.find_map(problem_of) {
        return done(Some(problem));
    }
    if files.is_empty() {
        return done(None);
    }
    let both = urls(&[app.to_owned()]).and_then(|app| Ok((app, urls(files)?)));
    let (app, files) = match both {
        Ok((app, files)) => (app.objectAtIndex(0), files),
        Err(file) => {
            let text = format!("macOS cannot open “{}”.", file_name(&file));
            return done(Some(text));
        }
    };
    if !may_ask() {
        return;
    }
    let done = RcBlock::new(move |_: *mut NSRunningApplication, error: *mut NSError| {
        // SAFETY: the error is none, or valid until this returns.
        let error = unsafe { error.as_ref() };
        done(error.map(|error| error.localizedDescription().to_string()));
    });
    autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .openURLs_withApplicationAtURL_configuration_completionHandler(
                &files,
                &app,
                &NSWorkspaceOpenConfiguration::configuration(),
                Some(&done),
            );
    });
}

/// Shows `files` selected in the Finder. Those that are gone are left out. If
/// `may_ask` says no at the last moment, nothing happens. Not for the window's
/// thread, as this reads the disk.
pub fn show_in_finder(files: &[PathBuf], may_ask: &dyn Fn() -> bool) {
    let files = files.iter().filter(|file| !is_gone(file));
    let files: Vec<_> = files.filter_map(NSURL::from_file_path).collect();
    if !files.is_empty() && may_ask() {
        let files = NSArray::from_retained_slice(&files);
        autoreleasepool(|_| {
            NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&files);
        });
    }
}

/// Opens a page in the browser of the user. Returns at once.
pub fn open_page(address: &str) {
    let address = address.to_owned();
    thread::spawn(move || {
        autoreleasepool(|_| {
            let url = NSURL::URLWithString(&NSString::from_str(&address));
            if !url.is_some_and(|url| NSWorkspace::sharedWorkspace().openURL(&url)) {
                eprintln!("The browser did not open {address}");
            }
        });
    });
}

/// Those of all of `files`, or else the first one that has none.
fn urls(files: &[PathBuf]) -> Result<Retained<NSArray<NSURL>>, PathBuf> {
    let url = |file: &PathBuf| NSURL::from_file_path(file).ok_or_else(|| file.clone());
    let urls: Vec<_> = files.iter().map(url).collect::<Result<_, _>>()?;
    Ok(NSArray::from_retained_slice(&urls))
}

/// Why this file or app cannot be opened, as far as that is known beforehand.
fn problem_of(file: &Path) -> Option<String> {
    let (error, name) = (file.symlink_metadata().err()?, file_name(file));
    Some(match error.kind() {
        ErrorKind::NotFound => format!("“{name}” is no longer there."),
        _ => format!("“{name}”: {error}."),
    })
}

/// Not if its drive does not answer, or if it is not allowed to look.
fn is_gone(file: &Path) -> bool {
    let answer = file.symlink_metadata();
    answer.is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc;
    use std::time::Duration;

    use tempfile::TempDir;

    use super::*;

    fn files<const N: usize>(names: [&str; N]) -> (TempDir, [PathBuf; N]) {
        let folder = tempfile::tempdir().unwrap();
        let files = names.map(|name| {
            let file = folder.path().join(name);
            fs::write(&file, "").unwrap();
            file
        });
        (folder, files)
    }

    fn paths(files: &[PathBuf]) -> Vec<PathBuf> {
        apps_for(files).into_iter().map(|app| app.path).collect()
    }

    #[test]
    fn a_photo_has_apps_with_plain_names_and_the_default_first() {
        let (_folder, photos) = files(["a.png", "b.PNG"]);
        let apps = apps_for(&photos);
        assert!(!apps.is_empty());
        for app in &apps {
            assert!(app.path.is_dir(), "{:?}", app.path);
            assert!(!app.path.to_str().unwrap().ends_with('/'));
            assert!(!app.name.is_empty() && !app.name.ends_with(".app"));
        }
        let url = NSURL::from_file_path(&photos[0]).unwrap();
        let default = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&url);
        let default = default.unwrap().to_file_path().unwrap();
        assert_eq!(apps[0].path, default);
        let mut different = paths(&photos);
        different.sort();
        different.dedup();
        assert_eq!(different.len(), apps.len());
    }

    #[test]
    fn a_file_that_is_gone_has_no_apps() {
        let (folder, [photo]) = files(["a.png"]);
        let gone = folder.path().join("gone.png");
        assert!(apps_for(std::slice::from_ref(&gone)).is_empty());
        assert!(apps_for(&[photo, gone]).is_empty());
        assert!(apps_for(&[]).is_empty());
    }

    #[test]
    fn files_of_two_kinds_have_only_the_apps_that_open_both() {
        let (_folder, both) = files(["a.png", "b.txt"]);
        let [photo, text] = both
            .each_ref()
            .map(|file| paths(std::slice::from_ref(file)));
        let expected: Vec<_> = photo.iter().filter(|app| text.contains(app)).collect();
        assert!(
            expected.len() < photo.len(),
            "the test needs an app for photos only"
        );
        assert_eq!(paths(&both).iter().collect::<Vec<_>>(), expected);
    }

    /// What `open_in` says. Nothing must open here, so something is missing.
    fn problem(app: &Path, files: &[PathBuf]) -> Option<String> {
        let (sender, answers) = mpsc::channel();
        open_in(
            app,
            files,
            &|| true,
            Box::new(move |problem| sender.send(problem).unwrap()),
        );
        answers.recv_timeout(Duration::from_secs(20)).unwrap()
    }

    #[test]
    fn nothing_is_opened_if_the_app_or_a_file_is_gone() {
        let (folder, [photo]) = files(["a.png"]);
        let app = folder.path().join("Gone.app");
        let said = problem(&app, std::slice::from_ref(&photo));
        assert_eq!(said.unwrap(), "“Gone.app” is no longer there.");
        fs::create_dir(&app).unwrap();
        let said = problem(&app, &[photo, folder.path().join("b.png")]);
        assert_eq!(said.unwrap(), "“b.png” is no longer there.");
        assert_eq!(problem(&app, &[]), None);
    }

    #[test]
    fn nothing_is_opened_if_it_is_too_late() {
        let (folder, [photo]) = files(["a.png"]);
        let app = folder.path().join("There.app");
        fs::create_dir(&app).unwrap();
        let (sender, answers) = mpsc::channel();
        let done = move |problem| sender.send(problem).unwrap();
        open_in(&app, &[photo], &|| false, Box::new(done));
        // macOS would have kept it, and would have said that this is no app.
        assert_eq!(answers.recv(), Err(mpsc::RecvError));
    }

    #[test]
    fn a_file_that_cannot_be_reached_is_not_called_gone() {
        use std::os::unix::fs::PermissionsExt;

        let (folder, [photo]) = files(["a.png"]);
        let closed = folder.path().join("closed");
        fs::create_dir(&closed).unwrap();
        let app = folder.path().join("There.app");
        fs::create_dir(&app).unwrap();
        fs::write(closed.join("b.png"), "").unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        let said = problem(&app, &[photo, closed.join("b.png")]).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            said.contains("b.png") && said.contains("ermission"),
            "{said}"
        );
        assert!(!said.contains("no longer there"), "{said}");
    }

    #[test]
    fn a_file_without_a_url_stops_all_of_them() {
        let good = PathBuf::from("/a.png");
        assert_eq!(urls(std::slice::from_ref(&good)).unwrap().len(), 1);
        let bad = PathBuf::from("/b\0.png");
        assert_eq!(urls(&[good, bad.clone()]).unwrap_err(), bad);
    }
}
