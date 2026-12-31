//! The Trash of the drive that a file is on.

use std::path::{Path, PathBuf};

use objc2::rc::autoreleasepool;
use objc2_foundation::{
    NSCocoaErrorDomain, NSError, NSFeatureUnsupportedError, NSFileManager, NSURL,
    NSURLVolumeIsReadOnlyKey,
};

use super::{file_name, is_any};

/// Puts `file` in the Trash of its drive, and returns where it is there. If that
/// is not possible, it stays where it is: it is never deleted instead. A link
/// goes itself, not what it leads to. Not for the window's thread.
pub fn trash(file: &Path) -> Result<PathBuf, String> {
    autoreleasepool(|_| {
        let name = file_name(file);
        let url = NSURL::from_file_path(file)
            .ok_or_else(|| format!("“{name}” has a name that macOS does not accept."))?;
        let mut place = None;
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, Some(&mut place))
            .map_err(|error| reason(&error, &name, || is_read_only(file)))?;
        place
            .and_then(|url| url.to_file_path())
            .ok_or_else(|| format!("“{name}” is in the Trash, but macOS did not say where."))
    })
}

fn reason(error: &NSError, name: &str, is_read_only: impl FnOnce() -> bool) -> String {
    // SAFETY: a constant of the system, valid as long as the app runs.
    let is_general = *error.domain() == *unsafe { NSCocoaErrorDomain };
    if is_general && error.code() == NSFeatureUnsupportedError {
        // The same error stands for both.
        let why = if is_read_only() {
            "is read-only"
        } else {
            "has no Trash"
        };
        return format!("“{name}” stays where it is, because its drive {why}.");
    }
    error.localizedDescription().to_string()
}

fn is_read_only(file: &Path) -> bool {
    // SAFETY: a constant of the system, valid as long as the app runs.
    let key = unsafe { NSURLVolumeIsReadOnlyKey };
    file.parent().is_some_and(|folder| is_any(folder, &[key]))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::Command;

    use tempfile::TempDir;

    use super::*;

    /// A small drive of its own, so that the Trash of the user stays out of the
    /// tests. It is not under /Volumes, and the Finder does not show it.
    struct Drive {
        folder: TempDir,
        /// `None` while it is not attached.
        device: Option<String>,
    }

    fn hdiutil(arguments: &[&str]) -> String {
        let output = Command::new("/usr/bin/hdiutil")
            .args(arguments)
            .output()
            .unwrap();
        let problem = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{arguments:?}: {problem}");
        String::from_utf8(output.stdout).unwrap()
    }

    impl Drive {
        fn new(system: &str) -> Self {
            let folder = tempfile::tempdir().unwrap();
            let mut drive = Self {
                folder,
                device: None,
            };
            fs::create_dir(drive.root()).unwrap();
            let image = drive.image();
            hdiutil(&["create", "-quiet", "-size", "40m", "-fs", system, &image]);
            drive.attach(&[]);
            drive
        }

        fn root(&self) -> PathBuf {
            self.folder.path().join("drive")
        }

        fn image(&self) -> String {
            let image = self.folder.path().join("image.dmg");
            image.to_str().unwrap().to_owned()
        }

        fn attach(&mut self, more: &[&str]) {
            let (image, root) = (self.image(), self.root());
            let root = root.to_str().unwrap();
            let mut arguments = vec!["attach", "-nobrowse", "-mountpoint", root];
            arguments.extend(more);
            arguments.push(&image);
            let said = hdiutil(&arguments);
            // The first line is that of the whole image.
            let device = said
                .split_whitespace()
                .find(|word| word.starts_with("/dev/"));
            self.device = Some(device.unwrap().to_owned());
        }

        fn detach(&mut self) {
            if let Some(device) = self.device.take() {
                hdiutil(&["detach", "-quiet", "-force", &device]);
            }
        }

        fn file(&self, name: &str) -> PathBuf {
            let file = self.root().join(name);
            fs::write(&file, name).unwrap();
            file
        }
    }

    impl Drop for Drive {
        fn drop(&mut self) {
            if let Some(device) = self.device.take() {
                let detach = ["detach", "-quiet", "-force", &device];
                let _ = Command::new("/usr/bin/hdiutil").args(detach).status();
            }
        }
    }

    fn goes_and_comes_back(system: &str) {
        let drive = Drive::new(system);
        for name in ["culler test Été.JPG", "culler test.xmp"] {
            let file = drive.file(name);
            let place = trash(&file).unwrap();
            // Never that of the user.
            assert!(
                place.starts_with(fs::canonicalize(drive.root()).unwrap()),
                "{place:?}"
            );
            assert!(!file.exists());
            assert_eq!(fs::read_to_string(&place).unwrap(), name);
            fs::rename(&place, &file).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), name);
        }

        // Of two with the same name, each has its own place.
        let first = trash(&drive.file("culler twice.JPG")).unwrap();
        let second = trash(&drive.file("culler twice.JPG")).unwrap();
        assert_ne!(first, second);
        assert!(first.exists() && second.exists());
    }

    #[test]
    #[ignore = "attaches a disk image"]
    fn a_file_goes_to_the_trash_of_its_drive_and_comes_back() {
        goes_and_comes_back("APFS");
    }

    #[test]
    #[ignore = "attaches a disk image"]
    fn a_file_on_exfat_goes_to_the_trash_and_comes_back() {
        goes_and_comes_back("ExFAT");
    }

    #[test]
    #[ignore = "attaches a disk image"]
    fn a_link_goes_without_what_it_leads_to() {
        let drive = Drive::new("APFS");
        let (file, link) = (drive.file("culler test.JPG"), drive.root().join("link.JPG"));
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let place = trash(&link).unwrap();
        assert!(place.is_symlink() && !link.is_symlink());
        assert!(file.is_file());
    }

    #[test]
    #[ignore = "attaches a disk image"]
    fn what_cannot_go_to_the_trash_stays() {
        let mut drive = Drive::new("ExFAT");
        let file = drive.file("culler test.JPG");
        let is_there = || fs::read_to_string(&file).unwrap() == "culler test.JPG";
        // Where the Trash belongs, there is something else.
        let blocked = drive.root().join(".Trashes");
        let _ = fs::remove_dir_all(&blocked);
        fs::write(&blocked, "").unwrap();
        let problem = trash(&file).unwrap_err();
        println!("no place for a Trash: {problem}");
        assert!(problem.contains("culler test.JPG"));
        assert!(is_there());
        fs::remove_file(blocked).unwrap();

        drive.detach();
        drive.attach(&["-readonly"]);
        assert_eq!(
            trash(&file).unwrap_err(),
            "“culler test.JPG” stays where it is, because its drive is read-only."
        );
        assert!(is_there());
    }

    #[test]
    fn a_file_that_is_gone_is_a_problem() {
        let folder = tempfile::tempdir().unwrap();
        let problem = trash(&folder.path().join("gone.JPG")).unwrap_err();
        assert!(problem.contains("gone.JPG"), "{problem}");
    }

    #[test]
    fn a_drive_without_a_trash_is_named_as_the_reason() {
        let error = |domain: &_, code| {
            // SAFETY: there is no more information that could have a wrong type.
            unsafe { NSError::errorWithDomain_code_userInfo(domain, code, None) }
        };
        // SAFETY: as above.
        let general = unsafe { NSCocoaErrorDomain };
        let problem = reason(&error(general, NSFeatureUnsupportedError), "A.JPG", || {
            false
        });
        assert_eq!(
            problem,
            "“A.JPG” stays where it is, because its drive has no Trash."
        );
        let other = objc2_foundation::NSString::from_str("other");
        for error in [
            error(general, 513),
            error(&other, NSFeatureUnsupportedError),
        ] {
            assert!(!reason(&error, "A.JPG", || true).contains("because its drive"));
        }
    }
}
