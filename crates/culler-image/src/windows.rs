//! What the app and the helper ask Windows for.

use std::ffi::{CStr, c_void};
use std::fs::File;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::ptr;
use std::sync::OnceLock;
use windows_sys::Win32::System::Console::{STD_OUTPUT_HANDLE, SetStdHandle};
use windows_sys::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
};
use windows_sys::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetCurrentProcess, TerminateProcess,
};

// --- The app's side ---

/// Keeps a console window from opening for a helper of a program without one.
pub(crate) fn without_window(command: &mut Command) {
    command.creation_flags(CREATE_NO_WINDOW);
}

/// Lets the system end the helper when this process is gone, however it ends, and
/// whatever the helper is doing. Without it, the end of its input still does in
/// most cases.
pub(crate) fn end_with_us(child: &Child) {
    static JOB: OnceLock<Option<OwnedHandle>> = OnceLock::new();
    let Some(job) = JOB.get_or_init(job) else {
        return;
    };
    // SAFETY: both handles are open.
    unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) };
}

/// A group of processes that end when the last handle of the group is closed. The
/// system closes ours with this process.
fn job() -> Option<OwnedHandle> {
    // SAFETY: a new group without a name, which nothing else owns. The limits have
    // the type that goes with their number, and all zeros is a valid value.
    unsafe {
        let job = CreateJobObjectW(ptr::null(), ptr::null());
        if job.is_null() {
            return None;
        }
        let job = OwnedHandle::from_raw_handle(job);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let is_set = SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        );
        (is_set != 0).then_some(job)
    }
}

// --- The helper's side ---

/// Makes a crash end the process at once, without a window that asks the user.
pub(crate) fn crash_quietly() {
    // SAFETY: changes only what this process does about errors.
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
}

/// The memory that the system has promised to this process alone.
pub(crate) fn footprint() -> Option<u64> {
    // SAFETY: the buffer is as large as it says, and all zeros is a valid value.
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        let size = size_of_val(&counters) as u32;
        let buffer = (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>();
        let result = GetProcessMemoryInfo(GetCurrentProcess(), buffer, size);
        (result != 0).then_some(counters.PrivateUsage as u64)
    }
}

/// Ends this process without cleaning up.
pub(crate) fn end_now(status: i32) -> ! {
    // SAFETY: ends this process only.
    unsafe { TerminateProcess(GetCurrentProcess(), status as u32) };
    std::process::abort()
}

/// See `helper::private_output`. Rust prints to the system's handle, C libraries
/// to number 1 of their own list.
pub(crate) fn private_output() -> io::Result<File> {
    let private = io::stdout().as_handle().try_clone_to_owned()?;
    // SAFETY: these are the standard files, which nothing here closes, and a
    // string that ends with a zero byte.
    unsafe {
        // An app without a console may have no standard error to pass on.
        if libc::dup2(2, 1) < 0 {
            let nowhere = libc::open(c"NUL".as_ptr(), libc::O_WRONLY);
            if nowhere < 0 || libc::dup2(nowhere, 1) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        if SetStdHandle(STD_OUTPUT_HANDLE, io::stderr().as_raw_handle()) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(private.into())
}

/// A function of the OpenMP library that comes with Microsoft's compiler, if
/// LibRaw has loaded it.
pub(crate) fn openmp_function(name: &CStr) -> Option<*mut c_void> {
    // SAFETY: both names end with a zero byte.
    unsafe {
        let library = GetModuleHandleA(c"vcomp140.dll".as_ptr().cast());
        if library.is_null() {
            return None;
        }
        let found = GetProcAddress(library, name.as_ptr().cast())?;
        Some(found as *mut c_void)
    }
}

// --- Memory ---

/// New memory full of zeros, or null.
pub(crate) fn map(size: usize) -> *mut u8 {
    // SAFETY: new memory is none that is in use.
    unsafe { VirtualAlloc(ptr::null(), size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).cast() }
}

/// # Safety
/// `block` must come from `map`, and is gone after this.
pub(crate) unsafe fn unmap(block: *mut u8) {
    // SAFETY: as for the caller. The size must be 0 for the whole block.
    unsafe { VirtualFree(block.cast(), 0, MEM_RELEASE) };
}

// --- Files ---

/// Reads at a place, and leaves the file's own place as it was, as on other systems.
pub(crate) fn read_exact_at(file: &File, mut bytes: &mut [u8], mut at: u64) -> io::Result<()> {
    use std::io::{Seek, SeekFrom};
    use std::os::windows::fs::FileExt;
    let mut place = file;
    let before = place.stream_position()?;
    let mut read = || {
        while !bytes.is_empty() {
            match file.seek_read(bytes, at) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(count) => {
                    bytes = &mut std::mem::take(&mut bytes)[count..];
                    at += count as u64;
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
        Ok(())
    };
    let result = read();
    place.seek(SeekFrom::Start(before))?;
    result
}

/// For functions of C libraries. Long paths need the form that the system gives.
pub(crate) fn wide_path(path: &Path) -> io::Result<Vec<u16>> {
    /// A little less than what most functions take.
    const LONG: usize = 240;
    let wide = |path: &Path| path.as_os_str().encode_wide().collect::<Vec<u16>>();
    let mut text = wide(path);
    if text.len() > LONG {
        text = wide(&std::fs::canonicalize(path)?);
    }
    if text.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    text.push(0);
    Ok(text)
}

/// Two bytes for each unit of the path, since it need not be valid Unicode.
pub(crate) fn path_bytes(path: &Path) -> Vec<u8> {
    let units = path.as_os_str().encode_wide();
    units.flat_map(u16::to_le_bytes).collect()
}

pub(crate) fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    let (pairs, _) = bytes.as_chunks::<2>();
    let units: Vec<u16> = pairs.iter().map(|&pair| u16::from_le_bytes(pair)).collect();
    std::ffi::OsString::from_wide(&units).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn reading_at_a_place_does_not_move_the_file() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"0123456789").unwrap();
        std::io::Seek::rewind(&mut file).unwrap();
        let mut bytes = [0; 3];
        read_exact_at(&file, &mut bytes, 5).unwrap();
        assert_eq!(&bytes, b"567");
        assert!(read_exact_at(&file, &mut bytes, 8).is_err());
        file.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"012");
    }

    #[test]
    fn a_path_that_is_not_unicode_survives() {
        let path: PathBuf = std::ffi::OsString::from_wide(&[0x43, 0x3A, 0x5C, 0xD800, 0x61]).into();
        assert_eq!(path_from_bytes(&path_bytes(&path)), path);
    }
}
