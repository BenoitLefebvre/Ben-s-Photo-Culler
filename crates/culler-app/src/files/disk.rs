//! The steps on disk that moving, copying and renaming photos are made of.
//!
//! The files are somebody's originals. So no step overwrites a file, none
//! changes the content of one, and whatever is in doubt is refused with the
//! file left where it was. The one file that is ever deleted is the source of
//! a move to another drive, by `Placed::remove_source`. Besides that, only
//! what these steps made themselves goes away again: a temporary file, and an
//! empty file that claimed a name.
//!
//! What lasts: macOS numbers a drive when it is attached, so the number is
//! another one after it was plugged in again. Nothing here keeps it. File
//! numbers, sizes and times stay, and are what a file is recognized by later.
//!
//! On drives such as exFAT, macOS keeps extended attributes in a companion
//! `._NAME`, and moves and deletes it with its file. Nothing here touches one.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, File, FileTimes, Metadata};
use std::hash::{BuildHasher, Hasher as _, RandomState};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use blake3::{Hash, Hasher};
use culler_core::files::{self, Entry};
use culler_core::{composed_path, decomposed_path, file_name_key};
use tempfile::TempPath;

use crate::platform::file::{self, Identity};

/// How much is read and written at once.
const BLOCK: usize = 1024 * 1024;

/// Temporary files are named `.NAME.RANDOM.culler-tmp`. The random part is
/// longer than that of the files for saving sidecars, which are cleaned up by
/// their pattern: a copy of a sidecar must not be taken for one of those.
const SUFFIX: &str = ".culler-tmp";
const RANDOM: usize = 8;
/// The longest file name that every usual drive accepts, in bytes.
const LONGEST_NAME: usize = 255;

/// Longer than the steps in which any usual drive keeps times: two seconds on
/// FAT, one on HFS+. A file last changed longer ago than this cannot change
/// again without getting another time.
const COARSEST_TIME: Duration = Duration::from_secs(3);

/// The most that a time can be off after a drive has rounded it: the two
/// seconds of FAT. The finer steps of other drives are within that.
const ROUNDING: Duration = Duration::from_secs(2);
/// FAT stores local time without its zone. So a time can come back wrong by
/// the whole hours between two zones, or by the one of daylight saving.
const HOUR: Duration = Duration::from_secs(60 * 60);
const MOST_HOURS: u32 = 14;

/// Moments at which the tests step in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Moment {
    /// The worker is about to look for earlier work, noted at the path given.
    Look,
    /// The worker is about to take the next step, or to take one back. The path
    /// is that of the file as it is now.
    Step,
    /// Half of a line is in the journal. An error here counts as one of the
    /// drive.
    Noting,
    /// A line was written to the journal, or it was flushed.
    Noted,
    /// All is written to the temporary file, which is the path given.
    Copied,
    /// The temporary file has the right content.
    Verified,
    /// A file is about to get the name given. Comes a second time on drives
    /// where the name has to be claimed first.
    BeforeName,
    /// The source, which is the path given, is about to be checked for the
    /// last time and deleted.
    BeforeRemove,
    /// The drive is about to be told, before a source is deleted or for the
    /// journal, to write down the path given. An error here counts as the answer of the drive.
    /// Comes again if it refuses the best way, for the second best.
    Flush,
}

/// Lets the tests make a step fail, or change files at the worst moment.
pub(crate) type Hook<'a> = &'a dyn Fn(Moment, &Path) -> io::Result<()>;

/// Why a step was not done. The file is where it was.
#[derive(Debug)]
pub(crate) enum Problem {
    /// The name is taken.
    Exists,
    /// The folder or the whole drive is away. A single missing file is `Io`.
    Gone,
    Locked,
    /// Another app has the file open and does not share it.
    InUse,
    ReadOnly,
    /// The system does not keep, on this kind of drive, what files are told
    /// apart by. The reason is in words for the user.
    Unfit(&'static str),
    Full,
    /// The source changed since the work on it began.
    Changed,
    /// The copy does not have the content of its source, or is gone.
    Different,
    Stopped,
    Io(io::Error),
}

impl Problem {
    /// What `error` means. `paths` are those that it can be about: a drive
    /// that was pulled out answers with all kinds of errors, and is only
    /// recognized by a missing folder. So call this right after the error.
    pub(crate) fn new(error: io::Error, paths: &[&Path]) -> Self {
        if paths.iter().any(|path| is_missing(folder(path))) {
            return Self::Gone;
        }
        match error.kind() {
            _ if file::is_in_use(&error) => Self::InUse,
            ErrorKind::AlreadyExists => Self::Exists,
            ErrorKind::PermissionDenied => Self::Locked,
            ErrorKind::ReadOnlyFilesystem => Self::ReadOnly,
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Self::Full,
            _ => Self::Io(error),
        }
    }

    /// The reason in words for the user, to follow a colon. The text of an
    /// `io::Error` is left out, since it can hold the whole path.
    pub(crate) fn reason(&self) -> &'static str {
        match self {
            Self::Exists => "there is already a file with this name",
            Self::Gone => "its folder is missing, or the drive was disconnected",
            Self::Locked => "the file or its folder is read-only or locked",
            Self::InUse => "another app has the file open",
            Self::ReadOnly => "the drive is read-only",
            Self::Unfit(reason) => reason,
            Self::Full => "the drive is full",
            Self::Changed => "another app changed the file meanwhile",
            Self::Different => "the copy is not the same as the original",
            Self::Stopped => "it was stopped",
            // One of ours: the system's have a number.
            Self::Io(error) if error.raw_os_error().is_none() => match error.kind() {
                NOT_A_FILE => "it is a link or otherwise not a regular file",
                NOT_FLUSHED => "the drive cannot confirm that the copy is safely stored",
                DATE_LOST => "the drive of the copy did not keep the date of the file",
                NAME_IN_USE => "the temporary file needed for the copy is already there",
                ErrorKind::NotFound => "the file is no longer there",
                ErrorKind::InvalidFilename => "the system does not take this name",
                _ => "the drive reported an error, or was disconnected",
            },
            Self::Io(error) => match error.kind() {
                ErrorKind::NotFound => "the file is no longer there",
                ErrorKind::CrossesDevices => "it is on another drive",
                ErrorKind::FileTooLarge => "the file is too large for this kind of drive",
                _ => "the drive reported an error, or was disconnected",
            },
        }
    }

    /// Whether the files after this one would fail as well.
    pub(crate) fn ends_all(&self) -> bool {
        matches!(
            self,
            Self::Gone | Self::ReadOnly | Self::Unfit(_) | Self::Full | Self::Stopped
        )
    }
}

/// The kinds of the errors that these steps make themselves.
const NOT_A_FILE: ErrorKind = ErrorKind::InvalidInput;
const NOT_FLUSHED: ErrorKind = ErrorKind::Unsupported;
const DATE_LOST: ErrorKind = ErrorKind::InvalidData;
const NAME_IN_USE: ErrorKind = ErrorKind::ResourceBusy;

/// Whether the folder is away. One that this app may not look into is there.
fn is_missing(folder: &Path) -> bool {
    fs::metadata(folder).is_err_and(|error| error.kind() != ErrorKind::PermissionDenied)
}

/// Gives the file `from` the path `to` on the same drive, also if only the
/// case of the name changes. Fails with `AlreadyExists` if the name is taken,
/// and never overwrites.
///
/// What lasts: the file keeps its number, size and times, but not the time of
/// its last change of any kind (`ctime`). The new name survives a power cut
/// only once both folders were flushed, which is left to the caller, who may
/// have many files to rename. The drive may list the name in another form, see
/// `listed_names`.
///
/// After a crash the file has one name or the other on most drives. FAT and
/// exFAT cannot rename in one step without overwriting. There, a crash can
/// leave the file under its old name and an empty file under the new one,
/// which makes a second try fail with `AlreadyExists`. The caller's journal
/// must know both names, to recognize the empty file and remove it, but only
/// while the whole file is there under its old name. A power
/// cut can do more harm to these drives, which keep no journal of their own.
///
/// If the connection to a network drive breaks, an error can come although
/// the file has its new name. Look for it at both places then.
pub(crate) fn rename_with(from: &Path, to: &Path, hook: Hook) -> io::Result<()> {
    if !fs::symlink_metadata(from)?.is_file() {
        return Err(NOT_A_FILE.into());
    }
    hook(Moment::BeforeName, to)?;
    match file::rename_unless_taken(from, to) {
        Ok(()) => Ok(()),
        // HFS+ stores one form of accents, and takes the other for a clash.
        Err(error) if error.kind() == ErrorKind::AlreadyExists && is_other_spelling(from, to)? => {
            fs::rename(from, to)
        }
        // Drives such as exFAT cannot do this in one step.
        Err(error) if file::is_not_offered(&error) => rename_in_two_steps(from, to, hook),
        Err(error) => Err(error),
    }
}

/// Claims the name with an empty file, which fails if there is one already,
/// then renames over that. Another app that writes into the empty file just
/// between the last look at it and the rename would lose that. It would have
/// to open, within microseconds, a file that it did not make. A crash before
/// the rename leaves the empty file, see `rename_with`.
fn rename_in_two_steps(from: &Path, to: &Path, hook: Hook) -> io::Result<()> {
    // A change of case only: claiming the name would find the file itself.
    if is_other_spelling(from, to)? {
        return fs::rename(from, to);
    }
    let claim = Stamp::of_file(&File::create_new(to)?)?;
    let result = hook(Moment::BeforeName, to).and_then(|()| {
        if Stamp::of(to)? != claim {
            return Err(ErrorKind::AlreadyExists.into());
        }
        fs::rename(from, to)
    });
    // If `from` is gone, the rename may have happened despite the error, and
    // the empty file may be the one that was to be renamed.
    if result.is_err()
        && fs::symlink_metadata(from).is_ok()
        && Stamp::of(to).is_ok_and(|stamp| stamp == claim)
    {
        let _ = fs::remove_file(to);
    }
    result
}

/// Whether both paths are the same name in the same folder but for case and
/// the form of accents, and lead to the same file. A plain rename is safe
/// then. A file with several names does not count: there, a rename from one to
/// another does nothing, and reports success.
fn is_other_spelling(from: &Path, to: &Path) -> io::Result<bool> {
    let other = match fs::symlink_metadata(to) {
        Ok(other) => other,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let own = file::identity(from, &fs::symlink_metadata(from)?)?;
    Ok(own.is_same(&file::identity(to, &other)?)
        && own.links == 1
        && file_name_key(from) == file_name_key(to)
        && is_same_folder(folder(from), folder(to))?)
}

/// What tells one state of a file from another without reading it. All of it
/// lasts while the file is not touched, also if the drive is unplugged or the
/// file renamed, except the number of an empty file on FAT and exFAT. If a
/// network drive gives out new numbers, files look changed, and are left alone.
#[derive(Debug, Clone, PartialEq)]
struct Stamp {
    size: u64,
    modified: Option<SystemTime>,
    /// The number on its drive.
    file: u64,
    is_file: bool,
}

impl Stamp {
    fn new(metadata: &Metadata, identity: &Identity) -> Self {
        Self {
            size: metadata.len(),
            modified: metadata.modified().ok(),
            file: identity.number,
            is_file: metadata.is_file(),
        }
    }

    /// The stamp of the file at `path` itself, not of a link's target.
    fn of(path: &Path) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        Ok(Self::new(&metadata, &file::identity(path, &metadata)?))
    }

    fn at(path: &Path, metadata: &Metadata) -> io::Result<Self> {
        Ok(Self::new(metadata, &file::identity(path, metadata)?))
    }

    fn of_file(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        Ok(Self::new(&metadata, &file::identity_of(file, &metadata)?))
    }

    /// Whether a file looked up later is still this one, unchanged. For an
    /// empty file the number does not count, and there is nothing to lose.
    fn still_fits(&self, later: &Self) -> bool {
        let file = if self.size == 0 {
            self.file
        } else {
            later.file
        };
        *self
            == Self {
                file,
                ..later.clone()
            }
    }
}

/// The file that is copied, as it was when that began.
struct Source {
    path: PathBuf,
    stamp: Stamp,
    /// When anything about it changed last. Shows a change even if an app sets
    /// the other time back, on drives that keep both. A rename changes it.
    changed: (i64, i64),
    /// Whether another change will show in the times.
    is_settled: bool,
}

impl Source {
    fn look(path: &Path, metadata: &Metadata) -> io::Result<Self> {
        let identity = file::identity(path, metadata)?;
        let stamp = Stamp::new(metadata, &identity);
        let age = stamp.modified.and_then(|time| time.elapsed().ok());
        Ok(Self {
            path: path.to_owned(),
            // A time in the future says nothing.
            is_settled: age.is_some_and(|age| age > COARSEST_TIME),
            stamp,
            changed: identity.changed,
        })
    }

    /// Fails unless the file is as it was. Reads it again if its times cannot
    /// tell.
    fn check(&self, hash: Hash) -> Result<(), Problem> {
        let failed = |error| Problem::new(error, &[&self.path]);
        if !self.is_settled && hash_of(&self.path, &AtomicBool::new(false))? != hash {
            return Err(Problem::Changed);
        }
        let metadata = fs::symlink_metadata(&self.path).map_err(failed)?;
        let identity = file::identity(&self.path, &metadata).map_err(failed)?;
        if !self.stamp.still_fits(&Stamp::new(&metadata, &identity))
            || identity.changed != self.changed
        {
            return Err(Problem::Changed);
        }
        Ok(())
    }
}

/// A verified copy that does not have its name yet. The temporary file is
/// deleted when this is dropped; after a crash it stays, and the caller's
/// journal has to know its name.
///
/// What lasts: all of it, also if a drive is unplugged and comes back at the
/// same path. Whether both files are still as they were is checked again when
/// the copy gets its name.
pub(crate) struct Copied<'a> {
    source: Source,
    to: PathBuf,
    temporary: TempPath,
    stamp: Stamp,
    hash: Hash,
    hook: Hook<'a>,
}

/// A new name for the hidden temporary file that becomes the copy `to`. Only
/// a name: nothing is made. So the caller can write it into a journal first,
/// then hand it to `copy`. Take a new one for each copy.
///
/// After a crash, a temporary file that the journal names may be deleted only
/// while its source is still there, whole. If the source is gone, this is the
/// ONLY copy, and must get its name instead: a power cut can undo the rename
/// to `to` and yet keep the deletion of the source, which is on another drive.
pub(crate) fn temporary_path(to: &Path) -> PathBuf {
    let random = RandomState::new().build_hasher().finish() as u32;
    to.with_file_name(format!("{}{random:08x}{SUFFIX}", temporary_prefix(to)))
}

/// Copies the file `from` to the file `temporary`, a name from
/// `temporary_path(to)`, and reads that back to compare it, from the drive
/// itself if macOS can be told to. `bytes` hears how many more were written;
/// reading them back takes about as long again. `stop` is heeded after each
/// block. An existing file at `temporary` is left alone.
///
/// Permissions, times and extended attributes such as Finder tags go along as
/// far as the other drive can keep them. Whether a file is locked does not.
pub(crate) fn copy<'a>(
    from: &Path,
    to: &Path,
    temporary: &Path,
    stop: &AtomicBool,
    bytes: &dyn Fn(u64),
    hook: Hook<'a>,
) -> Result<Copied<'a>, Problem> {
    let from_failed = |error| Problem::new(error, &[from]);
    let to_failed = |error| Problem::new(error, &[to]);

    let metadata = fs::symlink_metadata(from).map_err(from_failed)?;
    if !metadata.is_file() {
        return Err(from_failed(NOT_A_FILE.into()));
    }
    let source = Source::look(from, &metadata).map_err(from_failed)?;
    // `place` decides. This only saves the time for a copy in vain.
    match fs::symlink_metadata(to) {
        Ok(_) => return Err(Problem::Exists),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(to_failed(error)),
    }

    let mut reader = File::open(from).map_err(from_failed)?;
    let (mut writer, temporary) = create_temporary(temporary).map_err(to_failed)?;
    file::keep_out_of_cache(&reader);
    file::keep_out_of_cache(&writer);
    let mut hasher = Hasher::new();
    let mut size = 0;
    for_each_block(&mut reader, from, stop, |block| {
        size += block.len() as u64;
        if size > source.stamp.size {
            return Err(Problem::Changed);
        }
        hasher.update(block);
        writer.write_all(block).map_err(to_failed)?;
        bytes(block.len() as u64);
        Ok(())
    })?;
    let hash = hasher.finalize();
    flush(&writer).map_err(to_failed)?;
    hook(Moment::Copied, &temporary).map_err(to_failed)?;

    if hash_of(&temporary, stop)? != hash {
        return Err(Problem::Different);
    }
    hook(Moment::Verified, &temporary).map_err(to_failed)?;

    let metadata = reader.metadata().map_err(from_failed)?;
    // The path may lead to another file by now, or have done so when opened.
    if !source
        .stamp
        .still_fits(&Stamp::of_file(&reader).map_err(from_failed)?)
    {
        return Err(Problem::Changed);
    }
    file::copy_attributes(&reader, &writer);
    let _ = writer.set_permissions(metadata.permissions());
    copy_times(&metadata, &writer);
    #[cfg(test)]
    round_time(&temporary, &writer);
    flush(&writer).map_err(to_failed)?;
    let written = Stamp::of_file(&writer).map_err(to_failed)?;
    drop(writer);
    source.check(hash)?;
    // As the drive gives it back, which may round the times.
    let stamp = Stamp::of(&temporary).map_err(to_failed)?;
    let is_other = stamp.file != written.file && stamp.size > 0;
    if is_other || stamp.size != source.stamp.size {
        return Err(Problem::Different);
    }
    Ok(Copied {
        source,
        to: to.to_owned(),
        temporary,
        stamp,
        hash,
        hook,
    })
}

impl<'a> Copied<'a> {
    /// The number of the file on its drive, which it keeps when it gets its name,
    /// unless it is empty.
    pub(crate) fn number(&self) -> u64 {
        self.stamp.file
    }

    /// Gives the copy its name, unless that is taken by now or one of the two
    /// files changed. On an error there is no copy, with one exception: a
    /// network drive can report an error although the file has its new name.
    /// The complete copy is there then, and the source as well.
    ///
    /// What lasts: as for `rename_with`, the name survives a power cut only
    /// once the folder was flushed. `Placed::remove_source` does that itself.
    pub(crate) fn place(self) -> Result<Placed<'a>, Problem> {
        self.source.check(self.hash)?;
        check_copy(&self.temporary, &self.stamp)?;
        rename_with(&self.temporary, &self.to, self.hook)
            .map_err(|error| Problem::new(error, &[&self.to]))?;
        // There is nothing left under the temporary name.
        let _ = self.temporary.keep();
        Ok(Placed {
            source: self.source,
            to: self.to,
            stamp: self.stamp,
            hash: self.hash,
            hook: self.hook,
        })
    }
}

/// A verified copy under its own name, with the source still there.
///
/// What lasts: all of it, also if a drive is unplugged and comes back at the
/// same path.
pub(crate) struct Placed<'a> {
    source: Source,
    to: PathBuf,
    stamp: Stamp,
    hash: Hash,
    hook: Hook<'a>,
}

impl Placed<'_> {
    /// Deletes the source for good, which makes a move of the copy. This is
    /// the only place where a photo is deleted. Refused, with both files left
    /// alone, if `can_remove_source` finds a reason, which it is asked here
    /// again.
    pub(crate) fn remove_source(&self) -> Result<(), Problem> {
        let from = &self.source.path;
        let from_failed = |error| Problem::new(error, &[from]);
        (self.hook)(Moment::BeforeRemove, from).map_err(from_failed)?;
        self.can_remove_source()?;
        remove(from).map_err(from_failed)
    }

    /// Makes every check of `remove_source` and deletes nothing, so that all
    /// files of one photo can be checked before the first source goes. Refuses
    /// unless the copy is still the verified one and has the date of the
    /// source, the drive has written down the copy, and its name where the
    /// drive can, and the source has not changed since it was read.
    ///
    /// What lasts: that the copy is written down, while nobody changes it. For
    /// the rest this is only the state of the moment. Until the removal,
    /// another app can still change, move or delete either file, and a drive
    /// can go away; `remove_source` looks again and refuses then. Not found
    /// here is a source that is locked or in a folder that cannot be written:
    /// its removal fails, and both files stay.
    pub(crate) fn can_remove_source(&self) -> Result<(), Problem> {
        let from = &self.source.path;
        let from_failed = |error| Problem::new(error, &[from]);
        let to_failed = |error| Problem::new(error, &[&self.to]);
        if !is_same_time(self.source.stamp.modified, self.stamp.modified) {
            return Err(to_failed(DATE_LOST.into()));
        }
        check_copy(&self.to, &self.stamp)?;
        // The copy and its name must outlast a power cut before the source
        // goes. It is not certain that every drive writes the name with the
        // folder alone. Some network drives cannot be asked to flush a folder
        // at all. That is no failure; any other answer is.
        for (path, is_required) in [(self.to.as_path(), true), (folder(&self.to), false)] {
            let ask = || (self.hook)(Moment::Flush, path);
            let opened = match is_required {
                true => file::open_to_flush(path),
                false => file::open_folder(path),
            };
            let is_flushed = match opened {
                // The system has no way to ask this of a folder.
                Err(error) if !is_required && is_ours(&error, ErrorKind::Unsupported) => false,
                opened => opened
                    .and_then(|file| flush_with(&file, &ask))
                    .map_err(to_failed)?,
            };
            if is_required && !is_flushed {
                return Err(to_failed(NOT_FLUSHED.into()));
            }
        }
        self.source.check(self.hash)?;
        check_copy(&self.to, &self.stamp)?;
        let own = identity(from).map_err(from_failed)?;
        let copy = identity(&self.to).map_err(to_failed)?;
        if own.is_same(&copy) {
            return Err(Problem::Exists);
        }
        Ok(())
    }
}

/// Removes the file. On exFAT, macOS finds it for this only by the form of
/// accents in which it was named, which nobody can tell: the drive lists the
/// other one. For everything else either form will do.
pub(crate) fn remove(path: &Path) -> io::Result<()> {
    let Err(error) = fs::remove_file(path) else {
        return Ok(());
    };
    let (Some(name), ErrorKind::NotFound) = (path.file_name(), error.kind()) else {
        return Err(error);
    };
    let own = identity(path)?;
    for form in [composed_path, decomposed_path] {
        let other = path.with_file_name(form(Path::new(name)));
        let is_it = identity(&other).is_ok_and(|other| own.is_same(&other));
        if is_it && fs::remove_file(&other).is_ok() {
            return Ok(());
        }
    }
    Err(error)
}

/// Takes the file `to` for a copy of `from` if both have the same content, after
/// a crash. All that `copy` and `place` find out is found out here by reading
/// both, so the source can be removed by the same checks.
pub(crate) fn compare<'a>(from: &Path, to: &Path, hook: Hook<'a>) -> Result<Placed<'a>, Problem> {
    let metadata = fs::symlink_metadata(from).map_err(|e| Problem::new(e, &[from]))?;
    let copy = fs::symlink_metadata(to).map_err(|e| Problem::new(e, &[to]))?;
    if !metadata.is_file() || !copy.is_file() {
        return Err(Problem::Io(NOT_A_FILE.into()));
    }
    let source = Source::look(from, &metadata).map_err(|e| Problem::new(e, &[from]))?;
    let stamp = Stamp::at(to, &copy).map_err(|e| Problem::new(e, &[to]))?;
    let stop = AtomicBool::new(false);
    if stamp.size != source.stamp.size {
        return Err(Problem::Different);
    }
    let hash = hash_of(from, &stop)?;
    if hash_of(to, &stop)? != hash {
        return Err(Problem::Different);
    }
    source.check(hash)?;
    check_copy(to, &stamp)?;
    Ok(Placed {
        source,
        to: to.to_owned(),
        stamp,
        hash,
        hook,
    })
}

/// Fails unless the copy at `path` is as `stamp` says.
fn check_copy(path: &Path, stamp: &Stamp) -> Result<(), Problem> {
    match Stamp::of(path).map_err(|error| Problem::new(error, &[path])) {
        Ok(now) if stamp.still_fits(&now) => Ok(()),
        Err(Problem::Io(error)) if error.kind() != ErrorKind::NotFound => Err(Problem::Io(error)),
        Ok(_) | Err(Problem::Io(_)) => Err(Problem::Different),
        Err(problem) => Err(problem),
    }
}

/// Reads `file` to its end, in blocks that are full but for the last.
fn for_each_block(
    file: &mut File,
    path: &Path,
    stop: &AtomicBool,
    mut use_block: impl FnMut(&[u8]) -> Result<(), Problem>,
) -> Result<(), Problem> {
    let mut block = vec![0; BLOCK];
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(Problem::Stopped);
        }
        let length = fill(file, &mut block).map_err(|error| Problem::new(error, &[path]))?;
        if length == 0 {
            return Ok(());
        }
        use_block(&block[..length])?;
    }
}

/// Reads until `block` is full or the file ends. Returns how much it read.
fn fill(file: &mut impl Read, block: &mut [u8]) -> io::Result<usize> {
    let mut length = 0;
    while length < block.len() {
        match file.read(&mut block[length..]) {
            Ok(0) => break,
            Ok(more) => length += more,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(length)
}

/// The hash of the file's content, read from the drive if possible.
fn hash_of(path: &Path, stop: &AtomicBool) -> Result<Hash, Problem> {
    let mut file = File::open(path).map_err(|error| Problem::new(error, &[path]))?;
    file::keep_out_of_cache(&file);
    let mut hasher = Hasher::new();
    for_each_block(&mut file, path, stop, |block| {
        hasher.update(block);
        Ok(())
    })?;
    Ok(hasher.finalize())
}

/// Has the drive itself write everything down. Where it cannot be told to, as
/// on a network drive, at least everything is sent there. Returns whether one
/// of the two was done: some drives can do neither.
pub(crate) fn flush(file: &File) -> io::Result<bool> {
    flush_with(file, &|| Ok(()))
}

/// `ask` comes before each of the two ways, and can fail in its place.
pub(crate) fn flush_with(file: &File, ask: &dyn Fn() -> io::Result<()>) -> io::Result<bool> {
    let ways: [&dyn Fn() -> io::Result<()>; 2] =
        [&|| file.sync_all(), &|| file::second_flush(file)];
    for way in ways {
        match ask().and_then(|()| way()) {
            Ok(()) => return Ok(true),
            Err(error) if is_unsupported(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

fn is_unsupported(error: &io::Error) -> bool {
    file::is_not_offered(error) || file::is_no_flush(error)
}

fn create_temporary(path: &Path) -> io::Result<(File, TempPath)> {
    let file = File::create_new(path).map_err(|error| match error.kind() {
        // Not the name that the user asked for.
        ErrorKind::AlreadyExists => NAME_IN_USE.into(),
        _ => error,
    })?;
    // Only now, since it deletes the file when dropped.
    Ok((file, TempPath::try_from_path(path)?))
}

/// What the names of the temporary files for `to` begin with.
fn temporary_prefix(to: &Path) -> String {
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    let room = LONGEST_NAME - "..".len() - RANDOM - SUFFIX.len();
    format!(".{}.", &name[..name.floor_char_boundary(room)])
}

/// Copies the times of the last change and, on macOS, of the creation.
fn copy_times(from: &Metadata, to: &File) {
    let Ok(modified) = from.modified() else {
        return;
    };
    let times = FileTimes::new().set_modified(modified);
    let is_done = from
        .created()
        .is_ok_and(|created| to.set_times(file::with_created(times, created)).is_ok());
    if !is_done {
        let _ = to.set_times(times);
    }
}

/// The stand-in for another drive keeps only every other second, if there is a file
/// beside it that says so.
#[cfg(test)]
fn round_time(path: &Path, file: &File) {
    let folder = path.parent().unwrap();
    if folder.ends_with("other drive") && folder.with_file_name("drive rounds").exists() {
        let modified = file.metadata().unwrap().modified().unwrap();
        let since = modified.duration_since(SystemTime::UNIX_EPOCH).unwrap();
        let since = Duration::from_secs(since.as_secs().div_ceil(2) * 2);
        file.set_modified(SystemTime::UNIX_EPOCH + since).unwrap();
    }
}

/// Whether `copy` can be the time `source` as another drive keeps it.
fn is_same_time(source: Option<SystemTime>, copy: Option<SystemTime>) -> bool {
    let (Some(source), Some(copy)) = (source, copy) else {
        return false;
    };
    let apart = match source.duration_since(copy) {
        Ok(apart) => apart,
        Err(error) => error.duration(),
    };
    (0..=MOST_HOURS).any(|hours| apart.abs_diff(HOUR * hours) <= ROUNDING)
}

/// The files in a folder, hidden ones too, with their names as the drive
/// lists them. Leaves out folders, and the `._` companions: they are no files
/// of their own and never in the way of one. Fails rather than leave out
/// anything else.
///
/// What lasts: nothing. Another app may add a file at any moment. Of the two
/// numbers in `Entry::file`, that of the drive is another one when it is plugged
/// in again.
pub(crate) fn list(folder: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_name().as_encoded_bytes().starts_with(b"._") {
            continue;
        }
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if !metadata.is_dir() {
            let path = entry.path();
            let identity = match file::identity(&path, &metadata) {
                Ok(identity) => identity,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            entries.push(Entry {
                path,
                size: metadata.len(),
                modified: metadata.modified()?,
                file: (identity.drive, identity.number),
                is_link: metadata.is_symlink(),
            });
        }
    }
    Ok(entries)
}

/// What the file at `path` is recognized by later. Fails if it is not a regular
/// file.
pub(crate) fn stamp(path: &Path) -> io::Result<files::Stamp> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() {
        return Err(NOT_A_FILE.into());
    }
    Ok(files::Stamp {
        size: metadata.len(),
        modified: metadata.modified()?,
        number: file::identity(path, &metadata)?.number,
    })
}

/// Whether a file looked up later is still the same one, unchanged. For an empty
/// file the number does not count: some drives do not keep it.
pub(crate) fn is_same_state(before: &files::Stamp, now: &files::Stamp) -> bool {
    let is_file = before.number == now.number || before.size == 0;
    is_file && before.size == now.size && before.modified == now.modified
}

/// Fails if the user has locked the file or folder in the Finder: it can then be
/// neither renamed nor deleted.
pub(crate) fn check_unlocked(path: &Path) -> Result<(), Problem> {
    let metadata = fs::symlink_metadata(path).map_err(|error| Problem::new(error, &[path]))?;
    match file::is_locked(&metadata) {
        true => Err(Problem::Locked),
        false => Ok(()),
    }
}

/// Fails if files cannot be added to the folder or taken out of it.
///
/// What lasts: nothing, but a folder is seldom locked while work goes on.
pub(crate) fn check_writable(folder: &Path) -> Result<(), Problem> {
    let inside = folder.join("x");
    let failed = |error| Problem::new(error, &[&inside]);
    file::can_change(folder).map_err(failed)?;
    check_unlocked(folder)?;
    match file::refusal(folder) {
        Some(reason) => Err(Problem::Unfit(reason)),
        None => Ok(()),
    }
}

/// Gives a folder another name in the same place. Fails with `AlreadyExists` if
/// the name is taken.
pub(crate) fn rename_folder(from: &Path, to: &Path, hook: Hook) -> io::Result<()> {
    let own = fs::symlink_metadata(from)?;
    if !own.is_dir() {
        return Err(ErrorKind::NotADirectory.into());
    }
    let own = file::identity(from, &own)?;
    hook(Moment::BeforeName, to)?;
    // The other name can be the same but for case or accents.
    let is_free = || match identity(to) {
        Ok(other) => own.is_same(&other),
        Err(error) => error.kind() == ErrorKind::NotFound,
    };
    match file::rename_unless_taken(from, to) {
        Ok(()) => Ok(()),
        // Some drives cannot do it in one step. All that a plain rename could
        // replace, between the look and the rename, is an empty folder.
        Err(error)
            if (error.kind() == ErrorKind::AlreadyExists || file::is_not_offered(&error))
                && is_free() =>
        {
            fs::rename(from, to)
        }
        Err(error) if file::is_not_offered(&error) => Err(ErrorKind::AlreadyExists.into()),
        Err(error) => Err(error),
    }
}

/// Whether both paths lead to the same folder, by whatever links and
/// spellings. Fails if one is not a folder.
///
/// What lasts: the answer, until a folder is moved or a drive unplugged. Both
/// are looked up now, and the numbers they are compared by are not kept.
pub(crate) fn is_same_folder(a: &Path, b: &Path) -> io::Result<bool> {
    let (found_a, found_b) = (fs::metadata(a)?, fs::metadata(b)?);
    if !found_a.is_dir() || !found_b.is_dir() {
        return Err(ErrorKind::NotADirectory.into());
    }
    let (a, b) = (
        file::identity_behind(a, &found_a)?,
        file::identity_behind(b, &found_b)?,
    );
    Ok(a.is_same(&b))
}

/// Whether both paths, which must exist, lead to the same drive, so that a
/// file can be renamed from one to the other. Two volumes on one disk are two
/// drives here.
///
/// What lasts: the answer, until a drive is unplugged. Ask again before each
/// piece of work.
pub(crate) fn is_same_drive(a: &Path, b: &Path) -> io::Result<bool> {
    // A stand-in for another drive.
    #[cfg(test)]
    if a.ends_with("other drive") != b.ends_with("other drive") {
        return Ok(false);
    }
    let drive = |path| Ok::<_, io::Error>(file::identity_behind(path, &fs::metadata(path)?)?.drive);
    Ok(drive(a)? == drive(b)?)
}

/// What the file at `path` itself is told apart by, not what a link leads to.
fn identity(path: &Path) -> io::Result<Identity> {
    file::identity(path, &fs::symlink_metadata(path)?)
}

/// Whether the error is one that these steps or the layer below made
/// themselves: the system's have a number.
fn is_ours(error: &io::Error, kind: ErrorKind) -> bool {
    error.raw_os_error().is_none() && error.kind() == kind
}

/// Each path with the name in the form in which its drive lists it, which can
/// differ in case and in the form of accents. A path that is not found stays
/// as it is.
///
/// What lasts: the form, until the file is renamed.
pub(crate) fn listed_names(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut folders = HashMap::new();
    let mut listed = |path: &PathBuf| {
        let own = path.file_name()?;
        let names = folders
            .entry(folder(path).to_owned())
            .or_insert_with_key(|folder| names_in(folder));
        let alike = names.get(&file_name_key(path))?;
        if alike.iter().any(|name| name == own) {
            return None;
        }
        let own = identity(path).ok()?;
        alike
            .iter()
            .map(|name| path.with_file_name(name))
            .find(|other| identity(other).is_ok_and(|other| own.is_same(&other)))
    };
    paths
        .iter()
        .map(|path| listed(path).unwrap_or_else(|| path.clone()))
        .collect()
}

/// The names in a folder by the form in which they are compared.
fn names_in(folder: &Path) -> HashMap<String, Vec<OsString>> {
    let mut names = HashMap::<_, Vec<_>>::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name();
        names
            .entry(file_name_key(Path::new(&name)))
            .or_default()
            .push(name);
    }
    names
}

pub(crate) fn folder(path: &Path) -> &Path {
    path.parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

#[cfg(test)]
mod everywhere;
// They make drives, links, attributes and errors as only unix has them.
// These checks are written for the drives of the Mac: errors by their unix
// numbers, links, tags and the numbers of files. `everywhere` has those that
// every system must pass.
#[cfg(all(test, target_os = "macos"))]
mod tests;
