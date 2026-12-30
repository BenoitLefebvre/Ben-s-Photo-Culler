//! Reads one sidecar and replaces it safely.
//!
//! A sidecar holds edits by other apps, which may write it at any moment. So
//! every save starts from the bytes on disk, prepares the new file beside the
//! old one, and starts again if the old one changed meanwhile.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;
use std::thread;
use std::time::{Duration, SystemTime};

use chrono::{Local, SecondsFormat};
use culler_xmp::{Change, XmpData, XmpError, apply, parse};
use tempfile::TempPath;

/// How often to start again when another app keeps changing the file.
const ATTEMPTS: u32 = 5;
/// The first pause between attempts. Later ones are longer.
const PAUSE: Duration = Duration::from_millis(20);

/// Why a sidecar could not be read or saved.
#[derive(Debug)]
pub(super) enum Problem {
    Xmp(XmpError),
    Io(io::Error),
    Link,
    NotAFile,
    /// The file changed during every attempt.
    Busy,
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
        Self::Io(error)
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
            Self::Busy => "another app keeps changing the file",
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

/// Reads a sidecar. A missing one is empty, unless its folder is missing too:
/// then nothing is known about it.
pub(super) fn read(path: &Path) -> Result<XmpData, Problem> {
    match fs::metadata(path) {
        Ok(metadata) if !metadata.is_file() => Err(Problem::NotAFile),
        Ok(_) => Ok(parse(&fs::read(path)?)?),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            fs::metadata(folder(path))?;
            Ok(XmpData::default())
        }
        Err(error) => Err(error.into()),
    }
}

/// Applies `change` to the sidecar at `path`, and returns its new content.
/// On an error the sidecar is as it was. `before_commit` is called when only
/// the replacement remains to be done.
pub(super) fn save(
    path: &Path,
    extension: &str,
    change: &Change,
    before_commit: &dyn Fn(),
) -> Result<XmpData, Problem> {
    for attempt in 0..ATTEMPTS {
        thread::sleep(PAUSE * attempt);
        let existing = Existing::open(path)?;
        let now = Local::now().to_rfc3339_opts(SecondsFormat::Secs, false);
        let bytes = existing.as_ref().map(|e| e.bytes.as_slice());
        let new = match apply(bytes, change, &now, &extension.to_uppercase()) {
            Ok(new) => new,
            // Another app may have been halfway through writing it.
            Err(_) if !is_unchanged(path, existing.as_ref())? => continue,
            Err(error) => return Err(error.into()),
        };
        let data = parse(&new)?;
        let temporary = write_temporary(path, &new, existing.as_ref())?;
        before_commit();
        let committed = match &existing {
            Some(existing) => replace(temporary, path, &existing.stamp)?,
            None => create(temporary, path)?,
        };
        if committed {
            // Makes the new name survive a power cut. The file is complete
            // either way, and some drives do not offer this.
            let _ = File::open(folder(path)).and_then(|folder| folder.sync_all());
            return Ok(data);
        }
    }
    Err(Problem::Busy)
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

    /// The stamp of the file at `path` itself, not of a link's target.
    fn of(path: &Path) -> io::Result<Option<Self>> {
        match fs::symlink_metadata(path) {
            Ok(metadata) => Ok(Some(Self::new(&metadata))),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

struct Existing {
    file: File,
    stamp: Stamp,
    bytes: Vec<u8>,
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
        let mut file = OpenOptions::new().read(true).write(true).open(path)?;
        // Taken before reading, so that a change while reading shows.
        let stamp = Stamp::new(&file.metadata()?);
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(Some(Self { file, stamp, bytes }))
    }
}

fn is_unchanged(path: &Path, existing: Option<&Existing>) -> io::Result<bool> {
    Ok(Stamp::of(path)?.as_ref() == existing.map(|e| &e.stamp))
}

/// Writes the new content beside the sidecar. The file is deleted when the
/// result is dropped without having been renamed.
fn write_temporary(
    path: &Path,
    content: &[u8],
    existing: Option<&Existing>,
) -> Result<TempPath, Problem> {
    let mut name = std::ffi::OsString::from(".");
    name.push(path.file_name().ok_or(Problem::NotAFile)?);
    name.push(".culler-tmp");
    let temporary = folder(path).join(name);

    // A crash can leave one behind.
    match fs::remove_file(&temporary) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let mut file = File::create_new(&temporary)?;
    let temporary = TempPath::try_from_path(temporary)?;
    if let Some(existing) = existing {
        let permissions = existing.file.metadata()?.permissions();
        // Some drives have no permissions to set; there they are equal.
        if file.metadata()?.permissions() != permissions {
            file.set_permissions(permissions)?;
        }
        copy_attributes(&existing.file, &file);
    }
    file.write_all(content)?;
    file.sync_all()?;
    Ok(temporary)
}

/// Copies extended attributes, such as Finder tags, as far as possible: the
/// system keeps some of them to itself, and none is worth losing a rating.
#[cfg(unix)]
fn copy_attributes(from: &File, to: &File) {
    use xattr::FileExt;
    for name in from.list_xattr().into_iter().flatten() {
        if let Ok(Some(value)) = from.get_xattr(&name) {
            let _ = to.set_xattr(&name, &value);
        }
    }
}

#[cfg(not(unix))]
fn copy_attributes(_from: &File, _to: &File) {}

/// Renames `temporary` to `path`, unless the file there is no longer the one
/// that `stamp` describes. Returns whether it did.
fn replace(temporary: TempPath, path: &Path, stamp: &Stamp) -> io::Result<bool> {
    if Stamp::of(path)?.as_ref() != Some(stamp) {
        return Ok(false);
    }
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
        Ok(file) => Stamp::new(&file.metadata()?),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(error),
    };
    let result = replace(temporary, path, &claim);
    // An empty sidecar would count as damaged from now on.
    if result.is_err() && Stamp::of(path).is_ok_and(|now| now == Some(claim)) {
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
    use std::cell::Cell;
    use std::path::PathBuf;

    use culler_xmp::{Label, Rating};

    use super::*;

    const FIVE: Change = Change {
        rating: Some(Rating::Stars(5)),
        label: None,
    };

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

    #[test]
    fn starts_again_when_the_file_changes_before_the_rename() {
        for existed in [true, false] {
            let folder = tempfile::tempdir().unwrap();
            let path = sidecar(folder.path());
            if existed {
                fs::write(&path, labelled("before")).unwrap();
            }
            let calls = Cell::new(0);
            let data = save(&path, "CR3", &FIVE, &|| {
                calls.set(calls.get() + 1);
                if calls.get() == 1 {
                    fs::write(&path, labelled("by another app")).unwrap();
                }
            })
            .unwrap();
            assert_eq!(calls.get(), 2);
            assert_eq!(data.rating, Some(Rating::Stars(5)));
            assert_eq!(data.label, Some(Label::Other("by another app".to_owned())));
            assert_eq!(read(&path).unwrap(), data);
            assert_eq!(count(folder.path()), 1);
        }
    }

    /// Same size and time, as after a rename by an app that keeps dates.
    #[cfg(unix)]
    #[test]
    fn notices_another_file_of_the_same_size_and_time() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        fs::write(&path, labelled("one")).unwrap();
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        let calls = Cell::new(0);
        let data = save(&path, "CR3", &FIVE, &|| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                let other = folder.path().join("other");
                fs::write(&other, labelled("two")).unwrap();
                let file = File::options().write(true).open(&other).unwrap();
                file.set_modified(time).unwrap();
                fs::rename(other, &path).unwrap();
            }
        })
        .unwrap();
        assert_eq!(data.label, Some(Label::Other("two".to_owned())));
    }

    #[test]
    fn gives_up_on_a_file_that_never_rests() {
        let folder = tempfile::tempdir().unwrap();
        let path = sidecar(folder.path());
        let calls = Cell::new(0);
        let last = || labelled(&"x".repeat(calls.get() as usize));
        let result = save(&path, "CR3", &FIVE, &|| {
            calls.set(calls.get() + 1);
            fs::write(&path, last()).unwrap();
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
            let result = save(&path, "CR3", &FIVE, &|| {
                fs::remove_dir_all(&folder).unwrap();
            });
            let Err(problem) = result else {
                panic!("saved into nothing")
            };
            assert!(problem.reason().contains("folder is missing"));
            assert!(read(&path).is_err());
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
}
