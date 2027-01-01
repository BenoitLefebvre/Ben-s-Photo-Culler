//! A drive of another kind than the Mac's own, made from a disk image.
// The drives are made with a program of macOS, and told apart as unix does.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

/// A small drive in a temporary folder. It is detached and deleted on drop,
/// so also when a test fails.
pub struct Drive {
    folder: TempDir,
    /// Such as `/dev/disk9`, while attached. Only this is ever detached.
    device: Option<String>,
}

impl Drive {
    /// `kind` is a file system as `hdiutil create -fs` calls it, such as
    /// `ExFAT`. Panics if there is no such drive afterwards: a test that
    /// quietly did without would prove nothing.
    pub fn new(kind: &str, megabytes: u32) -> Self {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("drive")).unwrap();
        let mut drive = Self {
            folder,
            device: None,
        };
        run(Command::new("hdiutil")
            .args(["create", "-quiet", "-volname", "CULLER", "-fs", kind])
            .args(["-size", &format!("{megabytes}m")])
            .arg(drive.image()));
        drive.attach(false);
        drive
    }

    fn image(&self) -> PathBuf {
        self.folder.path().join("drive.dmg")
    }

    /// Where its files are. The folder is there while it is detached, too.
    pub fn path(&self) -> PathBuf {
        self.folder.path().join("drive")
    }

    pub fn attach(&mut self, is_read_only: bool) {
        assert!(self.device.is_none(), "it is attached");
        let mut command = Command::new("hdiutil");
        command.args(["attach", "-nobrowse", "-mountpoint"]);
        command.arg(self.path()).arg(self.image());
        if is_read_only {
            command.arg("-readonly");
        }
        let output = run(&mut command);
        self.device = output
            .split_whitespace()
            .find(|word| word.starts_with("/dev/disk"))
            .map(str::to_owned);
        assert!(self.device.is_some(), "no device in: {output}");
        assert!(is_mounted(&self.path()), "nothing is mounted: {output}");
    }

    /// Takes the drive away, even while files on it are open.
    pub fn detach(&mut self) {
        let Some(device) = self.device.take() else {
            return;
        };
        run(Command::new("hdiutil").args(["detach", "-quiet", "-force", &device]));
    }
}

impl Drop for Drive {
    fn drop(&mut self) {
        if let Some(device) = self.device.take() {
            // Not `run`: a second panic would end the process, and leave the
            // drives of other tests attached.
            let result = Command::new("hdiutil")
                .args(["detach", "-quiet", "-force", &device])
                .status();
            if !result.is_ok_and(|status| status.success()) {
                eprintln!("could not detach {device}");
            }
        }
    }
}

/// Whether a drive begins at `path`.
fn is_mounted(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let device = |path: &Path| fs::metadata(path).unwrap().dev();
    device(path) != device(path.parent().unwrap())
}

/// What it prints. Panics if it fails.
fn run(command: &mut Command) -> String {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}
