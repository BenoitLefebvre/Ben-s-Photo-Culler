//! What each system tells about a file, and how it renames one without
//! overwriting another.
//!
//! macOS and Linux answer from what a look at the file has brought anyway.
//! Windows has to open the file for it, which another app can refuse.

use std::fs::{File, FileTimes, Metadata};
use std::io;
use std::path::Path;
use std::time::SystemTime;

/// What a file is told apart by.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Identity {
    /// The number of its drive, which is another one when that was plugged in
    /// again.
    pub drive: u64,
    /// Its number on the drive.
    pub number: u64,
    /// How many names it has.
    pub links: u64,
    /// When anything about it changed last, a rename too.
    pub changed: (i64, i64),
}

impl Identity {
    /// Whether both are the same file or folder. Only for two looks at the same
    /// moment: the number of a drive does not last.
    pub(crate) fn is_same(&self, other: &Self) -> bool {
        (self.drive, self.number) == (other.drive, other.number)
    }
}

pub(crate) use sys::{
    can_change, copy_attributes, free_space, identity, identity_behind, identity_of, is_in_trash,
    is_in_use, is_locked, is_no_flush, is_not_offered, keep_out_of_cache, name_problem,
    open_folder, open_to_flush, refusal, rename_unless_taken, second_flush, try_lock, with_created,
};

#[cfg(all(unix, not(target_os = "macos")))]
pub(in crate::platform) use sys::home_trash;

/// Gives the finished file `new` the name `path`, in place of the file that
/// may be there. On Windows only the rename of the standard library replaces a
/// file that someone has open for reading at this moment, as every system else
/// does.
pub(crate) fn put_in_place(new: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    let (file, new) = new.into_parts();
    drop(file);
    #[cfg(windows)]
    {
        // A file made as a temporary one is marked so, and Windows is in less of a
        // hurry to write such a file to the drive.
        sys::unmark(&new)?;
        std::fs::rename(&new, path)?;
        let _ = new.keep();
    }
    #[cfg(not(windows))]
    new.persist(path).map_err(|failed| failed.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn a_note_is_replaced_while_someone_reads_it() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("note.json");
        std::fs::write(&path, "old").unwrap();
        let reader = File::open(&path).unwrap();
        let mut new = tempfile::NamedTempFile::new_in(folder.path()).unwrap();
        new.write_all(b"new").unwrap();
        #[cfg(windows)]
        assert!(is_marked_temporary(new.path()), "else this shows nothing");
        put_in_place(new, &path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        #[cfg(windows)]
        assert!(!is_marked_temporary(&path));
        drop(reader);
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[cfg(windows)]
    fn is_marked_temporary(path: &Path) -> bool {
        use std::os::windows::fs::MetadataExt;
        const TEMPORARY: u32 = 0x100;
        std::fs::metadata(path).unwrap().file_attributes() & TEMPORARY != 0
    }

    #[cfg(windows)]
    #[test]
    fn drives_without_lasting_numbers_of_files_are_refused() {
        for system in ["FAT32", "exFAT", "ReFS"] {
            assert!(sys::refusal_of(system).is_some(), "{system}");
        }
        assert_eq!(sys::refusal_of("NTFS"), None);
        // The drive of the test is none of them.
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(refusal(folder.path()), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn drives_that_make_up_the_numbers_of_files_are_refused() {
        // vfat, exfat, and what a helper program attaches.
        for kind in [0x4d44, 0x2011_bab0, 0x6573_5546] {
            assert!(sys::refusal_of(kind).is_some(), "{kind:x}");
        }
        // ext4, btrfs, xfs, tmpfs, and the drives of other computers.
        for kind in [0xef53, 0x9123_683e, 0x5846_5342, 0x0102_1994, 0x6969] {
            assert_eq!(sys::refusal_of(kind), None, "{kind:x}");
        }
    }
}
#[cfg(windows)]
pub(in crate::platform) use sys::wide;

#[cfg(unix)]
mod sys {
    use std::os::unix::fs::MetadataExt;

    use rustix::fs::{Access, CWD, RenameFlags, renameat_with};
    use rustix::io::Errno;

    use super::*;

    fn from(metadata: &Metadata) -> Identity {
        Identity {
            drive: metadata.dev(),
            number: metadata.ino(),
            links: metadata.nlink(),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }

    /// Of the file at `path` itself, which `metadata` is of, not of what a link
    /// leads to.
    pub(crate) fn identity(_: &Path, metadata: &Metadata) -> io::Result<Identity> {
        Ok(from(metadata))
    }

    /// Of what `path` leads to, which `metadata` is of.
    pub(crate) fn identity_behind(_: &Path, metadata: &Metadata) -> io::Result<Identity> {
        Ok(from(metadata))
    }

    pub(crate) fn identity_of(_: &File, metadata: &Metadata) -> io::Result<Identity> {
        Ok(from(metadata))
    }

    /// Gives `from` the name `to` in one step, and fails with `AlreadyExists` if
    /// that is taken. For a drive that cannot do this, see `is_not_offered`.
    pub(crate) fn rename_unless_taken(from: &Path, to: &Path) -> io::Result<()> {
        Ok(renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?)
    }

    /// Whether the drive says that it cannot do what it was asked for at all.
    pub(crate) fn is_not_offered(error: &io::Error) -> bool {
        let answers = [Errno::NOTSUP, Errno::OPNOTSUPP, Errno::INVAL];
        let is = |answer: &Errno| error.raw_os_error() == Some(answer.raw_os_error());
        // An old kernel, or one that does not know the call.
        answers.iter().any(is) || (cfg!(not(target_os = "macos")) && is(&Errno::NOSYS))
    }

    /// Whether the drive says that it cannot be told to write everything down.
    /// The answers of `is_not_offered` say so as well.
    pub(crate) fn is_no_flush(error: &io::Error) -> bool {
        error.raw_os_error() == Some(Errno::NOTTY.raw_os_error())
    }

    /// Whether another app keeps the file to itself. Only Windows lets one.
    pub(crate) fn is_in_use(_: &io::Error) -> bool {
        false
    }

    /// Another way to have the drive write everything down, for those that
    /// refuse `File::sync_all`.
    pub(crate) fn second_flush(file: &File) -> io::Result<()> {
        Ok(rustix::fs::fsync(file)?)
    }

    /// Opens a file or folder to flush it.
    pub(crate) fn open_to_flush(path: &Path) -> io::Result<File> {
        File::open(path)
    }

    /// Opens a folder to flush it. A drive that does not offer this is no
    /// failure for the callers.
    pub(crate) fn open_folder(path: &Path) -> io::Result<File> {
        File::open(path)
    }

    /// Reads and writes `file` without keeping it in memory, so that reading it
    /// back asks the drive. Only makes the check better, so it may fail.
    pub(crate) fn keep_out_of_cache(file: &File) {
        #[cfg(target_os = "macos")]
        let _ = rustix::fs::fcntl_nocache(file, true);
        // Linux could only be told to forget what it has, which it may refuse
        // while the pages are not written down. After the flush it mostly does.
        #[cfg(not(target_os = "macos"))]
        let _ = rustix::fs::fadvise(file, 0, None, rustix::fs::Advice::DontNeed);
    }

    /// Fails if files cannot be added to the folder or taken out of it.
    pub(crate) fn can_change(folder: &Path) -> io::Result<()> {
        Ok(rustix::fs::access(
            folder,
            Access::WRITE_OK | Access::EXEC_OK,
        )?)
    }

    /// How many bytes are free for the user on the drive of `folder`.
    pub(crate) fn free_space(folder: &Path) -> Option<u64> {
        let drive = rustix::fs::statvfs(folder).ok()?;
        Some(drive.f_bavail.saturating_mul(drive.f_frsize))
    }

    /// With the time of creation, where the system lets an app set it.
    pub(crate) fn with_created(times: FileTimes, created: SystemTime) -> FileTimes {
        #[cfg(target_os = "macos")]
        let times = std::os::macos::fs::FileTimesExt::set_created(times, created);
        #[cfg(not(target_os = "macos"))]
        let _ = created;
        times
    }

    /// Whether `path` is in the Trash of the user or of a drive, by its name.
    pub(crate) fn is_in_trash(path: &Path) -> bool {
        #[cfg(target_os = "macos")]
        {
            let mut parts = path.components();
            parts.any(|part| part.as_os_str() == ".Trash" || part.as_os_str() == ".Trashes")
        }
        // A drive has `.Trash` with a folder for each user, or `.Trash-` with
        // the number of one.
        #[cfg(not(target_os = "macos"))]
        {
            let mut parts = path.components();
            let is_of_drive =
                parts.any(|part| part.as_os_str().as_encoded_bytes().starts_with(b".Trash"));
            is_of_drive || home_trash().is_some_and(|trash| path.starts_with(trash))
        }
    }

    /// The Trash of the user on Linux, which is where the desktops agreed on.
    #[cfg(not(target_os = "macos"))]
    pub(in crate::platform) fn home_trash() -> Option<std::path::PathBuf> {
        let data = std::env::var_os("XDG_DATA_HOME").map(std::path::PathBuf::from);
        let data = data.filter(|data| data.is_absolute());
        let data = data.or_else(|| Some(std::env::home_dir()?.join(".local/share")))?;
        Some(data.join("Trash"))
    }

    /// Every name that the drive takes will do.
    pub(crate) fn name_problem(_: &str) -> Option<&'static str> {
        None
    }

    /// The lock by which one instance of the app keeps another from a note.
    pub(crate) fn try_lock(file: &File) -> Result<(), std::fs::TryLockError> {
        file.try_lock()
    }

    /// Whether the user has locked the file or folder in the Finder: it can then
    /// be neither renamed nor deleted. Linux has such a mark only for the
    /// administrator, and refuses the rename itself.
    pub(crate) fn is_locked(metadata: &Metadata) -> bool {
        #[cfg(target_os = "macos")]
        {
            use std::os::macos::fs::MetadataExt;
            // UF_IMMUTABLE, UF_APPEND, and the same two set by the system.
            const LOCKED: u32 = 0x2 | 0x4 | 0x2_0000 | 0x4_0000;
            metadata.st_flags() & LOCKED != 0
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = metadata;
            false
        }
    }

    /// Copies extended attributes, such as Finder tags, as far as possible: the
    /// system keeps some of them to itself, and not every drive takes them all.
    pub(crate) fn copy_attributes(from: &File, to: &File) {
        use xattr::FileExt;
        for name in from.list_xattr().into_iter().flatten() {
            if let Ok(Some(value)) = from.get_xattr(&name) {
                let _ = to.set_xattr(&name, &value);
            }
        }
    }

    /// Why photos on the drive of `folder` are not moved or renamed, if they are
    /// not. macOS keeps the number of a file on every kind of drive that it
    /// knows. Linux makes up the numbers on FAT and exFAT, and can make up
    /// other ones for the same files while the drive is attached.
    pub(crate) fn refusal(folder: &Path) -> Option<&'static str> {
        #[cfg(target_os = "macos")]
        {
            let _ = folder;
            None
        }
        #[cfg(not(target_os = "macos"))]
        {
            refusal_of(rustix::fs::statfs(folder).ok()?.f_type as u64)
        }
    }

    /// The same for a kind of drive, as Linux numbers them.
    #[cfg(not(target_os = "macos"))]
    pub(in crate::platform) fn refusal_of(kind: u64) -> Option<&'static str> {
        const FAT: u64 = 0x4d44;
        const EXFAT: u64 = 0x2011_bab0;
        // A program of its own that stands between Linux and the drive, as
        // some systems have for exFAT and NTFS, or for other computers.
        const FUSE: u64 = 0x6573_5546;
        if [FAT, EXFAT].contains(&kind) {
            Some(
                "on a FAT or exFAT drive, Linux does not keep the numbers that files are told \
                 apart by, so nothing is moved or renamed there",
            )
        } else if kind == FUSE {
            Some(
                "this drive is attached through a helper program (FUSE), which does not \
                 promise to keep the numbers that files are told apart by, so nothing is moved \
                 or renamed there",
            )
        } else {
            None
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod sys {
    use std::fs::OpenOptions;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::{ERROR_LOCK_VIOLATION, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_NORMAL, FILE_BASIC_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FileBasicInfo,
        GetDiskFreeSpaceExW, GetFileInformationByHandle, GetFileInformationByHandleEx,
        GetVolumeInformationW, GetVolumePathNameW, LOCKFILE_EXCLUSIVE_LOCK,
        LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        SetFileAttributesW,
    };
    use windows::Win32::System::IO::OVERLAPPED;
    use windows::core::PCWSTR;

    use super::*;

    /// Takes away the mark of a temporary file, and every other mark.
    pub(super) fn unmark(path: &Path) -> io::Result<()> {
        let path = wide(path)?;
        // SAFETY: a string that ends with a zero and lives to the end of the call.
        unsafe { SetFileAttributesW(PCWSTR(path.as_ptr()), FILE_ATTRIBUTE_NORMAL).map_err(as_told) }
    }

    /// The path as Windows takes it without a limit on its length.
    pub(in crate::platform) fn wide(path: &Path) -> io::Result<Vec<u16>> {
        const SEPARATOR: u16 = b'\\' as u16;
        let path = std::path::absolute(path)?;
        let units: Vec<u16> = path.as_os_str().encode_wide().collect();
        if units.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let begins = |start: &str| units.starts_with(&start.encode_utf16().collect::<Vec<_>>());
        let (prefix, rest) = if begins(r"\\?\") || begins(r"\\.\") {
            ("", &units[..])
        } else if units.starts_with(&[SEPARATOR, SEPARATOR]) {
            (r"\\?\UNC\", &units[2..])
        } else {
            (r"\\?\", &units[..])
        };
        let mut wide: Vec<u16> = prefix.encode_utf16().collect();
        wide.extend_from_slice(rest);
        wide.push(0);
        Ok(wide)
    }

    /// The error with the number that Windows gave it, by which the rest of
    /// the app knows a taken name or a file in use. The crate for Windows hands
    /// it on wrapped in another number.
    fn as_told(error: windows::core::Error) -> io::Error {
        const FROM_WINDOWS: u32 = 0x8007_0000;
        let code = error.code().0 as u32;
        let number = if code & 0xffff_0000 == FROM_WINDOWS {
            code & 0xffff
        } else {
            code
        };
        io::Error::from_raw_os_error(number as i32)
    }

    fn handle(file: &File) -> HANDLE {
        HANDLE(file.as_raw_handle())
    }

    /// Opens whatever is at `path` only to ask about it, which Windows allows
    /// even while another app has it open for itself alone.
    fn open_to_ask(path: &Path, follows: bool) -> io::Result<File> {
        let mut flags = FILE_FLAG_BACKUP_SEMANTICS.0;
        if !follows {
            flags |= FILE_FLAG_OPEN_REPARSE_POINT.0;
        }
        OpenOptions::new()
            .access_mode(0)
            .custom_flags(flags)
            .open(path)
    }

    pub(crate) fn identity(path: &Path, _: &Metadata) -> io::Result<Identity> {
        ask(&open_to_ask(path, false)?)
    }

    pub(crate) fn identity_behind(path: &Path, _: &Metadata) -> io::Result<Identity> {
        ask(&open_to_ask(path, true)?)
    }

    pub(crate) fn identity_of(file: &File, _: &Metadata) -> io::Result<Identity> {
        ask(file)
    }

    fn ask(file: &File) -> io::Result<Identity> {
        let mut found = BY_HANDLE_FILE_INFORMATION::default();
        let mut times = FILE_BASIC_INFO::default();
        // SAFETY: the handle is open as long as `file` is borrowed, and both
        // structs are of the kind and size that is named.
        unsafe {
            GetFileInformationByHandle(handle(file), &mut found).map_err(as_told)?;
            GetFileInformationByHandleEx(
                handle(file),
                FileBasicInfo,
                (&raw mut times).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
            .map_err(as_told)?;
        }
        /// Windows counts in steps of 100 nanoseconds.
        const STEPS: i64 = 10_000_000;
        Ok(Identity {
            drive: found.dwVolumeSerialNumber.into(),
            number: u64::from(found.nFileIndexHigh) << 32 | u64::from(found.nFileIndexLow),
            links: found.nNumberOfLinks.into(),
            changed: (
                times.ChangeTime.div_euclid(STEPS),
                times.ChangeTime.rem_euclid(STEPS) * 100,
            ),
        })
    }

    /// Gives `from` the name `to` in one step, and fails with `AlreadyExists` if
    /// that is taken: without the flag for it, Windows replaces nothing. Nor
    /// does it copy to another drive. It is asked to write the name down before
    /// it answers.
    pub(crate) fn rename_unless_taken(from: &Path, to: &Path) -> io::Result<()> {
        // With the whole path given as here, Windows would take such a name.
        let name = to.file_name().and_then(|name| name.to_str());
        if name.is_none_or(|name| name_problem(name).is_some()) {
            return Err(io::ErrorKind::InvalidFilename.into());
        }
        // A second name of the file itself is taken too, but Windows would
        // answer that all went well, and leave both names.
        if std::fs::symlink_metadata(to).is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let (from, to) = (wide(from)?, wide(to)?);
        // SAFETY: both are strings that end with a zero and live to the end of
        // the call.
        unsafe {
            MoveFileExW(
                PCWSTR(from.as_ptr()),
                PCWSTR(to.as_ptr()),
                MOVEFILE_WRITE_THROUGH,
            )
            .map_err(as_told)?;
        }
        Ok(())
    }

    /// Whether the drive says that it cannot do what it was asked for at all.
    pub(crate) fn is_not_offered(error: &io::Error) -> bool {
        const INVALID_FUNCTION: i32 = 1;
        const NOT_SUPPORTED: i32 = 50;
        [INVALID_FUNCTION, NOT_SUPPORTED]
            .iter()
            .any(|answer| error.raw_os_error() == Some(*answer))
    }

    pub(crate) fn is_no_flush(_: &io::Error) -> bool {
        false
    }

    /// Whether another app has the file open and does not share it, or has
    /// locked a part of it.
    pub(crate) fn is_in_use(error: &io::Error) -> bool {
        const SHARING_VIOLATION: i32 = 32;
        const LOCK_VIOLATION: i32 = 33;
        [SHARING_VIOLATION, LOCK_VIOLATION]
            .iter()
            .any(|answer| error.raw_os_error() == Some(*answer))
    }

    /// Windows has one way only.
    pub(crate) fn second_flush(file: &File) -> io::Result<()> {
        file.sync_all()
    }

    /// Opens a file to flush it, for which Windows wants the right to write.
    /// A file that is marked as read-only is not opened so, which a camera
    /// does to the photos that it is told to protect. The mark is taken away
    /// for the moment of the opening: what is open stays so with it.
    pub(crate) fn open_to_flush(path: &Path) -> io::Result<File> {
        let open = || OpenOptions::new().write(true).open(path);
        let refused = match open() {
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => error,
            opened => return opened,
        };
        let Ok(mut mark) = std::fs::metadata(path).map(|found| found.permissions()) else {
            return Err(refused);
        };
        if !mark.readonly() {
            return Err(refused);
        }
        // On Windows this is the mark alone, and opens the file to nobody else.
        #[allow(clippy::permissions_set_readonly_false)]
        mark.set_readonly(false);
        std::fs::set_permissions(path, mark.clone())?;
        let opened = open();
        mark.set_readonly(true);
        std::fs::set_permissions(path, mark)?;
        opened
    }

    /// Windows does not say that a folder can be flushed, so the callers must
    /// not count on it: the name of a file is written down by the rename itself,
    /// see `rename_unless_taken`. Fails always.
    pub(crate) fn open_folder(_: &Path) -> io::Result<File> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Windows could be told when the file is opened, but then wants whole
    /// blocks of the drive read and written. Left out: the check reads the copy
    /// back either way, though perhaps from memory.
    pub(crate) fn keep_out_of_cache(_: &File) {}

    /// Windows says it only when it is tried.
    pub(crate) fn can_change(_: &Path) -> io::Result<()> {
        Ok(())
    }

    pub(crate) fn free_space(folder: &Path) -> Option<u64> {
        let folder = wide(folder).ok()?;
        let mut free = 0;
        // SAFETY: the string ends with a zero and lives to the end of the call.
        unsafe { GetDiskFreeSpaceExW(PCWSTR(folder.as_ptr()), Some(&mut free), None, None) }
            .ok()?;
        Some(free)
    }

    pub(crate) fn with_created(times: FileTimes, created: SystemTime) -> FileTimes {
        times.set_created(created)
    }

    /// Whether `path` is in the Recycle Bin of a drive, by its name.
    pub(crate) fn is_in_trash(path: &Path) -> bool {
        let mut parts = path.components();
        parts.any(|part| part.as_os_str().eq_ignore_ascii_case("$Recycle.Bin"))
    }

    /// What is wrong with the name of a file or folder for Windows, which
    /// keeps some names for devices, and drops dots and spaces at the end.
    pub(crate) fn name_problem(name: &str) -> Option<&'static str> {
        const DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
        let stem = name.split('.').next().unwrap_or_default().trim_end();
        let stem = stem.to_ascii_uppercase();
        let is_numbered = ["COM", "LPT"].iter().any(|port| {
            let number = stem.strip_prefix(port);
            number.is_some_and(|number| {
                [
                    "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "¹", "²", "³",
                ]
                .contains(&number)
            })
        });
        if DEVICES.contains(&stem.as_str()) || is_numbered {
            Some("Windows keeps this name for a device.")
        } else if name.ends_with(['.', ' ']) {
            Some("Windows takes no name that ends with a dot or a space.")
        } else if name.contains(['\\', '*', '?', '"', '<', '>', '|'])
            || name.chars().any(char::is_control)
        {
            Some("Windows takes none of \\ * ? \" < > | in a name.")
        } else {
            None
        }
    }

    /// The lock by which one instance of the app keeps another from a note. A
    /// lock of Windows keeps everyone else from reading what it covers, this
    /// app with another handle too; so it covers a place far behind the end
    /// of any note, and the note stays readable.
    pub(crate) fn try_lock(file: &File) -> Result<(), std::fs::TryLockError> {
        const FAR: u64 = 0x7fff_ffff_0000_0000;
        let mut place = OVERLAPPED::default();
        place.Anonymous.Anonymous.Offset = FAR as u32;
        place.Anonymous.Anonymous.OffsetHigh = (FAR >> 32) as u32;
        let flags = LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY;
        // SAFETY: the handle is open, and `place` lives until the call is over,
        // which does not go on in the background for a file opened like this.
        match unsafe { LockFileEx(handle(file), flags, None, 1, 0, &mut place) } {
            Ok(()) => Ok(()),
            Err(error) if error.code() == ERROR_LOCK_VIOLATION.to_hresult() => {
                Err(std::fs::TryLockError::WouldBlock)
            }
            Err(error) => Err(std::fs::TryLockError::Error(as_told(error))),
        }
    }

    /// A file that Windows marks as read-only can still be renamed.
    pub(crate) fn is_locked(_: &Metadata) -> bool {
        false
    }

    /// Windows keeps more about a file in streams beside its content, such as
    /// where it was downloaded from. They do not go along with a copy.
    pub(crate) fn copy_attributes(_: &File, _: &File) {}

    /// Why photos on the drive of `folder` are not moved or renamed, if they are
    /// not. On FAT and exFAT, Windows makes the number of a file from its place
    /// in the folder, and a rename can give it another one.
    pub(crate) fn refusal(folder: &Path) -> Option<&'static str> {
        let folder = wide(folder).ok()?;
        let mut root = [0; 512];
        let mut system = [0; 64];
        // SAFETY: the string ends with a zero, and the buffers are as long as
        // Windows is told.
        unsafe {
            GetVolumePathNameW(PCWSTR(folder.as_ptr()), &mut root).ok()?;
            GetVolumeInformationW(
                PCWSTR(root.as_ptr()),
                None,
                None,
                None,
                None,
                Some(&mut system),
            )
            .ok()?;
        }
        let length = system.iter().position(|unit| *unit == 0)?;
        refusal_of(&String::from_utf16_lossy(&system[..length]))
    }

    /// The same for a kind of drive, as Windows names them.
    pub(in crate::platform) fn refusal_of(system: &str) -> Option<&'static str> {
        let system = system.to_uppercase();
        if ["FAT", "FAT12", "FAT16", "FAT32", "EXFAT"].contains(&system.as_str()) {
            Some(
                "on a FAT or exFAT drive, Windows does not keep the numbers that files are told \
                 apart by, so nothing is moved or renamed there",
            )
        } else if system == "REFS" {
            // Its numbers are twice as long as what is read here, and the
            // half alone is not promised to tell every file from every other.
            Some(
                "on a ReFS drive, the numbers that files are told apart by are longer than \
                 this app reads them, so nothing is moved or renamed there",
            )
        } else {
            None
        }
    }
}

/// What the tests that close a folder rely on, for the stand-in of Windows.
#[cfg(all(test, windows))]
mod access_tests {
    use std::fs;

    use crate::access::set_access;

    #[test]
    fn a_closed_folder_holds_back_what_the_tests_count_on() {
        let folder = tempfile::tempdir().unwrap();
        let shoot = folder.path().join("shoot");
        fs::create_dir_all(shoot.join("inner")).unwrap();
        fs::write(shoot.join("a.jpg"), "photo").unwrap();
        fs::write(shoot.join("b.jpg"), "photo").unwrap();
        let mut wrong = Vec::new();
        let mut expect = |what: &str, is_refused: bool, must_be: bool| {
            if is_refused != must_be {
                wrong.push(format!("{what}: refused {is_refused}"));
            }
        };

        set_access(&shoot, 0o500);
        expect("read a file", fs::read(shoot.join("a.jpg")).is_err(), false);
        expect("list", fs::read_dir(&shoot).is_err(), false);
        expect(
            "new file",
            fs::write(shoot.join("new.jpg"), "x").is_err(),
            true,
        );
        expect(
            "new folder",
            fs::create_dir(shoot.join("new")).is_err(),
            true,
        );
        let renamed = fs::rename(shoot.join("a.jpg"), shoot.join("c.jpg"));
        expect("rename a file", renamed.is_err(), true);
        expect(
            "remove a file",
            fs::remove_file(shoot.join("b.jpg")).is_err(),
            true,
        );
        let renamed = fs::rename(shoot.join("inner"), shoot.join("other"));
        expect("rename a folder", renamed.is_err(), true);
        let out = fs::rename(shoot.join("a.jpg"), folder.path().join("a.jpg"));
        expect("move a file out", out.is_err(), true);
        let written = fs::OpenOptions::new().write(true).open(shoot.join("a.jpg"));
        expect("write into a file", written.is_err(), false);

        set_access(&shoot, 0o700);
        expect("read after", fs::read(shoot.join("a.jpg")).is_err(), false);
        expect(
            "new file after",
            fs::write(shoot.join("new.jpg"), "x").is_err(),
            false,
        );
        let renamed = fs::rename(shoot.join("a.jpg"), shoot.join("c.jpg"));
        expect("rename after", renamed.is_err(), false);

        set_access(&shoot, 0o000);
        expect("list a closed one", fs::read_dir(&shoot).is_err(), true);
        set_access(&shoot, 0o700);
        expect("list after", fs::read_dir(&shoot).is_err(), false);

        let privileges = std::process::Command::new("whoami").arg("/priv").output();
        let privileges = privileges.map(|it| String::from_utf8_lossy(&it.stdout).into_owned());
        assert!(wrong.is_empty(), "{wrong:#?}\n{privileges:?}");
    }
}
