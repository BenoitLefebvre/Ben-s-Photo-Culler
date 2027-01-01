//! The note about file work that is going on, so that it can be put right if
//! the app or the Mac goes down in the middle.
//!
//! One JSON value per line. The first says what is done; then, for each lot of
//! photos, one line names every step before the first is taken, and one says
//! that all of them have ended. Only the last lot can need a repair.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use culler_core::PhotoId;
use culler_core::files::{Begun, Role, Step, Unit, Work};
use serde::{Deserialize, Serialize};

use super::disk::{Hook, Moment, flush, flush_with, folder};
use crate::platform::file::open_folder;

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Line {
    Work {
        version: u32,
        #[serde(with = "WorkName")]
        work: Work,
        /// How many there are in all.
        photos: usize,
    },
    /// These units are about to be carried out.
    Lot(Vec<UnitLine>),
    /// A unit of the lot that was not begun, since it needs one that failed.
    Passed(usize),
    /// Where the Trash put a file.
    Trashed {
        unit: usize,
        step: usize,
        to: PathBuf,
    },
    /// All copies of the only unit in the lot are complete and compared, and will
    /// now get their names. These are their file numbers.
    Verified(Vec<u64>),
    /// Each unit of the lot is done or was put back. So many photos were done.
    Ended(usize),
    /// After a repair that could not put everything right.
    Repaired {
        /// Units that are whole. Nothing is expected of them any more.
        passed: Vec<usize>,
        known: Vec<Known>,
    },
}

/// How a repair has left a unit. From then on, its sidecars can change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Known {
    pub unit: usize,
    /// So many of its steps are done.
    pub done: usize,
    /// All its files are together. It is still here since it shares names with
    /// one that is not.
    pub is_whole: bool,
    /// There was no sidecar that the steps do not know. If there is one later, it
    /// was made for the photo where it is now.
    pub was_alone: bool,
}

#[derive(Serialize, Deserialize)]
struct UnitLine {
    index: usize,
    photos: Vec<u32>,
    steps: Vec<StepLine>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    needs: Vec<usize>,
    /// The hidden file that each step of a copy is written to first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    temporary: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    beside: Vec<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct StepLine {
    from: PathBuf,
    to: Option<PathBuf>,
    #[serde(with = "RoleName")]
    role: Role,
    size: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Work", rename_all = "snake_case")]
enum WorkName {
    Move,
    CopyThenRemove,
    Copy,
    Rename,
    Trash,
    NewFolder,
    RemoveFolder,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Role", rename_all = "snake_case")]
enum RoleName {
    Photo,
    Sidecar,
    Companion,
}

pub(super) struct Journal<'a> {
    path: PathBuf,
    /// Locked, so that a second instance of the app does not take this work for
    /// one that was cut off.
    file: File,
    length: u64,
    /// Half a line is in it that could not be taken out again.
    is_damaged: bool,
    hook: Hook<'a>,
}

impl<'a> Journal<'a> {
    /// Fails with `AlreadyExists` if there is one.
    pub fn begin(path: &Path, work: Work, photos: usize, hook: Hook<'a>) -> io::Result<Self> {
        fs::create_dir_all(folder(path))?;
        let file = File::create_new(path)?;
        if !lock(&file)? || !is_at(&file, path)? {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let mut journal = Self {
            path: path.to_owned(),
            file,
            length: 0,
            is_damaged: false,
            hook,
        };
        let version = VERSION;
        let line = Line::Work {
            version,
            work,
            photos,
        };
        if let Err(error) = journal.write(&line) {
            // It says nothing, and would be in the way.
            let _ = journal.remove();
            return Err(error);
        }
        Ok(journal)
    }

    /// Safely on the disk before it returns. `temporary` has one path for each
    /// step of a copy.
    pub fn lot<'u>(
        &mut self,
        units: impl IntoIterator<Item = (usize, &'u Unit)>,
        temporary: &[PathBuf],
    ) -> io::Result<()> {
        let units = units.into_iter().map(|(index, unit)| UnitLine {
            index,
            photos: unit.photos.iter().map(|id| id.0).collect(),
            steps: unit.steps.iter().map(StepLine::from).collect(),
            needs: unit.needs.clone(),
            temporary: temporary.to_vec(),
            beside: unit.beside.clone(),
        });
        self.write(&Line::Lot(units.collect()))?;
        self.flush()
    }

    pub fn passed(&mut self, unit: usize) -> io::Result<()> {
        self.write(&Line::Passed(unit))
    }

    /// Not flushed for each file: only a power cut could lose it, and then the
    /// user is told that the file is probably in the Trash.
    pub fn trashed(&mut self, unit: usize, step: usize, to: &Path) -> io::Result<()> {
        let to = to.to_owned();
        self.write(&Line::Trashed { unit, step, to })
    }

    /// Safely on the disk before it returns.
    pub fn verified(&mut self, numbers: Vec<u64>) -> io::Result<()> {
        self.write(&Line::Verified(numbers))?;
        self.flush()
    }

    pub fn ended(&mut self, photos: usize) -> io::Result<()> {
        self.write(&Line::Ended(photos))
    }

    /// The work has ended well.
    pub fn remove(self) -> io::Result<()> {
        fs::remove_file(&self.path)
    }

    fn write(&mut self, line: &Line) -> io::Result<()> {
        let mut text = serde_json::to_vec(line)?;
        text.push(b'\n');
        if self.is_damaged {
            return Err(ErrorKind::InvalidData.into());
        }
        let (first, last) = text.split_at(text.len() / 2);
        let written = self
            .file
            .write_all(first)
            .and_then(|()| (self.hook)(Moment::Noting, &self.path))
            .and_then(|()| self.file.write_all(last));
        if let Err(error) = written {
            // Half a line would make the next one unreadable.
            self.is_damaged = self.take_back().is_err();
            return Err(error);
        }
        self.length += text.len() as u64;
        (self.hook)(Moment::Noted, &self.path)
    }

    /// Back to the end of the last whole line.
    fn take_back(&mut self) -> io::Result<()> {
        self.file.set_len(self.length)?;
        self.file.seek(SeekFrom::Start(self.length))?;
        Ok(())
    }

    fn flush(&self) -> io::Result<()> {
        flush_with(&self.file, &|| (self.hook)(Moment::Flush, &self.path))?;
        // Its name, too. Some drives do not offer this.
        let _ = open_folder(folder(&self.path)).and_then(|folder| flush(&folder));
        (self.hook)(Moment::Noted, &self.path)
    }
}

/// After this time, a lock is that of another instance at work.
const LOCK_TIME: Duration = Duration::from_secs(2);

/// Whether `path` leads to the open `file`.
fn is_at(file: &File, path: &Path) -> io::Result<bool> {
    use crate::platform::file::{identity_behind, identity_of};
    let there = identity_behind(path, &fs::metadata(path)?)?;
    Ok(identity_of(file, &file.metadata()?)?.number == there.number)
}

/// Whether the lock could be had. Drives without locks count as if it was.
fn lock(file: &File) -> io::Result<bool> {
    match crate::platform::file::try_lock(file) {
        Ok(()) => Ok(true),
        Err(fs::TryLockError::WouldBlock) => Ok(false),
        Err(fs::TryLockError::Error(_)) => Ok(true),
    }
}

impl From<&Step> for StepLine {
    fn from(step: &Step) -> Self {
        Self {
            from: step.from.clone(),
            to: step.to.clone(),
            role: step.role,
            size: step.size,
        }
    }
}

/// What a journal says about work that was cut off.
#[derive(Debug)]
pub(super) struct Record {
    pub work: Work,
    pub photos: usize,
    /// Photos finished in the lots before the last.
    pub done: usize,
    /// The last lot, if it did not end.
    pub lot: Vec<Started>,
}

#[derive(Debug, PartialEq)]
pub(super) struct Started {
    pub begun: Begun,
    /// For each step of a copy.
    pub temporary: Vec<PathBuf>,
    /// Whether these files are complete and compared.
    pub is_verified: bool,
    pub known: Option<Known>,
}

/// A journal that nobody is writing.
pub(super) struct Left {
    /// `None` if nothing was begun.
    pub record: Option<Record>,
    path: PathBuf,
    /// Keeps the lock.
    file: File,
}

impl Left {
    /// `None` if there is no journal, or another instance is at work. An error
    /// if it cannot be understood.
    pub fn open(path: &Path) -> io::Result<Option<Self>> {
        let open = |can_write| File::options().read(true).write(can_write).open(path);
        let file = open(true).or_else(|error| match error.kind() {
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => open(false),
            _ => Err(error),
        });
        let file = match file {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        // A program that is just being started, as the decoder can be, has the
        // files of this app for a moment, and the lock with them.
        let start = Instant::now();
        while !lock(&file)? {
            if start.elapsed() > LOCK_TIME {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(5));
        }
        Ok(Some(Self {
            record: parse(&fs::read(path)?)?,
            path: path.to_owned(),
            file,
        }))
    }

    pub fn remove(self) -> io::Result<()> {
        fs::remove_file(&self.path)
    }

    /// Notes what a repair has found out, in one line at the end. A line that is
    /// cut off does not count, so at any moment either all of it is noted or
    /// nothing.
    pub fn repaired(
        &mut self,
        passed: Vec<usize>,
        known: Vec<Known>,
        hook: Hook,
    ) -> io::Result<()> {
        let text = fs::read(&self.path)?;
        let end = text.iter().rposition(|&byte| byte == b'\n');
        // Not a part of a line that was cut off before.
        let length = end.map_or(0, |end| end as u64 + 1);
        self.file.set_len(length)?;
        self.file.seek(SeekFrom::Start(length))?;
        let mut journal = Journal {
            path: self.path.clone(),
            file: self.file.try_clone()?,
            length,
            is_damaged: false,
            hook,
        };
        let line = Line::Repaired { passed, known };
        journal.write(&line)?;
        journal.flush()
    }
}

fn parse(text: &[u8]) -> io::Result<Option<Record>> {
    // The end of the last line is missing if it was cut off while writing. What
    // it says was not begun yet, or is found out by looking.
    let end = text.iter().rposition(|&byte| byte == b'\n').unwrap_or(0);
    let mut record: Option<Record> = None;
    for line in text[..end].split(|&byte| byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let line: Line = serde_json::from_slice(line)?;
        let Some(record) = &mut record else {
            let Line::Work {
                version: VERSION,
                work,
                photos,
            } = line
            else {
                return Err(ErrorKind::InvalidData.into());
            };
            record = Some(Record {
                work,
                photos,
                done: 0,
                lot: Vec::new(),
            });
            continue;
        };
        record.add(line)?;
    }
    Ok(record)
}

impl Record {
    fn add(&mut self, line: Line) -> io::Result<()> {
        let unknown = || io::Error::from(ErrorKind::InvalidData);
        match line {
            Line::Work { .. } => return Err(unknown()),
            Line::Lot(units) => self.lot = units.into_iter().map(Started::from).collect(),
            Line::Passed(index) => self.lot.retain(|unit| unit.begun.index != index),
            Line::Trashed { unit, step, to } => {
                let mut units = self.lot.iter_mut();
                let unit = units.find(|started| started.begun.index == unit);
                let step = unit.and_then(|unit| unit.begun.unit.steps.get_mut(step));
                step.ok_or_else(unknown)?.to = Some(to);
            }
            Line::Verified(numbers) => {
                let [unit] = &mut self.lot[..] else {
                    return Err(unknown());
                };
                unit.begun.placed = numbers.into_iter().map(Some).collect();
                unit.is_verified = true;
            }
            Line::Repaired { passed, known } => {
                self.lot.retain(|unit| !passed.contains(&unit.begun.index));
                for unit in &mut self.lot {
                    let now = known.iter().find(|known| known.unit == unit.begun.index);
                    unit.known = now.cloned().or(unit.known.take());
                }
            }
            Line::Ended(photos) => {
                self.done += photos;
                self.lot.clear();
            }
        }
        Ok(())
    }
}

impl From<UnitLine> for Started {
    fn from(line: UnitLine) -> Self {
        let steps = line.steps.into_iter().map(|step| Step {
            from: step.from,
            to: step.to,
            role: step.role,
            size: step.size,
        });
        let steps: Vec<Step> = steps.collect();
        Self {
            begun: Begun {
                index: line.index,
                placed: vec![None; steps.len()],
                unit: Unit {
                    photos: line.photos.into_iter().map(PhotoId).collect(),
                    bytes: steps.iter().map(|step| step.size).sum(),
                    steps,
                    needs: line.needs,
                    beside: line.beside,
                },
            },
            temporary: line.temporary,
            is_verified: false,
            known: None,
        }
    }
}
