//! A drive that can be pulled out on Windows: a virtual disk, made, attached
//! and detached with `diskpart`.
//!
//! Only where `CULLER_TEST_VIRTUAL_DISK` is set, as the workflow does on its
//! own computers: this needs the rights of an administrator and changes the
//! list of drives. Without it, `Drive::new` gives nothing and the tests that
//! ask for a drive do nothing. Only the disk in the file that was made here is
//! ever detached.
#![cfg(windows)]

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

/// What asks for these tests.
pub const ASKED: &str = "CULLER_TEST_VIRTUAL_DISK";

/// A small NTFS drive with a letter. It is detached on drop, so also when a
/// test fails, and its file is deleted with its folder.
pub struct Drive {
    folder: TempDir,
    letter: char,
    is_attached: bool,
}

impl Drive {
    /// `None` unless these tests are asked for. Panics if there is no such
    /// drive afterwards: a test that quietly did without would prove nothing.
    pub fn new(megabytes: u32) -> Option<Self> {
        std::env::var_os(ASKED).filter(|asked| !asked.is_empty())?;
        let folder = tempfile::tempdir().unwrap();
        let _turn = turn();
        let letter = ('G'..='Y')
            .rev()
            .find(|letter| !Path::new(&format!(r"{letter}:\")).exists())
            .expect("a free letter");
        let mut drive = Self {
            folder,
            letter,
            is_attached: false,
        };
        let image = drive.image();
        let made = diskpart_in_turn(&[
            &format!("create vdisk file=\"{image}\" maximum={megabytes} type=expandable"),
            &format!("select vdisk file=\"{image}\""),
            "attach vdisk",
            "create partition primary",
            "format fs=ntfs quick label=CULLERTEST",
            &format!("assign letter={letter}"),
        ]);
        drive.is_attached = true;
        assert!(drive.path().is_dir(), "no drive {letter}: {made:?}");
        Some(drive)
    }

    fn image(&self) -> String {
        let image = self.folder.path().join("drive.vhdx");
        image.to_str().unwrap().to_owned()
    }

    /// Where its files are, while it is attached.
    pub fn path(&self) -> PathBuf {
        PathBuf::from(format!(r"{}:\", self.letter))
    }

    pub fn attach(&mut self) {
        assert!(!self.is_attached, "it is attached");
        let image = self.image();
        let select = format!("select vdisk file=\"{image}\"");
        let attached = diskpart(&[&select, "attach vdisk"]);
        self.is_attached = true;
        // Windows mostly remembers the letter. If not, it is given again.
        let mut lettered = None;
        if !self.path().is_dir() {
            let assign = format!("assign letter={}", self.letter);
            lettered = Some(diskpart(&[&select, "select partition 1", &assign]));
        }
        assert!(
            self.path().is_dir(),
            "no drive {}: {attached:?} {lettered:?}",
            self.letter
        );
    }

    /// Takes the drive away, even while files on it are open, as when it is
    /// pulled out. Panics if it is still there afterwards.
    pub fn detach(&mut self) {
        if !self.is_attached {
            return;
        }
        let image = self.image();
        let detached = diskpart(&[&format!("select vdisk file=\"{image}\""), "detach vdisk"]);
        self.is_attached = false;
        assert!(
            fs::metadata(self.path()).is_err(),
            "drive {} is still there: {detached:?}",
            self.letter
        );
    }
}

impl Drop for Drive {
    fn drop(&mut self) {
        if self.is_attached {
            let image = self.image();
            let detached = diskpart(&[&format!("select vdisk file=\"{image}\""), "detach vdisk"]);
            if detached.is_err() {
                eprintln!("could not detach the test drive {}", self.letter);
            }
        }
    }
}

/// One at a time, over all programs of tests: they choose a letter, and
/// `diskpart` fails while another one of it works.
fn turn() -> File {
    let turn = File::create(std::env::temp_dir().join("culler-test-drives.lock")).unwrap();
    turn.lock().unwrap();
    turn
}

fn diskpart(lines: &[&str]) -> Result<String, String> {
    let _turn = turn();
    diskpart_in_turn(lines)
}

/// Runs the lines as a script of `diskpart`. Returns what it printed, as an
/// error if it failed.
fn diskpart_in_turn(lines: &[&str]) -> Result<String, String> {
    let folder = tempfile::tempdir().unwrap();
    let script = folder.path().join("script.txt");
    fs::write(&script, lines.join("\r\n") + "\r\n").unwrap();
    let output = Command::new("diskpart")
        .arg("/s")
        .arg(&script)
        .output()
        .map_err(|error| error.to_string())?;
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    match output.status.success() {
        true => Ok(said),
        false => Err(said),
    }
}
