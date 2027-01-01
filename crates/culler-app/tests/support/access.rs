//! Folders and files that may not be changed or read, for the tests of this
//! crate and of its window.

use std::io;
use std::path::Path;

/// Sets what the owner may do with `path`, in the bits of unix: 0o200 is
/// writing, 0o400 is reading.
#[track_caller]
pub fn set_access(path: impl AsRef<Path>, mode: u32) {
    try_set_access(path, mode).unwrap();
}

#[cfg(unix)]
pub fn try_set_access(path: impl AsRef<Path>, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// Windows has rules instead: one that denies everyone. A folder without
/// writing takes no new file and lets none of its own go or be renamed, as on
/// unix; what is in its files can still be written. Nothing here keeps anyone
/// from going through a folder.
#[cfg(windows)]
pub fn try_set_access(path: impl AsRef<Path>, mode: u32) -> io::Result<()> {
    const EVERYONE: &str = "*S-1-1-0";
    let path = path.as_ref();
    let icacls = |rules: &[&str]| {
        let output = std::process::Command::new("icacls")
            .arg(path)
            .args(rules)
            .output()?;
        if output.status.success() {
            Ok(())
        } else {
            Err(io::Error::other(
                String::from_utf8_lossy(&output.stdout).into_owned(),
            ))
        }
    };
    icacls(&["/remove:d", EVERYONE])?;
    let is_folder = path.is_dir();
    if mode & 0o200 == 0 {
        if is_folder {
            icacls(&["/deny", &format!("{EVERYONE}:(WD,AD,DC)")])?;
            icacls(&["/deny", &format!("{EVERYONE}:(OI)(CI)(IO)(D)")])?;
        } else {
            icacls(&["/deny", &format!("{EVERYONE}:(WD,AD)")])?;
        }
    }
    if mode & 0o400 == 0 {
        icacls(&["/deny", &format!("{EVERYONE}:(RD)")])?;
    }
    Ok(())
}

/// Gives the file the date of this moment. On its own drive, the Mac stamps a
/// file to the billionth of a second; the clock that Linux stamps with ticks every few
/// thousandths, so files written one after the other could have one date, and
/// a photo is told from another of its size by the date.
pub fn date_now(path: impl AsRef<Path>) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(std::time::SystemTime::now()).unwrap();
}

/// Ends this process at once, as a kill or a power cut would: nothing is
/// flushed and nothing tidied up.
#[cfg(unix)]
pub fn die() -> ! {
    std::process::abort()
}

/// What a process that died by `die` leaves as its code on Windows.
#[cfg(windows)]
const DIED: u32 = 0x4B1D;

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn die() -> ! {
    use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    // SAFETY: the handle is the one of this process, which needs no closing.
    let _ = unsafe { TerminateProcess(GetCurrentProcess(), DIED) };
    unreachable!("the process goes on after its end");
}

/// Whether a process died by `die` or was killed, and did not end by itself.
pub fn has_died(status: std::process::ExitStatus) -> bool {
    #[cfg(unix)]
    return std::os::unix::process::ExitStatusExt::signal(&status).is_some();
    #[cfg(windows)]
    return status.code() == Some(DIED as i32);
}
