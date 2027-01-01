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

/// Windows has rules instead: some that deny everyone. A folder without
/// writing takes no new file or folder and lets none of its own go or be
/// renamed, as on unix; what is in its files can still be read and written.
/// One without reading cannot be listed. Nothing here keeps anyone from going
/// through a folder. `platform::file::access_tests` holds this to its word.
///
/// The rules are set through PowerShell, which says exactly which rights are
/// meant: with `icacls`, files in a closed folder could not be read, and files
/// could still be renamed.
#[cfg(windows)]
pub fn try_set_access(path: impl AsRef<Path>, mode: u32) -> io::Result<()> {
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$item = Get-Item -LiteralPath $env:CULLER_ACCESS_PATH -Force
$everyone = New-Object System.Security.Principal.SecurityIdentifier('S-1-1-0')
$rules = $item.GetAccessControl('Access')
$old = $rules.GetAccessRules($true, $false, [System.Security.Principal.SecurityIdentifier])
foreach ($rule in @($old)) {
    if ($rule.AccessControlType -eq 'Deny' -and $rule.IdentityReference -eq $everyone) {
        [void]$rules.RemoveAccessRuleSpecific($rule)
    }
}
function Deny($rights, $inherit, $propagate) {
    $rule = New-Object System.Security.AccessControl.FileSystemAccessRule(
        $everyone, $rights, $inherit, $propagate, 'Deny')
    $rules.AddAccessRule($rule)
}
$mode = [int]$env:CULLER_ACCESS_MODE
if (($mode -band 128) -eq 0) {
    if ($item.PSIsContainer) {
        Deny 'CreateFiles, AppendData, DeleteSubdirectoriesAndFiles' 'None' 'None'
        Deny 'Delete' 'ContainerInherit, ObjectInherit' 'InheritOnly'
    } else {
        Deny 'WriteData, AppendData' 'None' 'None'
    }
}
if (($mode -band 256) -eq 0) {
    Deny 'ReadData' 'None' 'None'
}
$item.SetAccessControl($rules)
"#;
    be_an_ordinary_user();
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .env("CULLER_ACCESS_PATH", path.as_ref())
        .env("CULLER_ACCESS_MODE", mode.to_string())
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ))
    }
}

/// The computers of GitHub run the tests with the rights of a program that
/// backs up and restores files, which no rule of access holds back: folders
/// are listed and made, and files renamed and removed, whatever the rules say.
/// A person's programs do not have these rights switched on, so this process
/// gives them up for the rest of its time, and those it starts have none.
#[cfg(windows)]
#[allow(unsafe_code)]
fn be_an_ordinary_user() {
    use std::os::windows::ffi::OsStrExt;

    use windows::Win32::System::Threading::GetCurrentProcess;

    #[repr(C)]
    struct Privilege {
        count: u32,
        id: [u32; 2],
        attributes: u32,
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(process: *mut core::ffi::c_void, access: u32, token: *mut isize)
        -> i32;
        fn LookupPrivilegeValueW(system: *const u16, name: *const u16, id: *mut [u32; 2]) -> i32;
        fn AdjustTokenPrivileges(
            token: isize,
            disable_all: i32,
            new: *const Privilege,
            length: u32,
            previous: *mut Privilege,
            returned: *mut u32,
        ) -> i32;
    }
    const ADJUST_AND_QUERY: u32 = 0x20 | 0x8;
    const REMOVED: u32 = 4;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut token = 0;
        // SAFETY: the handle is the one of this process, and `token` outlives
        // the call.
        let opened =
            unsafe { OpenProcessToken(GetCurrentProcess().0, ADJUST_AND_QUERY, &mut token) };
        assert_ne!(opened, 0, "{}", io::Error::last_os_error());
        for name in ["SeBackupPrivilege", "SeRestorePrivilege"] {
            let name: Vec<u16> = std::ffi::OsStr::new(name)
                .encode_wide()
                .chain([0])
                .collect();
            let mut privilege = Privilege {
                count: 1,
                id: [0; 2],
                attributes: REMOVED,
            };
            // SAFETY: the name ends with a zero, and the structures are as
            // Windows lays them out and live to the end of the calls. Without
            // the right in the first place, there is nothing to give up.
            unsafe {
                if LookupPrivilegeValueW(std::ptr::null(), name.as_ptr(), &mut privilege.id) != 0 {
                    let (none, no_size) = (std::ptr::null_mut(), std::ptr::null_mut());
                    AdjustTokenPrivileges(token, 0, &privilege, 0, none, no_size);
                }
            }
        }
    });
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
