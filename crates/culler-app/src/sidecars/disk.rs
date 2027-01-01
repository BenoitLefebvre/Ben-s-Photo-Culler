//! Reads one sidecar and replaces it safely.
//!
//! A sidecar holds edits by other apps, which may write it at any moment. So
//! every save starts from the bytes on disk, prepares the new file beside the
//! old one, and starts again if the old one changed meanwhile.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime};

use chrono::{Local, SecondsFormat};
use culler_core::composed_path;
use culler_xmp::{Change, XmpData, XmpError, apply, parse};
use tempfile::{NamedTempFile, TempPath};

use super::{Expected, Owner};
use crate::files::{Seen, remove};
use crate::platform::file::{copy_attributes, is_in_use, open_folder};

/// How often to start again when another app keeps changing the file.
const ATTEMPTS: u32 = 5;
/// The first pause between attempts. Later ones are longer. All together must
/// stay under half a second, since other sidecars wait meanwhile.
const PAUSE: Duration = Duration::from_millis(40);

const LARGEST: u64 = culler_core::LARGEST_SIDECAR;

/// Temporary files are named `.NAME.xmp.RANDOM.culler-tmp`, so that two
/// writers never touch each other's.
const SUFFIX: &str = ".culler-tmp";
const RANDOM: usize = 6;
/// The longest file name that every usual drive accepts, in bytes.
const LONGEST_NAME: usize = 255;
/// The age at which a temporary file must come from a crash.
const LEFTOVER_AGE: Duration = Duration::from_secs(60 * 60);

/// Moments at which the tests step in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Step {
    /// A save has read the file but not used it.
    BeforeApply,
    /// A save has everything ready but the replacement of the file.
    BeforeCommit,
    /// A load has read the file but not used it.
    AfterLoad,
}

/// Why a sidecar could not be read or saved.
#[derive(Debug)]
pub(super) enum Problem {
    Xmp(XmpError),
    Io(io::Error),
    Link,
    NotAFile,
    /// It has more than [`LARGEST`].
    TooLarge,
    /// The photo has no sidecar of its own, and this one that may be its cannot be
    /// used for the reason given.
    Shared(PathBuf, Box<Problem>),
    /// It could not be read, and can be now. The folder has to be read again.
    Readable,
    /// The file changed during every attempt.
    Busy,
    /// Another app has the file open and does not share it, as Windows allows.
    InUse,
    /// The file has no content, but had some a moment ago or is about to.
    Emptied,
    /// The file belongs to another photo.
    Foreign,
    /// The photo is no longer there, although its folder is.
    PhotoGone,
    /// The file does not say what the change expects.
    Overtaken,
    /// Something was not found, although the folder is there.
    TemporaryGone,
    /// A panic: a mistake in this app.
    Internal,
}

impl From<XmpError> for Problem {
    fn from(error: XmpError) -> Self {
        Self::Xmp(error)
    }
}

impl From<io::Error> for Problem {
    fn from(error: io::Error) -> Self {
        match is_in_use(&error) {
            true => Self::InUse,
            false => Self::Io(error),
        }
    }
}

impl Problem {
    /// The reason in words for the user, to follow a colon. The text of an
    /// `io::Error` is left out, since it can hold the whole path.
    pub(super) fn reason(&self) -> &'static str {
        match self {
            Self::Xmp(XmpError::Malformed(_)) => "the file is damaged",
            Self::Xmp(XmpError::Encoding) => "its text is not encoded as UTF-8",
            Self::Xmp(XmpError::Unsupported(_)) => {
                "a value in it, or the new value, is in a form this app does not support"
            }
            Self::Link => "it is a link to another file",
            Self::NotAFile => "it is not a regular file",
            Self::TooLarge => "the file is too large for a sidecar",
            Self::Shared(_, problem) => problem.reason(),
            Self::Readable => crate::words::own("it can be read again; press Cmd + R first"),
            Self::Busy => "another app keeps changing the file",
            Self::InUse => "another app has the file open",
            Self::Emptied => "the file was just emptied, and another app may be saving it",
            Self::Foreign => "it belongs to another photo",
            Self::PhotoGone => "the photo was moved, renamed or deleted",
            Self::Overtaken => "another app has changed it meanwhile",
            Self::TemporaryGone => "another app removed the temporary file needed for it",
            Self::Internal => "this app made an internal error",
            Self::Io(error) => match error.kind() {
                ErrorKind::NotFound => "its folder is missing, or the drive was disconnected",
                ErrorKind::PermissionDenied => "the file or its folder is read-only or locked",
                ErrorKind::ReadOnlyFilesystem => "the drive is read-only",
                ErrorKind::StorageFull | ErrorKind::QuotaExceeded => "the drive is full",
                _ => "the drive reported an error, or was disconnected",
            },
        }
    }
}

/// The content of a sidecar, and in which state the file has it. `None` if there
/// is no file, or the drive has no times.
pub(super) type Content = (XmpData, Option<Seen>);

/// What a save has written, and what was there before: nothing if there was no file.
pub(super) struct Written {
    pub content: Content,
    pub before_save: XmpData,
}

/// Reads a sidecar for display. Waits a little if another app seems to be
/// writing it.
pub(super) fn load(
    path: &Path,
    empty_age: Duration,
    hook: &dyn Fn(Step),
) -> Result<Content, Problem> {
    let mut last = Problem::Emptied;
    for attempt in 0..ATTEMPTS {
        thread::sleep(PAUSE * attempt);
        let result = read(path, empty_age);
        hook(Step::AfterLoad);
        // Programs that copy or check files have one open for a moment only.
        match result {
            Err(Problem::Emptied) => last = Problem::Emptied,
            Err(Problem::InUse) => last = Problem::InUse,
            result => return result,
        }
    }
    Err(last)
}

/// Reads a sidecar once. A missing one is empty, unless its folder is missing
/// too: then nothing is known about it. One without a single byte is empty if
/// it has been so for `empty_age`.
pub(super) fn read(path: &Path, empty_age: Duration) -> Result<Content, Problem> {
    let version = match read_version(path) {
        Err(Problem::Io(error)) if error.kind() == ErrorKind::NotFound => {
            fs::metadata(folder(path))?;
            return Ok((XmpData::default(), None));
        }
        result => result?,
    };
    let data = match version.content(empty_age)? {
        Some(bytes) => parse(bytes)?,
        None => XmpData::default(),
    };
    Ok((data, version.stamp.seen()))
}

fn read_version(path: &Path) -> Result<Version, Problem> {
    if !fs::metadata(path)?.is_file() {
        return Err(Problem::NotAFile);
    }
    Version::read(&File::open(path)?)
}

/// What is in `file`, unless that is too much for a sidecar.
pub(super) fn read_all(file: &File) -> Result<Vec<u8>, Problem> {
    let mut bytes = Vec::new();
    // It can grow while it is read.
    if file.metadata()?.len() <= LARGEST {
        file.take(LARGEST + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 <= LARGEST {
            return Ok(bytes);
        }
    }
    Err(Problem::TooLarge)
}

/// Applies `change` to the sidecar at `path`, and returns its new content. Also what
/// of `change` was left out, because the very content that would be replaced does not
/// say what is `expected`: then somebody else has changed it, which counts for more.
/// On an error the sidecar is as it was. For `empty_age`, see `read`.
pub(super) fn save(
    path: &Path,
    owner: &Owner,
    (change, expected): (&Change, &Expected),
    empty_age: Duration,
    hook: &dyn Fn(Step),
) -> Result<(Written, Change), Problem> {
    let written = try_save(path, owner, (change, expected), empty_age, hook).map_err(
        |problem| match problem {
            Problem::Io(error) if error.kind() == ErrorKind::NotFound && folder(path).is_dir() => {
                Problem::TemporaryGone
            }
            other => other,
        },
    )?;
    remove_leftovers(path);
    Ok(written)
}

fn try_save(
    path: &Path,
    owner: &Owner,
    (change, expected): (&Change, &Expected),
    empty_age: Duration,
    hook: &dyn Fn(Step),
) -> Result<(Written, Change), Problem> {
    let mut problem = Problem::Busy;
    let mut was_gone = false;
    for attempt in 0..ATTEMPTS {
        thread::sleep(PAUSE * attempt);
        let existing = match Existing::open(path) {
            // Programs that copy or check files have one open for a moment only.
            Err(Problem::InUse) => {
                problem = Problem::InUse;
                continue;
            }
            existing => existing?,
        };
        if let (None, Some(shared)) = (&existing, &owner.unreadable) {
            check_shared(shared, empty_age)?;
        }
        hook(Step::BeforeApply);
        let content = existing.as_ref().map(|e| e.version.content(empty_age));
        let bytes = match content.transpose() {
            Ok(bytes) => bytes.flatten(),
            // Replacing the file now would discard what the app writes next.
            Err(emptied) => {
                problem = emptied;
                continue;
            }
        };
        problem = Problem::Busy;
        let now = Local::now().to_rfc3339_opts(SecondsFormat::Secs, false);
        // The owner is checked on the bytes that are replaced, and no others. So is
        // what they are expected to say.
        let new = check_owner(bytes, owner).and_then(|before_save| {
            let (change, left_out) = expected.split(change, &before_save);
            if change == Change::default() {
                return Ok((None, before_save, left_out));
            }
            let new = apply(bytes, &change, &now, &owner.extension.to_uppercase())?;
            Ok((Some(new), before_save, left_out))
        });
        let (new, before_save, left_out) = match new {
            // Nothing is to be written. The file stays as it is.
            Ok((None, before_save, left_out)) => {
                let seen = existing.as_ref().and_then(|e| e.version.stamp.seen());
                let content = (before_save.clone(), seen);
                let written = Written {
                    content,
                    before_save,
                };
                return Ok((written, left_out));
            }
            Ok((Some(new), before_save, left_out)) => (new, before_save, left_out),
            // Another app may have been halfway through writing it.
            Err(_)
                if let Some(existing) = &existing
                    && !existing.version.is_current(path)? =>
            {
                continue;
            }
            Err(problem) => return Err(problem),
        };
        if new.len() as u64 > LARGEST {
            return Err(Problem::TooLarge);
        }
        let data = parse(&new)?;
        let temporary = write_temporary(path, &new, existing.as_ref())?;
        // The name it gets changes neither. Later, the file may be another one.
        let stamp = Stamp::of(&temporary)?;
        hook(Step::BeforeCommit);
        match check_photo(&owner.photo) {
            // An app that saves the photo in two steps leaves a short gap.
            Err(gone @ Problem::PhotoGone) if !was_gone => {
                was_gone = true;
                problem = gone;
                continue;
            }
            result => result?,
        }
        let committed = match existing {
            Some(Existing { file, version }) => {
                // Windows replaces no file that is open, not even by this app.
                drop(file);
                replace(temporary, path, &version)
            }
            None => create(temporary, path),
        };
        let committed = match committed {
            Ok(committed) => committed,
            // The file could be opened to write, so it is not locked: on
            // Windows, this answer means that someone opened it since.
            Err(error) if is_in_use(&error) || is_refused_while_open(&error) => {
                problem = Problem::InUse;
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        if committed {
            // Makes the new name survive a power cut. The file is complete
            // either way, and some drives do not offer this.
            let _ = open_folder(folder(path)).and_then(|folder| folder.sync_all());
            let content = (data, stamp.and_then(|stamp| stamp.seen()));
            let written = Written {
                content,
                before_save,
            };
            return Ok((written, left_out));
        }
    }
    Err(problem)
}

/// Whether Windows refused to replace a file, which it does while another
/// program has it open without allowing that.
fn is_refused_while_open(error: &io::Error) -> bool {
    cfg!(windows) && error.kind() == ErrorKind::PermissionDenied
}

/// Nothing is saved beside a sidecar that can be the photo's own and that nobody
/// could read: it may have a rating. Once it can be read, the next scan says whose
/// it is.
fn check_shared(path: &Path, empty_age: Duration) -> Result<(), Problem> {
    let problem = match read_version(path) {
        Err(Problem::Io(error)) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(problem) => problem,
        Ok(version) => match version.content(empty_age) {
            // An empty one has no rating.
            Ok(None) => return Ok(()),
            Ok(Some(bytes)) => parse(bytes).err().map_or(Problem::Readable, Problem::from),
            Err(problem) => problem,
        },
    };
    Err(Problem::Shared(path.to_owned(), Box::new(problem)))
}

/// What is in the sidecar, if it is the photo's own.
fn check_owner(bytes: Option<&[u8]>, owner: &Owner) -> Result<XmpData, Problem> {
    let data = bytes.map(parse).transpose()?.unwrap_or_default();
    match owner.owns(&data) {
        true => Ok(data),
        false => Err(Problem::Foreign),
    }
}

/// A sidecar beside no photo helps nobody, and the user would take the rating
/// for saved. Whether the file has changed does not matter: another app may have
/// written to it. If looking is not possible, nothing is known.
fn check_photo(photo: &Path) -> Result<(), Problem> {
    match fs::symlink_metadata(photo) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            // Without the folder, it is more likely that the drive is gone.
            fs::metadata(folder(photo))?;
            Err(Problem::PhotoGone)
        }
        _ => Ok(()),
    }
}

/// What tells one state of a file from another without reading it.
#[derive(Debug, PartialEq)]
struct Stamp {
    size: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    inode: (u64, u64),
}

impl Stamp {
    fn new(metadata: &fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            size: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            inode: (metadata.dev(), metadata.ino()),
        }
    }

    fn seen(&self) -> Option<Seen> {
        let size = self.size;
        self.modified.map(|modified| Seen { size, modified })
    }

    /// The stamp of the file at `path` itself, not of a link's target.
    fn of(path: &Path) -> io::Result<Option<Self>> {
        match fs::symlink_metadata(path) {
            Ok(metadata) => Ok(Some(Self::new(&metadata))),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// A state of the sidecar that a save is based on.
struct Version {
    stamp: Stamp,
    bytes: Vec<u8>,
}

impl Version {
    fn read(file: &File) -> Result<Self, Problem> {
        // Taken before reading, so that a change while reading shows.
        let stamp = Stamp::new(&file.metadata()?);
        let bytes = read_all(file)?;
        Ok(Self { stamp, bytes })
    }

    /// The bytes, or `None` for a file that is empty and stays so. A power cut
    /// can leave one, and it holds nothing to lose. But an app that saves in
    /// place empties the file first, so a recently changed one is refused. A
    /// time in the future counts as recent.
    fn content(&self, empty_age: Duration) -> Result<Option<&[u8]>, Problem> {
        if !self.bytes.is_empty() {
            return Ok(Some(&self.bytes));
        }
        let age = self.stamp.modified.and_then(|time| time.elapsed().ok());
        if age.is_some_and(|age| age >= empty_age) {
            Ok(None)
        } else {
            Err(Problem::Emptied)
        }
    }

    /// Whether the file at `path` is still in this state. Some drives store
    /// times too coarsely to show a quick change, so this compares the
    /// content too.
    fn is_current(&self, path: &Path) -> io::Result<bool> {
        if Stamp::of(path)?.as_ref() != Some(&self.stamp) {
            return Ok(false);
        }
        match File::open(path)
            .map_err(Problem::from)
            .and_then(|file| read_all(&file))
        {
            Ok(bytes) => Ok(bytes == self.bytes),
            // It has grown.
            Err(Problem::TooLarge) => Ok(false),
            Err(Problem::Io(error)) if error.kind() != ErrorKind::NotFound => Err(error),
            Err(_) => Ok(false),
        }
    }
}

struct Existing {
    file: File,
    version: Version,
}

impl Existing {
    fn open(path: &Path) -> Result<Option<Self>, Problem> {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_symlink() => return Err(Problem::Link),
            Ok(metadata) if !metadata.is_file() => return Err(Problem::NotAFile),
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        // Renaming could replace even a locked file, so ask for write access
        // although this handle is only read.
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        let version = Version::read(&file)?;
        Ok(Some(Self { file, version }))
    }
}

/// What the names of a sidecar's temporary files begin with.
fn temporary_prefix(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let room = LONGEST_NAME - "..".len() - RANDOM - SUFFIX.len();
    if name.len() <= room {
        return format!(".{name}.");
    }
    let end = path.extension().unwrap_or_default().to_string_lossy();
    let start = name.floor_char_boundary(room.saturating_sub(".".len() + end.len()));
    format!(".{}.{end}.", &name[..start])
}

/// Deletes temporary files of this sidecar that an earlier crash left. Not
/// being able to is harmless.
fn remove_leftovers(path: &Path) {
    // A drive can list accents in another form than they were given.
    let composed = |name: &OsStr| {
        composed_path(Path::new(name))
            .to_string_lossy()
            .into_owned()
    };
    let prefix = composed(OsStr::new(&temporary_prefix(path)));
    let is_ours = |name: &OsStr| {
        composed(name)
            .strip_prefix(prefix.as_str())
            .and_then(|rest| rest.strip_suffix(SUFFIX))
            .is_some_and(|random| {
                random.len() == RANDOM && random.bytes().all(|b| b.is_ascii_alphanumeric())
            })
    };
    let is_old = |entry: &fs::DirEntry| {
        let modified = entry.metadata().and_then(|m| m.modified());
        modified.is_ok_and(|time| time.elapsed().is_ok_and(|age| age > LEFTOVER_AGE))
    };
    for entry in fs::read_dir(folder(path)).into_iter().flatten().flatten() {
        if is_ours(&entry.file_name()) && is_old(&entry) {
            let _ = remove(&entry.path());
        }
    }
}

/// Writes the new content beside the sidecar. The file is deleted when the
/// result is dropped without having been renamed.
fn write_temporary(
    path: &Path,
    content: &[u8],
    existing: Option<&Existing>,
) -> Result<TempPath, Problem> {
    let (mut file, temporary) = tempfile::Builder::new()
        .prefix(&temporary_prefix(path))
        .suffix(SUFFIX)
        .rand_bytes(RANDOM)
        .make_in(folder(path), |name| File::create_new(name))
        .map(NamedTempFile::into_parts)?;
    if let Some(existing) = existing {
        let permissions = existing.file.metadata()?.permissions();
        // Some drives have no permissions to set; there they are equal.
        if file.metadata()?.permissions() != permissions {
            file.set_permissions(permissions)?;
        }
        // As far as possible: none is worth losing a rating.
        copy_attributes(&existing.file, &file);
    }
    file.write_all(content)?;
    file.sync_all()?;
    Ok(temporary)
}

/// Renames `temporary` to `path`, unless the file there is no longer in the
/// state `expected`. Returns whether it did.
fn replace(temporary: TempPath, path: &Path, expected: &Version) -> io::Result<bool> {
    if !expected.is_current(path)? {
        return Ok(false);
    }
    // On Windows only the rename of the standard library replaces a file that
    // someone has open for reading at this moment, as every system else does.
    #[cfg(windows)]
    fs::rename(&temporary, path)?;
    #[cfg(windows)]
    let _ = temporary.keep();
    #[cfg(not(windows))]
    temporary.persist(path).map_err(|e| e.error)?;
    Ok(true)
}

/// Renames `temporary` to `path`, unless there is a file by now. Returns
/// whether it did.
fn create(temporary: TempPath, path: &Path) -> io::Result<bool> {
    match temporary.persist_noclobber(path) {
        Ok(()) => Ok(true),
        Err(error) if error.error.kind() == ErrorKind::AlreadyExists => Ok(false),
        // Drives such as exFAT cannot do this in one step.
        Err(error) => create_in_two_steps(error.path, path),
    }
}

/// Claims the name with an empty file, which fails if there is one already,
/// then replaces that.
fn create_in_two_steps(temporary: TempPath, path: &Path) -> io::Result<bool> {
    let claim = match File::create_new(path) {
        Ok(file) => Version {
            stamp: Stamp::new(&file.metadata()?),
            bytes: Vec::new(),
        },
        Err(error) if error.kind() == ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(error),
    };
    let result = replace(temporary, path, &claim);
    if result.is_err() && claim.is_current(path).unwrap_or(false) {
        let _ = fs::remove_file(path);
    }
    result
}

fn folder(path: &Path) -> &Path {
    path.parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::time::Instant;

    use culler_xmp::{Label, Rating};

    use super::*;
    #[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
    use crate::files::tests::drive::Drive;

    const FIVE: Change = Change {
        rating: Some(Rating::Stars(5)),
        label: None,
    };

    /// Longer than any test takes, so that a file just written is recent.
    const AGE: Duration = Duration::from_secs(60 * 60);

    fn owner() -> Owner {
        Owner {
            // Any file that is there. The folders of the tests stay easy to count.
            photo: concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml").into(),
            extension: "CR3".into(),
            accepted: Vec::new(),
            unreadable: None,
        }
    }

    fn sidecar(folder: &Path) -> PathBuf {
        folder.join("A.xmp")
    }

    /// A sidecar as another app might write it.
    fn labelled(label: &str) -> Vec<u8> {
        let change = Change {
            rating: None,
            label: Some(Some(Label::Other(label.to_owned()))),
        };
        apply(None, &change, "2026-01-01T00:00:00Z", "CR3").unwrap()
    }

    fn count(folder: &Path) -> usize {
        fs::read_dir(folder).unwrap().count()
    }

    /// Saves five stars, running `act` when `step` is first reached. Returns
    /// the result and how often `Step::BeforeCommit` was reached.
    fn save_five(path: &Path, step: Step, act: impl Fn()) -> (Result<XmpData, Problem>, u32) {
        let acted = Cell::new(false);
        let commits = Cell::new(0);
        let result = save(path, &owner(), &FIVE, AGE, &|at| {
            if at == Step::BeforeCommit {
                commits.set(commits.get() + 1);
            }
            if at == step && !acted.replace(true) {
                act();
            }
        });
        (result, commits.get())
    }

    // Most tests here are about the content alone.
    fn read(path: &Path, empty_age: Duration) -> Result<XmpData, Problem> {
        super::read(path, empty_age).map(|(data, _)| data)
    }

    fn load(path: &Path, age: Duration, hook: &dyn Fn(Step)) -> Result<XmpData, Problem> {
        super::load(path, age, hook).map(|(data, _)| data)
    }

    fn save(
        path: &Path,
        owner: &Owner,
        change: &Change,
        age: Duration,
        hook: &dyn Fn(Step),
    ) -> Result<XmpData, Problem> {
        let unbound = (change, &Expected::default());
        super::save(path, owner, unbound, age, hook).map(|(written, _)| written.content.0)
    }

    #[test]
    fn a_save_and_a_read_tell_the_same_state_of_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        assert_eq!(super::read(&path, AGE).unwrap().1, None);
        for _ in 0..2 {
            let five = (&FIVE, &Expected::default());
            let (written, _) = super::save(&path, &owner(), five, AGE, &|_| {}).unwrap();
            let (_, saved) = written.content;
            let now = fs::metadata(&path).unwrap();
            let seen = saved.unwrap();
            assert_eq!(
                (seen.size, seen.modified),
                (now.len(), now.modified().unwrap())
            );
            assert_eq!(super::load(&path, AGE, &|_| {}).unwrap().1, saved);
        }
    }

    /// A program that copies files for safety, or looks for viruses, opens a
    /// file so for a moment.
    #[cfg(windows)]
    #[test]
    fn a_sidecar_that_another_app_has_open_is_tried_again_and_then_told() {
        use std::os::windows::fs::OpenOptionsExt;
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        let written = with_two_stars(&labelled("one"));
        fs::write(&path, &written).unwrap();
        // A new file can be open for a moment by the guard against viruses of
        // the computer, which is the very case: Windows answers 32 then.
        let hold = |shared: u32| {
            let start = Instant::now();
            loop {
                let mut options = OpenOptions::new();
                match options.read(true).share_mode(shared).open(&path) {
                    Ok(file) => return file,
                    Err(error) if start.elapsed() < Duration::from_secs(10) => {
                        assert_eq!(error.raw_os_error(), Some(32));
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        };
        // The whole time, shared with nobody.
        let held = hold(0);
        let (result, _) = save_five(&path, Step::BeforeApply, || {});
        let problem = result.unwrap_err();
        assert!(matches!(problem, Problem::InUse), "{}", problem.reason());
        assert_eq!(problem.reason(), "another app has the file open");
        assert!(matches!(load(&path, AGE, &|_| {}), Err(Problem::InUse)));
        drop(held);
        assert_eq!(fs::read(&path).unwrap(), written);
        assert_eq!(count(folder.path()), 1);

        // Opened when the new content is ready, for reading and writing by
        // others, as the save itself has it open then, but not to be replaced.
        let late = Cell::new(None);
        let (result, commits) = save_five(&path, Step::BeforeCommit, || late.set(Some(hold(3))));
        assert!(matches!(result, Err(Problem::InUse)));
        // It was tried more than once.
        assert!(commits > 1, "{commits}");
        drop(late);
        assert_eq!(fs::read(&path).unwrap(), written);
        assert_eq!(count(folder.path()), 1);

        // For a moment only: the save waits for it.
        let held = hold(0);
        let letting_go = thread::spawn(move || {
            thread::sleep(PAUSE * 2);
            drop(held);
        });
        let (result, _) = save_five(&path, Step::BeforeApply, || {});
        letting_go.join().unwrap();
        assert_eq!(result.unwrap().rating, Some(Rating::Stars(5)));
        assert_eq!(count(folder.path()), 1);
    }

    /// A card or drive that is pulled out while a rating is being saved: the
    /// save fails and says so, the sidecar has what it had, and the next save
    /// works when the drive is back. With a virtual disk, and only where such
    /// tests are asked for, see `vdisk`.
    #[cfg(windows)]
    #[test]
    fn a_drive_pulled_out_during_a_save_keeps_the_rating_that_was_there() {
        use crate::files::tests::vdisk;
        for has_sidecar in [true, false] {
            let Some(drive) = vdisk::Drive::new(64) else {
                return;
            };
            let shoot = drive.path().join("shoot");
            fs::create_dir(&shoot).unwrap();
            let path = sidecar(&shoot);
            let written = with_two_stars(&labelled("one"));
            if has_sidecar {
                fs::write(&path, &written).unwrap();
            }
            let drive = RefCell::new(drive);
            let (result, _) = save_five(&path, Step::BeforeCommit, || {
                drive.borrow_mut().detach();
            });
            let problem = result.expect_err("saved to a drive that is away");
            assert!(!problem.reason().is_empty());
            drive.borrow_mut().attach();
            match has_sidecar {
                true => assert_eq!(fs::read(&path).unwrap(), written),
                false => assert!(!path.exists()),
            }
            let (result, _) = save_five(&path, Step::BeforeApply, || {});
            assert_eq!(result.unwrap().rating, Some(Rating::Stars(5)));
            assert_eq!(read(&path, AGE).unwrap().rating, Some(Rating::Stars(5)));
        }
    }

    /// Why the tests that play a drive going away by renaming its folder are
    /// left to the other systems: a save that waits keeps the sidecar open
    /// that it is about to replace, and Windows renames no folder while a file
    /// in it is open. Without a sidecar there, nothing is open and the folder
    /// goes.
    #[cfg(windows)]
    #[test]
    fn a_waiting_save_keeps_the_folder_of_its_sidecar_in_place() {
        for has_sidecar in [true, false] {
            let folder = tempfile::tempdir().unwrap();
            let (shoot, moved) = (folder.path().join("shoot"), folder.path().join("moved"));
            fs::create_dir(&shoot).unwrap();
            let path = sidecar(&shoot);
            if has_sidecar {
                fs::write(&path, with_two_stars(&labelled("one"))).unwrap();
            }
            let renamed = Cell::new(None);
            let (result, _) = save_five(&path, Step::BeforeCommit, || {
                renamed.set(Some(
                    fs::rename(&shoot, &moved).map_err(|e| e.raw_os_error()),
                ));
            });
            const ACCESS_DENIED: i32 = 5;
            match has_sidecar {
                true => assert_eq!(renamed.take(), Some(Err(Some(ACCESS_DENIED)))),
                false => {
                    assert_eq!(renamed.take(), Some(Ok(())));
                    assert!(result.is_err());
                }
            }
        }
    }

    /// Saves five stars to a sidecar that is expected to have no rating, running `act`
    /// when the new file is ready. Returns what the file says then, and what was left out.
    fn save_five_to_unrated(path: &Path, act: impl Fn()) -> (XmpData, Change) {
        let acted = Cell::new(false);
        let unrated = Expected {
            rating: Some(None),
            label: None,
        };
        let result = super::save(path, &owner(), (&FIVE, &unrated), AGE, &|at| {
            if at == Step::BeforeCommit && !acted.replace(true) {
                act();
            }
        });
        let (written, left_out) = result.unwrap();
        let data = written.content.0;
        assert_eq!(read(path, AGE).unwrap(), data);
        (data, left_out)
    }

    fn with_two_stars(bytes: &[u8]) -> Vec<u8> {
        let two = Change {
            rating: Some(Rating::Stars(2)),
            label: None,
        };
        apply(Some(bytes), &two, "2026", "CR3").unwrap()
    }

    /// Another app has given the photo a rating since the sidecar was read.
    #[test]
    fn leaves_out_a_change_if_the_file_says_something_else_than_expected() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        let by_another_app = with_two_stars(&labelled("one"));
        fs::write(&path, &by_another_app).unwrap();
        let (data, left_out) = save_five_to_unrated(&path, || {});
        assert_eq!(left_out, FIVE);
        assert_eq!(data.rating, Some(Rating::Stars(2)));
        assert_eq!(fs::read(&path).unwrap(), by_another_app);
        assert_eq!(count(folder.path()), 1);
    }

    /// The same, but the other app writes between the read and the write of the save.
    #[test]
    fn leaves_out_a_change_if_the_file_changes_before_the_rename() {
        for existed in [true, false] {
            let folder = tempfile::tempdir().unwrap();
            let path = sidecar(folder.path());
            if existed {
                fs::write(&path, labelled("one")).unwrap();
            }
            let by_another_app = with_two_stars(&labelled("one"));
            let (data, left_out) = save_five_to_unrated(&path, || {
                fs::write(&path, &by_another_app).unwrap();
            });
            assert_eq!(left_out, FIVE, "{existed}");
            assert_eq!(data.rating, Some(Rating::Stars(2)));
            assert_eq!(fs::read(&path).unwrap(), by_another_app);
            assert_eq!(count(folder.path()), 1);
        }
    }

    /// What another app changes elsewhere in the file does not stand in the way.
    #[test]
    fn makes_a_change_although_another_field_has_changed() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        fs::write(&path, labelled("one")).unwrap();
        let (data, left_out) = save_five_to_unrated(&path, || {
            fs::write(&path, labelled("two")).unwrap();
        });
        assert_eq!(left_out, Change::default());
        assert_eq!(data.rating, Some(Rating::Stars(5)));
        assert_eq!(data.label, Some(Label::Other("two".to_owned())));
    }

    fn set_modified(path: &Path, time: SystemTime) {
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    }

    #[test]
    fn starts_again_when_the_file_changes_before_the_rename() {
        for existed in [true, false] {
            let folder = tempfile::tempdir().unwrap();
            let path = sidecar(folder.path());
            if existed {
                fs::write(&path, labelled("before")).unwrap();
            }
            let (result, commits) = save_five(&path, Step::BeforeCommit, || {
                fs::write(&path, labelled("by another app")).unwrap();
            });
            let data = result.unwrap();
            assert_eq!(commits, 2);
            assert_eq!(data.rating, Some(Rating::Stars(5)));
            assert_eq!(data.label, Some(Label::Other("by another app".to_owned())));
            assert_eq!(read(&path, AGE).unwrap(), data);
            assert_eq!(count(folder.path()), 1);
        }
    }

    /// On a drive with coarse times, only the content tells.
    #[test]
    fn notices_a_change_that_keeps_size_and_time() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        fs::write(&path, labelled("one")).unwrap();
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        let (result, commits) = save_five(&path, Step::BeforeCommit, || {
            fs::write(&path, labelled("two")).unwrap();
            set_modified(&path, time);
        });
        assert_eq!(result.unwrap().label, Some(Label::Other("two".to_owned())));
        assert_eq!(commits, 2);
    }

    #[test]
    fn a_stamp_shows_a_change_that_keeps_the_size() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        fs::write(&path, "one").unwrap();
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        set_modified(&path, time);
        let before = Stamp::of(&path).unwrap();
        assert_eq!(Stamp::of(&path).unwrap(), before);

        fs::write(&path, "two").unwrap();
        assert_ne!(Stamp::of(&path).unwrap(), before);

        // Another file with the same size and time.
        #[cfg(unix)]
        {
            let other = folder.path().join("other");
            fs::write(&other, "two").unwrap();
            set_modified(&other, time);
            set_modified(&path, time);
            assert_eq!(Stamp::of(&path).unwrap(), before);
            fs::rename(other, &path).unwrap();
            assert_ne!(Stamp::of(&path).unwrap(), before);
        }
    }

    #[test]
    fn reads_again_when_a_damaged_file_has_been_completed() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        let whole = labelled("complete");
        fs::write(&path, &whole[..whole.len() / 2]).unwrap();
        let (result, _) = save_five(&path, Step::BeforeApply, || {
            fs::write(&path, &whole).unwrap();
        });
        let data = result.unwrap();
        assert_eq!(data.rating, Some(Rating::Stars(5)));
        assert_eq!(data.label, Some(Label::Other("complete".to_owned())));
    }

    #[test]
    fn a_file_that_has_long_been_empty_counts_as_missing() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        fs::write(&path, "").unwrap();
        set_modified(&path, SystemTime::now() - 2 * AGE);
        assert_eq!(read(&path, AGE).unwrap(), XmpData::default());
        let data = save_five(&path, Step::BeforeApply, || {}).0.unwrap();
        assert_eq!(data.rating, Some(Rating::Stars(5)));
        assert_eq!(data.sidecar_for_extension.as_deref(), Some("CR3"));
        assert_eq!(read(&path, AGE).unwrap(), data);
    }

    #[test]
    fn a_file_with_only_white_space_is_damaged() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        fs::write(&path, " \n").unwrap();
        set_modified(&path, SystemTime::now() - 2 * AGE);
        assert!(matches!(
            read(&path, AGE),
            Err(Problem::Xmp(XmpError::Malformed(_)))
        ));
        assert!(save_five(&path, Step::BeforeApply, || {}).0.is_err());
        assert_eq!(fs::read(&path).unwrap(), b" \n");
    }

    /// Reading it would take the memory that the photos need.
    #[test]
    fn a_file_too_large_for_a_sidecar_is_left_alone() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        let file = File::create(&path).unwrap();
        file.set_len(LARGEST + 1).unwrap();
        let result = load(&path, AGE, &|_| {});
        assert!(matches!(result, Err(Problem::TooLarge)), "{result:?}");
        let (result, commits) = save_five(&path, Step::BeforeApply, || {});
        assert!(matches!(result, Err(Problem::TooLarge)), "{result:?}");
        assert_eq!(commits, 0);
        assert_eq!(fs::metadata(&path).unwrap().len(), LARGEST + 1);
        assert_eq!(count(folder.path()), 1);

        file.set_len(LARGEST).unwrap();
        let version = Version::read(&File::open(&path).unwrap()).unwrap();
        assert_eq!(version.bytes.len() as u64, LARGEST);
    }

    #[test]
    fn nothing_is_saved_beside_a_shared_file_unless_it_is_empty_or_gone() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        let shared = folder.path().join("shared.xmp");
        let owner = Owner {
            unreadable: Some(shared.clone()),
            ..owner()
        };
        let save = |age| save(&path, &owner, &FIVE, age, &|_| {});
        let good = labelled("Mine");
        for content in [&b"<x:xmpmeta"[..], &good, b""] {
            fs::write(&shared, content).unwrap();
            let result = save(AGE);
            if content == good
                && let Err(problem) = &result
            {
                assert!(problem.reason().contains("can be read again"));
            }
            assert!(matches!(result, Err(Problem::Shared(..))), "{result:?}");
            assert!(!path.exists());
        }
        save(Duration::ZERO).unwrap();
        fs::remove_file(&path).unwrap();
        fs::remove_file(&shared).unwrap();
        save(AGE).unwrap();
        // It has its own now.
        fs::write(&shared, "<x:xmpmeta").unwrap();
        save(AGE).unwrap();
    }

    /// It says another size than it gives, as one that grows while it is read.
    #[cfg(unix)]
    #[test]
    fn no_more_is_read_than_a_sidecar_may_have() {
        let endless = File::open("/dev/zero").unwrap();
        let result = read_all(&endless);
        assert!(matches!(result, Err(Problem::TooLarge)), "{result:?}");
    }

    #[test]
    fn never_replaces_a_file_emptied_recently() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        for time in [SystemTime::now(), SystemTime::now() + 2 * AGE] {
            fs::write(&path, "").unwrap();
            set_modified(&path, time);
            let (result, commits) = save_five(&path, Step::BeforeApply, || {});
            assert!(matches!(result, Err(Problem::Emptied)), "{result:?}");
            assert_eq!(commits, 0);
            assert_eq!(fs::metadata(&path).unwrap().len(), 0);
            assert_eq!(count(folder.path()), 1);
            let result = load(&path, AGE, &|_| {});
            assert!(matches!(result, Err(Problem::Emptied)), "{result:?}");
        }
        assert!((0..ATTEMPTS).map(|n| PAUSE * n).sum::<Duration>() < Duration::from_millis(500));
    }

    /// The other app empties the file when everything is ready for the
    /// rename, and writes only after the save has found it empty twice.
    #[test]
    fn keeps_what_an_app_writes_after_emptying_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        fs::write(&path, labelled("before")).unwrap();
        let writer = RefCell::new(None);
        let reads = Cell::new(0);
        let data = save(&path, &owner(), &FIVE, AGE, &|step| match step {
            Step::BeforeCommit if reads.get() == 1 => {
                *writer.borrow_mut() = Some(File::create(&path).unwrap());
            }
            Step::BeforeApply => {
                reads.set(reads.get() + 1);
                if reads.get() == 3 {
                    let mut file = writer.take().unwrap();
                    file.write_all(&labelled("edited")).unwrap();
                }
            }
            _ => {}
        })
        .unwrap();
        assert_eq!(reads.get(), 4);
        assert_eq!(data.rating, Some(Rating::Stars(5)));
        assert_eq!(data.label, Some(Label::Other("edited".to_owned())));
        assert_eq!(read(&path, AGE).unwrap(), data);
    }

    #[test]
    fn a_load_waits_for_an_app_that_has_emptied_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        let writer = RefCell::new(Some(File::create(&path).unwrap()));
        let data = load(&path, AGE, &|_| {
            if let Some(mut file) = writer.take() {
                file.write_all(&labelled("edited")).unwrap();
            }
        })
        .unwrap();
        assert_eq!(data.label, Some(Label::Other("edited".to_owned())));
    }

    #[test]
    fn removes_only_its_own_old_leftovers() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        let old = SystemTime::now() - 2 * LEFTOVER_AGE;
        for (name, time) in [
            (".A.xmp.abc123.culler-tmp", old),
            (".A.xmp.abc124.culler-tmp", SystemTime::now()),
            (".A.xmp.xmp.abc123.culler-tmp", old),
            (".B.xmp.abc123.culler-tmp", old),
            (".A.xmp.notes.culler-tmp", old),
            ("A.CR3", old),
        ] {
            let file = folder.path().join(name);
            fs::write(&file, "x").unwrap();
            set_modified(&file, time);
        }
        save_five(&path, Step::BeforeApply, || {}).0.unwrap();
        assert!(!folder.path().join(".A.xmp.abc123.culler-tmp").exists());
        assert_eq!(count(folder.path()), 6);
    }

    #[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
    /// The drive lists one form of accents, whatever the file was named with.
    #[test]
    #[ignore = "attaches a disk image"]
    fn removes_leftovers_with_accents_from_exfat() {
        let drive = Drive::new("ExFAT", 16);
        let old = SystemTime::now() - 2 * LEFTOVER_AGE;
        let forms = ["\u{e9}", "e\u{301}"];
        for (n, made) in forms.iter().enumerate() {
            for (m, asked) in forms.iter().enumerate() {
                let folder = drive.path().join(format!("{n}{m}"));
                fs::create_dir(&folder).unwrap();
                let leftover = folder.join(format!(".{made}.xmp.abc123.culler-tmp"));
                fs::write(&leftover, "x").unwrap();
                set_modified(&leftover, old);
                remove_leftovers(&folder.join(format!("{asked}.xmp")));
                assert!(!leftover.exists(), "{n}{m}");
            }
        }
    }

    #[test]
    fn shortens_the_temporary_name_of_a_long_sidecar() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("é".repeat(125) + "a.xmp");
        save_five(&path, Step::BeforeCommit, || {
            assert_eq!(count(folder.path()), 1);
        })
        .0
        .unwrap();
        assert_eq!(read(&path, AGE).unwrap().rating, Some(Rating::Stars(5)));
        let prefix = temporary_prefix(&path);
        assert!(prefix.ends_with("é.xmp."), "{prefix}");
        assert!(prefix.len() + RANDOM + SUFFIX.len() <= LONGEST_NAME);
    }

    #[test]
    fn a_missing_temporary_file_is_not_a_missing_folder() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        let (result, _) = save_five(&path, Step::BeforeCommit, || {
            for entry in fs::read_dir(folder.path()).unwrap() {
                fs::remove_file(entry.unwrap().path()).unwrap();
            }
        });
        assert!(matches!(result, Err(Problem::TemporaryGone)), "{result:?}");
        assert_eq!(count(folder.path()), 0);
    }

    #[test]
    fn gives_up_on_a_file_that_never_rests() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        let calls = Cell::new(0);
        let last = || labelled(&"x".repeat(calls.get() as usize));
        let result = save(&path, &owner(), &FIVE, AGE, &|step| {
            if step == Step::BeforeCommit {
                calls.set(calls.get() + 1);
                fs::write(&path, last()).unwrap();
            }
        });
        assert!(matches!(result, Err(Problem::Busy)), "{result:?}");
        assert_eq!(calls.get(), ATTEMPTS);
        assert_eq!(fs::read(&path).unwrap(), last());
        assert_eq!(count(folder.path()), 1);
    }

    #[test]
    fn does_not_recreate_a_folder_removed_during_the_save() {
        for existed in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let folder = root.path().join("shoot");
            fs::create_dir(&folder).unwrap();
            let path = sidecar(&folder);
            if existed {
                fs::write(&path, labelled("before")).unwrap();
            }
            let (result, _) = save_five(&path, Step::BeforeCommit, || {
                fs::remove_dir_all(&folder).unwrap();
            });
            let Err(problem) = result else {
                panic!("saved into nothing")
            };
            assert!(problem.reason().contains("folder is missing"));
            assert!(read(&path, AGE).is_err());
            assert!(!folder.exists());
        }
    }

    /// The way for drives that cannot rename without overwriting.
    #[test]
    fn creates_in_two_steps_without_overwriting() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        let new = || write_temporary(&path, b"new", None).unwrap();

        assert!(create_in_two_steps(new(), &path).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"new");

        fs::write(&path, "by another app").unwrap();
        assert!(!create_in_two_steps(new(), &path).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"by another app");
        assert_eq!(count(folder.path()), 1);

        // A failed rename must not leave the empty file.
        fs::remove_file(&path).unwrap();
        let temporary = new();
        fs::remove_file(&temporary).unwrap();
        assert!(create_in_two_steps(temporary, &path).is_err());
        assert_eq!(count(folder.path()), 0);
    }

    /// Saves five stars for `photo`, and runs `act` when all is first ready.
    fn save_for(photo: &Path, act: impl Fn()) -> Result<XmpData, Problem> {
        let owner = Owner {
            photo: photo.to_owned(),
            ..owner()
        };
        let path = photo.with_extension("xmp");
        let acted = Cell::new(false);
        save(&path, &owner, &FIVE, AGE, &|step| {
            if step == Step::BeforeCommit && !acted.replace(true) {
                act();
            }
        })
    }

    #[test]
    fn a_photo_that_goes_at_the_last_moment_gets_no_sidecar() {
        let folder = tempfile::tempdir().unwrap();
        let photo = folder.path().join("A.CR3");
        fs::write(&photo, "").unwrap();
        let result = save_for(&photo, || fs::remove_file(&photo).unwrap());
        assert!(matches!(result, Err(Problem::PhotoGone)), "{result:?}");
        assert_eq!(count(folder.path()), 0);
    }

    /// As by an app that saves the photo in two steps.
    #[test]
    fn a_photo_that_is_gone_for_a_moment_is_rated() {
        let folder = tempfile::tempdir().unwrap();
        let photo = folder.path().join("A.CR3");
        let aside = folder.path().join("aside");
        fs::write(&photo, "").unwrap();
        let owner = Owner {
            photo: photo.clone(),
            ..owner()
        };
        let gone_at = Cell::new(None);
        let path = sidecar(folder.path());
        let result = save(&path, &owner, &FIVE, AGE, &|step| match step {
            Step::BeforeCommit if gone_at.get().is_none() => {
                fs::rename(&photo, &aside).unwrap();
                gone_at.set(Some(Instant::now()));
            }
            Step::BeforeApply if aside.exists() => {
                assert!(gone_at.get().unwrap().elapsed() >= PAUSE);
                fs::rename(&aside, &photo).unwrap();
            }
            _ => {}
        });
        assert_eq!(result.unwrap().rating, FIVE.rating);
        assert_eq!(read(&path, AGE).unwrap().rating, FIVE.rating);
        assert_eq!(count(folder.path()), 2);
    }

    #[test]
    fn a_photo_that_another_app_has_changed_is_still_there() {
        let folder = tempfile::tempdir().unwrap();
        let photo = folder.path().join("A.CR3");
        fs::write(&photo, "").unwrap();
        save_for(&photo, || fs::write(&photo, "longer").unwrap()).unwrap();
        assert_eq!(count(folder.path()), 2);
    }

    /// As when the drive is unplugged.
    #[test]
    fn a_folder_that_goes_is_not_taken_for_a_deleted_photo() {
        let parent = tempfile::tempdir().unwrap();
        let folder = parent.path().join("drive");
        fs::create_dir(&folder).unwrap();
        let photo = folder.join("A.CR3");
        fs::write(&photo, "").unwrap();
        let gone = parent.path().join("gone");
        let problem = save_for(&photo, || fs::rename(&folder, &gone).unwrap()).unwrap_err();
        assert!(
            problem.reason().contains("drive was disconnected"),
            "{problem:?}"
        );
        let problem = save_for(&photo, || {}).unwrap_err();
        assert!(
            problem.reason().contains("drive was disconnected"),
            "{problem:?}"
        );
    }

    #[cfg(unix)] // Windows lets everyone look through a folder that they may not list
    #[test]
    fn a_photo_that_cannot_be_looked_for_is_not_gone() {
        let folder = tempfile::tempdir().unwrap();
        let closed = folder.path().join("closed");
        fs::create_dir(&closed).unwrap();
        let allow = |mode| crate::access::set_access(&closed, mode);
        allow(0o000);
        let owner = Owner {
            photo: closed.join("A.CR3"),
            ..owner()
        };
        let result = save(&sidecar(folder.path()), &owner, &FIVE, AGE, &|_| {});
        allow(0o755);
        assert_eq!(result.unwrap().rating, FIVE.rating);
    }
}
