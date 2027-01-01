//! Moving, copying, renaming and trashing photos of the open folder, and taking
//! that back.
//!
//! # Use by the window
//!
//! `prepare_files` finds out what an order would do; when it is done,
//! `take_prepared` gives the plan, with names that clash and photos that have to
//! stay. The user says yes, and `run_files` starts it. `file_progress` says how
//! far it is, and `take_outcome`, once, how it ended. What the user must know is
//! in `errors` and `notice` as well. From its start on, the work is in the one
//! history that `undo` and `redo` walk through.
//!
//! None of this waits or looks at a file: a thread of its own does, see
//! [`crate::files`]. Everything else can go on meanwhile, also in another folder.
//! Only undo waits for the end, and one piece of work runs at a time.
//!
//! # What was cut off
//!
//! When the library is made, that thread looks for work that a crash has cut off
//! and puts it right. Until then, no folder is scanned that this is about: it
//! would be seen with half of a photo's files. If a drive is needed that is not
//! there, new work has to wait, and `leftover` says for what.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::SystemTime;

use culler_core::files::{Done, FilePlan, OnClash, Role, Skipped, Step, Work};
use culler_core::{Entry, Photo, PhotoId, composed_path};
use culler_xmp::Rating;

use super::held::HeldNote;
use super::{FolderChange, Library};
use crate::files::{
    CHANGED_ELSEWHERE, FileEvent, FileWorker, Order, Outcome, Prepared, Rejected, STOPPED,
    follow_steps, is_copy, name,
};
use crate::jobs::Outbox;
use crate::moved::{Moved, Mover};
use crate::numbers::{count as count_of, plural};

/// The name of the note about ratings that wait, beside the one about the work.
const HELD: &str = "held-ratings.json";

/// While work runs, for everything that has to wait for it.
pub const STILL_MOVING: &str = "Files are still being moved.";

/// Begins what is said when new work has to wait for `leftover`. The rest says
/// where in the window that is.
pub const PUT_RIGHT_FIRST: &str = "Earlier file work has to be put right first.";

/// Names in one message, before it only counts.
const NAMES: usize = 5;

/// What is going on now.
#[derive(Debug, Clone, PartialEq)]
pub struct FileProgress {
    pub work: Work,
    /// Such as `Moving 3 photos from “in” to “out”`.
    pub text: String,
    /// The folder that the photos go to, if there is one.
    pub to: Option<PathBuf>,
    /// Done or not possible, and all.
    pub photos: (usize, usize),
    pub bytes: (u64, u64),
    pub is_stopping: bool,
    /// Photos that take over each other's names are renamed together. While that
    /// goes on, `stop_files` has to wait for the last of them.
    pub can_stop: bool,
}

/// What `undo` or `redo` would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndoHint {
    /// Ratings and labels.
    Marks,
    Files {
        /// As in `FileProgress`.
        text: String,
        /// It has touched nothing in the open folder, so nobody would see it
        /// being undone. Ask first.
        is_elsewhere: bool,
    },
}

pub(super) struct FileWork {
    /// `None` if the library was made without a journal, and after `shutdown`.
    pub(super) worker: Option<FileWorker>,
    /// Who asked for each plan that is still being made, the oldest first.
    pub(super) asked: VecDeque<Asked>,
    /// What the user asked for last.
    photos: Vec<Photo>,
    /// Those are to go only while they are rejected.
    is_about_rejects: bool,
    prepared: Option<Prepared>,
    /// The same for `prepare_folder`.
    pub(super) prepared_folder: Option<Prepared>,
    pub(super) folder_changes: Vec<FolderChange>,
    job: Option<Job>,
    outcome: Option<Outcome>,
    /// What undo has to be about to take back the last work of the user. `None`
    /// if that did nothing.
    last_done: Option<u64>,
    /// All file work in the history.
    past: HashMap<u64, Past>,
    last_work: u64,
    repair: Repair,
    /// A repair that is not waited for any longer. Ratings of its photos stay held.
    held: Option<Mover>,
    saving: Option<Saving>,
    /// What could not be repaired yet.
    leftover: Option<Vec<String>>,
    /// The photos that this is about, before and after.
    pub(super) leftover_photos: Vec<PathBuf>,
    /// Trying again can put it right.
    is_repairable: bool,
    /// The user has asked for that, and there is no answer yet.
    is_repair_asked: bool,
    /// Where the note about work going on is kept.
    note: Option<PathBuf>,
    /// The size and date of the photos of the last lot, by their main files before it.
    pub(super) before_move: HashMap<PathBuf, (u64, SystemTime)>,
    /// The same for a repair that is going on.
    pub(super) before_repair: HashMap<PathBuf, (u64, SystemTime)>,
    /// About ratings that wait for all this. None without `worker`.
    pub(super) held_note: Option<HeldNote>,
    /// The open folder is scanned once the repair is over.
    is_scan_due: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Asked {
    User,
    /// For a new folder.
    Folder,
    /// To undo or redo.
    History,
}

/// How far the thread is with work that was cut off.
enum Repair {
    /// It is not known yet whether there is any.
    Unknown,
    /// Going on in these folders.
    In(Vec<PathBuf>),
    Over,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Do,
    Undo,
    Redo,
}

/// The work going on, from the order until its end.
pub(super) struct Job {
    number: u64,
    purpose: Purpose,
    work: Work,
    text: String,
    to: Option<PathBuf>,
    /// What is undone or redone.
    past: Option<Past>,
    /// The photos as they were given to the thread.
    photos: HashMap<PhotoId, Photo>,
    /// Those that have moved, as they are now.
    moved: HashMap<PhotoId, Photo>,
    /// By their main files before.
    ids: HashMap<PathBuf, PhotoId>,
    /// Where the plan puts each file.
    targets: HashMap<PathBuf, PathBuf>,
    /// Those in the plan.
    planned: HashSet<PhotoId>,
    /// Those that the plan leaves out.
    skipped: Vec<Skipped>,
    /// If they are to go only while they are rejected: what is known of that,
    /// from the last time that they were in the list.
    rejected: Option<HashMap<PhotoId, Rejected>>,
    /// Those that wait to be moved have the number of a mover.
    mover: Option<u64>,
    waiting: Option<Waiting>,
    progress: (usize, usize),
    bytes: (u64, u64),
    /// Of photos that are renamed together, the part that is done.
    together: Option<(usize, usize)>,
    is_stopping: bool,
}

/// The thread waits until these photos can be moved.
struct Waiting {
    mover: Mover,
    /// Their main files, if it is still to be told how they are now.
    mains: Vec<PathBuf>,
}

/// A repair waits until no rating of these photos is still to be saved.
struct Saving {
    photos: Vec<PathBuf>,
    /// `None` if there are no photos.
    mover: Option<Mover>,
    go_on: Sender<Mover>,
}

/// Work that can be undone or redone.
struct Past {
    work: Work,
    done: Vec<Done>,
    /// The photos where they are now, with the ids in `done`.
    photos: HashMap<PhotoId, Photo>,
    /// What the user has done, also once that is undone.
    label: Label,
    folders: HashSet<PathBuf>,
}

#[derive(Clone)]
struct Label {
    work: Work,
    /// Of the first photo.
    from: PathBuf,
    to: Option<PathBuf>,
}

impl FileWork {
    pub fn new(worker: Option<FileWorker>, note: Option<PathBuf>, outbox: &Arc<Outbox>) -> Self {
        let held_file = worker.as_ref().and(note.as_ref());
        let held_file = held_file.map(|note| note.with_file_name(HELD));
        if let Some(worker) = &worker {
            worker.repair();
        }
        Self {
            // Without a thread, nobody would say that it is over.
            repair: match &worker {
                Some(worker) if worker.is_alive() => Repair::Unknown,
                _ => Repair::Over,
            },
            held: None,
            saving: None,
            worker,
            asked: VecDeque::new(),
            photos: Vec::new(),
            is_about_rejects: false,
            prepared: None,
            prepared_folder: None,
            folder_changes: Vec::new(),
            job: None,
            outcome: None,
            last_done: None,
            past: HashMap::new(),
            last_work: 0,
            leftover: None,
            leftover_photos: Vec::new(),
            is_repairable: false,
            is_repair_asked: false,
            note,
            before_move: HashMap::new(),
            before_repair: HashMap::new(),
            held_note: held_file.map(|file| HeldNote::open(file, Arc::clone(outbox))),
            is_scan_due: false,
        }
    }

    /// Nothing is known of a run that was cut off, or it is put right, as far as that
    /// is possible now.
    pub(super) fn is_repair_over(&self) -> bool {
        matches!(self.repair, Repair::Over)
    }

    /// Where the work going on can put the photo with this main file, and whether it
    /// is copied there.
    pub(super) fn places_of(&self, photo: &Path) -> (Vec<PathBuf>, bool) {
        if let Some(job) = &self.job
            && let Some(to) = job.targets.get(photo)
        {
            return (vec![to.clone()], is_copy(job.work));
        }
        if self.job.is_some() || self.leftover.is_none() && self.is_repair_over() {
            return (Vec::new(), false);
        }
        // One of those before and after the repair.
        let others = self.leftover_photos.iter();
        let others =
            others.filter(|other| *other != photo && other.extension() == photo.extension());
        (others.cloned().collect(), false)
    }

    fn new_number(&mut self) -> u64 {
        self.last_work += 1;
        self.last_work
    }
}

impl Library {
    /// With stand-ins for what the work needs, as if the app had just started.
    #[cfg(test)]
    pub(crate) fn work_with(&mut self, journal: PathBuf, tools: crate::files::Tools) {
        let to = std::sync::Arc::clone(&self.tools.outbox);
        let events = move |event| to.send(crate::jobs::Finished::Files(event));
        let worker = FileWorker::with_tools(journal.clone(), Box::new(events), tools);
        self.files = FileWork::new(Some(worker), Some(journal), &self.tools.outbox);
    }

    /// The same, as right after a run that has left the files of all photos in the
    /// list in two places. The repair begins.
    #[cfg(test)]
    pub(crate) fn repair_after_run(&mut self, journal: PathBuf, tools: crate::files::Tools) {
        let paths: Vec<_> = self.photos.iter().map(|p| p.primary.clone()).collect();
        let photos = self.photos.iter().map(|p| (p.id, p.clone())).collect();
        let held = (self.freeze(&paths), photos);
        let to = std::sync::Arc::clone(&self.tools.outbox);
        let events = move |event| to.send(crate::jobs::Finished::Files(event));
        let worker = FileWorker::holding(journal.clone(), Box::new(events), tools, held);
        self.files = FileWork::new(Some(worker), Some(journal), &self.tools.outbox);
    }

    /// Finds out what `order` would do to these photos, without doing any of it.
    /// `take_prepared` has the answer later. An earlier question that is not
    /// answered yet is dropped, so this can be called again when the user changes
    /// the order.
    ///
    /// An error, as a sentence for the user, if there can be no other work now.
    pub fn prepare_files(
        &mut self,
        ids: &[PhotoId],
        order: Order,
        on_clash: OnClash,
    ) -> Result<(), String> {
        self.check_files()?;
        let listed = ids.iter().filter_map(|id| self.index.get(id));
        let photos: Vec<Photo> = listed.map(|&index| self.photos[index].clone()).collect();
        let files = &mut self.files;
        files.prepared = None;
        files.photos.clone_from(&photos);
        files.is_about_rejects = matches!(order, Order::TrashRejects);
        files.asked.push_back(Asked::User);
        if let Some(worker) = &files.worker {
            worker.prepare(photos, order, on_clash);
        }
        Ok(())
    }

    /// Fails with a sentence for the user if no file work can start now.
    pub(crate) fn check_files(&self) -> Result<(), String> {
        if self.files.job.is_some() {
            return Err(STILL_MOVING.to_owned());
        }
        if let Some(lines) = &self.files.leftover {
            // They can be longer than the window that shows this.
            let below = match lines.len() {
                0 | 1 => "See the message below.".to_owned(),
                many => format!("See the {} messages below.", count_of(many)),
            };
            return Err(format!("{PUT_RIGHT_FIRST} {below}"));
        }
        match &self.files.worker {
            Some(worker) if worker.is_alive() => Ok(()),
            _ => Err("This app cannot work on files now. Start it again.".to_owned()),
        }
    }

    /// The answer to the last `prepare_files`, once. Look at `problem` first,
    /// then at `clashes` and at the photos in `plan.skipped`.
    pub fn take_prepared(&mut self) -> Option<Prepared> {
        self.files.prepared.take()
    }

    /// Carries out the plan of the last `take_prepared`. If something came in
    /// between, nothing happens but that `notice` or `errors` says why.
    pub fn run_files(&mut self, plan: FilePlan) {
        if let Err(reason) = self.check_files() {
            self.notice = Some(reason);
            return;
        }
        let photos = match plan.work {
            // Those may be for an order that is still being decided.
            Work::NewFolder | Work::RemoveFolder => Vec::new(),
            _ => std::mem::take(&mut self.files.photos),
        };
        let photos = photos.into_iter().map(|photo| (photo.id, photo)).collect();
        // Naming a folder that was just made belongs to that, as one step.
        let renamed = self.new_folder_of(&plan);
        let is_new = renamed.is_none();
        let number = renamed.unwrap_or_else(|| self.files.new_number());
        let label = Label::of(plan.work, plan.units.iter().flat_map(|unit| &unit.steps));
        let mut job = Job::new(number, Purpose::Do, plan.work, photos, &label);
        job.start(&plan);
        job.text = label.text(job.progress.1);
        if plan.work == Work::Trash && self.files.is_about_rejects {
            job.rejected = Some(self.rejected(&job));
        }
        // For renaming, the user has been told which photos cannot.
        if matches!(
            plan.work,
            Work::Move | Work::CopyThenRemove | Work::Copy | Work::Trash
        ) {
            job.skipped.clone_from(&plan.skipped);
        }
        if is_new && !plan.units.is_empty() {
            self.undo.push_files(number);
        }
        self.notice = None;
        self.files.outcome = None;
        self.stop_looking_for_held();
        self.files.job = Some(job);
        if let Some(worker) = &self.files.worker {
            worker.run(plan);
        }
    }

    /// The work that has made the folder that this plan names.
    fn new_folder_of(&self, plan: &FilePlan) -> Option<u64> {
        let step = plan.units.first()?.steps.first()?;
        if plan.work != Work::NewFolder || step.to.is_none() {
            return None;
        }
        let is_it = |past: &Past| {
            let made = past.done.iter().flat_map(|done| &done.unit.steps);
            let mut made = made.map(|step| step.to.as_ref().unwrap_or(&step.from));
            past.work == Work::NewFolder && made.any(|folder| *folder == step.from)
        };
        let mut past = self.files.past.iter();
        past.find(|(_, past)| is_it(past))
            .map(|(number, _)| *number)
    }

    /// Ends the work after the photo that it is at. The outcome comes all the
    /// same, and what was done can be undone.
    pub fn stop_files(&mut self) {
        if let Some(job) = &mut self.files.job {
            job.is_stopping = true;
            if let Some(worker) = &self.files.worker {
                worker.stop();
            }
        }
    }

    /// The work going on, also to undo or redo something. `None` if there is
    /// none.
    pub fn file_progress(&self) -> Option<FileProgress> {
        let job = self.files.job.as_ref()?;
        let (done, all) = job.progress;
        // All of these photos are finished together.
        let part = job.together.map_or(0, |(steps, of)| {
            (all.saturating_sub(done)) * steps / of.max(1)
        });
        Some(FileProgress {
            work: job.work,
            text: job.text.clone(),
            to: job.to.clone(),
            photos: (done + part, all),
            bytes: job.bytes,
            is_stopping: job.is_stopping,
            can_stop: job.together.is_none(),
        })
    }

    /// How the last work ended, once. Not for undo and redo: `errors` and
    /// `notice` say all about these.
    pub fn take_outcome(&mut self) -> Option<Outcome> {
        self.files.outcome.take()
    }

    /// The number of the last work that was not an undo or redo, unless nothing
    /// came of it. See `is_next_undo`.
    pub fn last_done(&self) -> Option<u64> {
        self.files.last_done
    }

    /// Whether `undo` would take back just this work.
    pub fn is_next_undo(&self, number: u64) -> bool {
        self.undo.next_undo() == Some(&Entry::Files(number))
    }

    pub fn next_undo(&self) -> Option<UndoHint> {
        self.hint(self.undo.next_undo()?)
    }

    pub fn next_redo(&self) -> Option<UndoHint> {
        self.hint(self.undo.next_redo()?)
    }

    fn hint(&self, entry: &Entry) -> Option<UndoHint> {
        let Entry::Files(number) = entry else {
            return Some(UndoHint::Marks);
        };
        let Some(past) = self.files.past.get(number) else {
            // It is going on.
            let job = self.files.job.as_ref()?;
            return Some(UndoHint::Files {
                text: job.text.clone(),
                is_elsewhere: false,
            });
        };
        Some(UndoHint::Files {
            text: past.label.text(past.count()),
            // No photo moves for a folder, and only an empty one is removed.
            is_elsewhere: past.work != Work::NewFolder
                && past.work != Work::RemoveFolder
                && !past.folders.iter().any(|folder| self.shows(folder)),
        })
    }

    /// Whether photos in this folder are in the list.
    pub(super) fn shows(&self, folder: &Path) -> bool {
        let (folder, root) = (path_key(folder), path_key(&self.root));
        folder == root || self.is_recursive && folder.starts_with(root)
    }

    /// What was cut off or could not be put back, and is not put right yet, one
    /// sentence or more each. New work has to wait for that. If a drive is
    /// missing, it is put right as soon as that is back.
    pub fn leftover(&self) -> Option<&[String]> {
        self.files.leftover.as_deref()
    }

    /// As if file work had ended with this error, and with what is left of it after
    /// a repair that failed. For tests of what the window makes of long texts.
    #[doc(hidden)]
    pub fn pretend_refused(&mut self, error: String, leftover: Option<Vec<String>>) {
        self.errors.push(error);
        self.files.leftover = leftover;
        self.files.is_repairable = true;
    }

    /// Where the photos of `leftover` can be: each at its place before the work or
    /// at the one after.
    pub fn leftover_photos(&self) -> &[PathBuf] {
        &self.files.leftover_photos
    }

    /// Whether `repair_files` can put `leftover` right. If not, there is only
    /// `forget_leftover`.
    pub fn can_repair_files(&self) -> bool {
        self.files.leftover.is_some() && self.files.is_repairable
    }

    /// Whether `repair_files` has not ended yet.
    pub fn is_repairing_files(&self) -> bool {
        self.files.is_repair_asked
    }

    /// The folder with the note about `leftover`.
    pub fn note_folder(&self) -> Option<&Path> {
        self.files.note.as_deref()?.parent()
    }

    /// Tries again to put `leftover` right.
    pub fn repair_files(&mut self) {
        self.files.is_repair_asked = self.files.worker.is_some();
        if let Some(worker) = &self.files.worker {
            worker.repair();
        }
    }

    /// Leaves the files of `leftover` as they are. Only for a user who has read
    /// it and says so.
    pub fn forget_leftover(&mut self) {
        if self.files.leftover.is_some() {
            self.give_up_held();
            if let Some(worker) = &self.files.worker {
                worker.forget_leftover();
            }
        }
    }

    /// Whether `file_progress` has something.
    pub fn is_working_on_files(&self) -> bool {
        self.files.job.is_some()
    }

    /// The list of photos is empty only because files are still being moved.
    pub fn waits_for_files(&self) -> bool {
        !self.is_listed
            && (self.files.is_scan_due || crate::moved::lock(&self.shared).gate.has_lots_before())
    }

    /// Whether the scan of the open folder has to wait for a repair.
    pub(super) fn is_being_repaired(&mut self) -> bool {
        self.files.is_scan_due = match &self.files.repair {
            Repair::Unknown => true,
            Repair::In(folders) => folders
                .iter()
                .any(|folder| self.shows(folder) || self.root.starts_with(folder)),
            Repair::Over => false,
        };
        self.files.is_scan_due
    }

    /// Whether undo and redo have to wait. The user is told so.
    pub(super) fn is_history_busy(&mut self) -> bool {
        let is_busy = self.files.job.is_some();
        if is_busy {
            self.notice = Some(STILL_MOVING.to_owned());
        }
        is_busy
    }

    /// Whether work on files is the next to undo or redo and cannot start now.
    pub(super) fn is_file_undo_refused(&mut self) -> bool {
        let refused = self.check_files().err();
        let is_refused = refused.is_some();
        if is_refused {
            self.notice = refused;
        }
        is_refused
    }

    pub(super) fn undo_files(&mut self, number: u64) {
        self.take_back(number, Purpose::Undo);
    }

    pub(super) fn redo_files(&mut self, number: u64) {
        self.take_back(number, Purpose::Redo);
    }

    fn take_back(&mut self, number: u64, purpose: Purpose) {
        let Some(mut past) = self.files.past.remove(&number) else {
            self.undo.forget_files(number);
            return;
        };
        let mut photos = HashMap::new();
        let mut spelled = HashMap::new();
        let mut listed = Listed::default();
        for (&id, photo) in &past.photos {
            let index = listed.find(self, photo);
            if let Some(now) = index.map(|index| &self.photos[index])
                && now.primary.as_os_str() != photo.primary.as_os_str()
            {
                let files = [&now.primary, &now.sidecar.path].into_iter();
                let files = files.chain(&now.paired);
                spelled.extend(files.map(|file| (path_key(file), file.clone())));
            }
            let photo = match index {
                Some(index) => Photo {
                    id,
                    ..self.photos[index].clone()
                },
                // It is not known whether that copy is a photo of a list.
                None if past.work == Work::Copy => continue,
                None => photo.clone(),
            };
            photos.insert(id, photo);
        }
        // Everybody has to mean the same paths, also the folder watcher.
        if !spelled.is_empty() {
            let steps = past.done.iter_mut().flat_map(|done| &mut done.unit.steps);
            for to in steps.filter_map(|step| step.to.as_mut()) {
                if let Some(now) = spelled.get(&path_key(to)) {
                    to.clone_from(now);
                }
            }
        }
        let order = Order::Undo {
            work: past.work,
            done: past.done.clone(),
        };
        let given = photos.values().cloned().collect();
        let mut job = Job::new(number, purpose, past.work, photos, &past.label);
        let text = past.label.text(past.count());
        job.text = match purpose {
            Purpose::Undo => format!("Undoing: {}", lower(&text)),
            _ => text,
        };
        // Until there is a plan.
        job.progress.1 = past.count();
        if purpose == Purpose::Undo {
            job.to = past.done.first().and_then(|done| {
                let step = done.unit.steps.first()?;
                step.from.parent().map(Path::to_owned)
            });
        }
        job.past = Some(past);
        self.stop_looking_for_held();
        self.files.job = Some(job);
        self.files.asked.push_back(Asked::History);
        if let Some(worker) = &self.files.worker {
            worker.prepare(given, order, OnClash::Skip);
        }
    }

    /// Whether the window has to draw something.
    pub(super) fn apply_file_event(&mut self, event: FileEvent) -> bool {
        match event {
            FileEvent::Prepared(prepared) => match self.files.asked.pop_front() {
                Some(Asked::History) => self.go_back(prepared),
                Some(Asked::Folder) if self.files.asked.contains(&Asked::Folder) => return false,
                Some(Asked::Folder) => self.files.prepared_folder = Some(prepared),
                // Only the last question counts.
                _ if self.files.asked.contains(&Asked::User) => return false,
                _ => self.files.prepared = Some(prepared),
            },
            FileEvent::Freeze(mains) => {
                let mover = self.freeze(&mains);
                self.wait(mover, mains);
            }
            FileEvent::Settle(mover) => self.wait(mover, Vec::new()),
            FileEvent::Copied(bytes) => {
                if let Some(job) = &mut self.files.job {
                    job.bytes.0 = (job.bytes.0 + bytes).min(job.bytes.1);
                }
            }
            FileEvent::Together { done, all } => {
                if let Some(job) = &mut self.files.job {
                    job.together = Some((done, all));
                }
            }
            FileEvent::UnitDone(done) => {
                if let Some(job) = &mut self.files.job {
                    job.together = None;
                    job.progress.0 += count(&done);
                    if !is_copy(job.work) {
                        job.bytes.0 += done.unit.bytes;
                    }
                }
            }
            FileEvent::UnitFailed { photos, .. } => {
                if let Some(job) = &mut self.files.job {
                    job.together = None;
                    job.progress.0 = (job.progress.0 + photos.len()).min(job.progress.1);
                }
                // Another photo can have had its name until that was taken back.
                let frozen = photos.iter().filter(|it| self.frozen.contains_key(*it));
                for id in frozen.filter_map(|photo| self.ids.get(photo)) {
                    self.tools.queue.doubt_begun(*id);
                }
            }
            FileEvent::Finished(outcome) => self.finish_files(outcome),
            FileEvent::Repairing {
                folders,
                photos,
                files,
                steps,
                go_on,
            } => {
                let files = files.into_iter();
                let files = files.map(|(path, file)| (composed_path(&path), file));
                self.files.before_repair = files.collect();
                self.files.repair = Repair::In(folders);
                self.files.leftover_photos.clone_from(&photos);
                self.repair_held(&steps);
                let photos = self.as_listed(photos);
                let mover = (!photos.is_empty()).then(|| self.freeze(&photos));
                self.files.saving = Some(Saving {
                    photos,
                    mover,
                    go_on,
                });
                self.settle_repair();
                self.start_due_scan();
            }
            FileEvent::Repaired {
                found,
                left,
                is_over,
                can_repair,
            } => {
                self.files.repair = Repair::Over;
                self.files.is_repair_asked = false;
                self.files.before_repair.clear();
                self.files.is_repairable = can_repair;
                self.take_repair(found, left, is_over);
                self.start_due_scan();
                self.look_for_held();
            }
        }
        true
    }

    fn start_due_scan(&mut self) {
        if self.files.is_scan_due && !self.is_closed && !self.is_being_repaired() {
            self.start_watch();
        }
    }

    fn wait(&mut self, mover: Mover, mains: Vec<PathBuf>) {
        if let Some(job) = &mut self.files.job {
            job.mover = Some(mover.number());
            job.waiting = Some(Waiting { mover, mains });
        }
        self.settle_files();
    }

    /// Lets the repair go on once nothing is still to be saved beside its photos, and
    /// no other app is getting them.
    /// That does not wait for good: a rating whose sidecar cannot be read is given
    /// up.
    pub(super) fn settle_repair(&mut self) {
        let is_to_save = |main: &PathBuf| {
            let track = self.ratings.get(main);
            track.is_some_and(|track| track.is_sent() || track.is_held())
        };
        let is_in_use = |saving: &Saving| {
            let mover = saving.mover.as_ref();
            mover.is_some_and(|mover| self.is_in_use(mover))
        };
        if self.is_closed && self.files.saving.as_ref().is_some_and(is_in_use) {
            // Nobody will say any more that they have it. The next start repairs.
            self.files.saving = None;
            return;
        }
        let is_quiet =
            |saving: &Saving| !saving.photos.iter().any(is_to_save) && !is_in_use(saving);
        let is_quiet = self.files.saving.as_ref().is_some_and(is_quiet);
        if let Some(saving) = self.files.saving.take_if(|_| is_quiet)
            && let Some(mover) = saving.mover
        {
            let _ = saving.go_on.send(mover);
        }
    }

    /// Tells the thread as soon as its photos can be moved.
    pub(super) fn settle_files(&mut self) {
        self.settle_repair();
        let Some(job) = &self.files.job else { return };
        let is_settled =
            |waiting: &Waiting| self.settled(&waiting.mover) && !self.is_in_use(&waiting.mover);
        if !job.waiting.as_ref().is_some_and(is_settled) {
            return;
        }
        // Copying takes nothing away, so ratings can go to the originals at any time.
        // The thread takes the sidecar of each as it is when its turn comes.
        if job.work == Work::Copy
            && let Some(mover) = job.mover
        {
            self.thaw(mover);
        }
        let Some(job) = &self.files.job else { return };
        let rejected = job.rejected.is_some().then(|| self.rejected(job));
        let mut now = Vec::new();
        for main in job.waiting.iter().flat_map(|waiting| &waiting.mains) {
            let listed = self.ids.get(main).and_then(|id| self.index.get(id));
            if let (Some(&index), Some(&id)) = (listed, job.ids.get(main)) {
                now.push(Photo {
                    id,
                    ..self.photos[index].clone()
                });
            }
        }
        let files = &mut self.files;
        let Some(job) = &mut files.job else { return };
        if let (Some(known), Some(rejected)) = (&mut job.rejected, rejected) {
            known.extend(rejected);
        }
        let known = job.rejected.clone().unwrap_or_default();
        if let (Some(waiting), Some(worker)) = (job.waiting.take(), &files.worker) {
            worker.settled_rejects(now, known, waiting.mover);
        }
    }

    /// Whether the work going on has still to move this photo.
    pub(super) fn is_planned(&self, primary: &Path) -> bool {
        let Some(job) = self.files.job.as_ref() else {
            return false;
        };
        let id = job.ids.get(primary).filter(|id| job.planned.contains(id));
        job.work != Work::Copy && id.is_some_and(|id| !job.moved.contains_key(id))
    }

    /// Of rejects that are about to go, one that the user has given another rating
    /// stays, though that is saved only after they went.
    pub(super) fn spare_unrejected(&self, id: PhotoId) {
        let is_about_rejects = |job: &&Job| job.rejected.is_some();
        let Some(job) = self.files.job.as_ref().filter(is_about_rejects) else {
            return;
        };
        let Some(&index) = self.index.get(&id) else {
            return;
        };
        let photo = &self.photos[index];
        let of_job = job.ids.get(&photo.primary);
        if let (Some(&of_job), Some(worker)) = (of_job, &self.files.worker) {
            worker.spare(of_job, photo.xmp.rating != Some(Rating::Rejected));
        }
    }

    /// Remembers where the photos of the work going on are now.
    pub(super) fn note_moved(&mut self, mover: u64, moved: &[Moved]) {
        self.files.before_move.clear();
        let Some(job) = &mut self.files.job else {
            return;
        };
        if job.mover != Some(mover) {
            return;
        }
        for Moved { from, .. } in moved {
            let mut known = job.moved.values();
            let known = known.find(|photo| photo.primary == *from);
            let known = known.or_else(|| job.photos.get(job.ids.get(from)?));
            if let Some(photo) = known {
                let file = (photo.size, photo.modified);
                self.files.before_move.insert(composed_path(from), file);
            }
        }
        for Moved { from, to } in moved {
            if let (Some(&id), Some(to)) = (job.ids.get(from), to) {
                job.moved.insert(id, Photo { id, ..to.clone() });
            }
        }
    }

    /// Carries out the plan that takes something back.
    fn go_back(&mut self, prepared: Prepared) {
        let Some(job) = &mut self.files.job else {
            return;
        };
        job.start(&prepared.plan);
        job.skipped.clone_from(&prepared.plan.skipped);
        let worker = self.files.worker.as_ref();
        if let (None, false, false, Some(worker)) = (
            &prepared.problem,
            job.is_stopping,
            prepared.plan.units.is_empty(),
            worker,
        ) {
            return worker.run(prepared.plan);
        }
        if prepared.problem.is_none() && !job.is_stopping {
            // The plan has left out everything, and says why.
            return self.finish_files(Outcome::nothing(prepared.plan.work));
        }
        // It can work another time.
        let job = self.files.job.take();
        if let Some(Job {
            number,
            purpose,
            past: Some(past),
            ..
        }) = job
        {
            self.files.past.insert(number, past);
            match purpose {
                Purpose::Redo => self.undo.offer_redo(number),
                _ => self.undo.offer_undo(number),
            }
        }
        self.notice = prepared.problem;
    }

    fn finish_files(&mut self, mut outcome: Outcome) {
        let Some(mut job) = self.files.job.take() else {
            return;
        };
        // What it still holds is released.
        job.waiting = None;
        for failed in &outcome.failed {
            // What the app knows of it is not true any more.
            if failed.reason == CHANGED_ELSEWHERE {
                self.ratings.reload(&failed.photo);
            }
        }
        self.tell_outcome(&job, &outcome);
        self.note_folders(&outcome);
        let last_done = self.remember(&mut job, &mut outcome);
        if outcome.needs_repair {
            self.repair_files();
        }
        if job.purpose == Purpose::Do {
            outcome.failed.splice(..0, std::mem::take(&mut job.skipped));
            self.files.last_done = last_done;
            self.files.outcome = Some(outcome);
        }
        let undo = &self.undo;
        self.files.past.retain(|number, _| undo.has_files(*number));
    }

    /// Puts what was done into the history. Returns the number of what is to be
    /// taken back first, if anything was done.
    fn remember(&mut self, job: &mut Job, outcome: &mut Outcome) -> Option<u64> {
        let number = job.number;
        let done = outcome.done.clone();
        let copied = outcome.copied.clone();
        let is_undo = job.purpose == Purpose::Undo;
        let before = job.past.take();
        let label = match &before {
            Some(past) => past.label.clone(),
            None => Label::of(job.work, done.iter().flat_map(|done| &done.unit.steps)),
        };
        let ids = |done: &[Done]| -> HashSet<PhotoId> {
            let ids = done.iter().flat_map(|done| &done.unit.photos);
            ids.copied().collect()
        };
        let finished: HashSet<PhotoId> = &ids(&done) | &ids(&copied);
        let is_nothing = done.is_empty();
        if !is_nothing {
            let past = Past::new(outcome.work, done, job, label.clone());
            self.files.past.insert(number, past);
        } else if job.purpose != Purpose::Do || !self.files.past.contains_key(&number) {
            self.undo.forget_files(number);
        }
        // What is left of it can be tried once more, unless that has just led to
        // nothing: it would be in the way of everything before it.
        if let Some(mut before) = before
            && (outcome.is_stopped || !is_nothing)
        {
            before.done.retain(|done| {
                let mut ids = done.unit.photos.iter();
                ids.any(|id| job.planned.contains(id) && !finished.contains(id))
            });
            if !before.done.is_empty() {
                let rest = self.files.new_number();
                self.files.past.insert(rest, before);
                match is_undo {
                    true => self.undo.offer_undo(rest),
                    false => self.undo.offer_redo(rest),
                }
            }
        }
        let mut last = (!is_nothing).then_some(number);
        // They are at both places now. To take that back is to undo a copy.
        if !copied.is_empty() {
            let copy = self.files.new_number();
            last = Some(copy);
            let label = Label {
                work: Work::Copy,
                ..label
            };
            let past = Past::new(Work::Copy, copied, job, label);
            self.files.past.insert(copy, past);
            match is_undo {
                true => self.undo.offer_redo(copy),
                false => self.undo.offer_undo(copy),
            }
        }
        last
    }

    fn tell_outcome(&mut self, job: &Job, outcome: &Outcome) {
        // The user has just said so.
        let is_told = |failed: &&Skipped| !(outcome.is_stopped && failed.reason == STOPPED);
        let failed = outcome.failed.iter().filter(is_told);
        let is_named = job.purpose == Purpose::Do && self.files.past.contains_key(&job.number);
        let verb = if is_named { "named" } else { job.verb() };
        let failed: Vec<&Skipped> = job.skipped.iter().chain(failed).collect();
        self.errors.extend(failures(&failed, verb));
        let done: usize = outcome.done.iter().map(count).sum();
        let all = job.past.as_ref().map_or(job.progress.1, Past::count);
        self.notice = match job.purpose {
            Purpose::Do if !outcome.is_stopped => return,
            Purpose::Do => Some(format!(
                "Stopped. {} of {} {verb}.",
                count_of(done),
                photos(all)
            )),
            purpose => {
                let label = job.past.as_ref().map(|past| past.label.text(all));
                let text = label.map(|label| lower(&label)).unwrap_or_default();
                let (whole, stem) = match purpose {
                    Purpose::Undo => ("Undone", "undone"),
                    _ => ("Done again", "done again"),
                };
                Some(match done {
                    0 => format!("Nothing was {stem}: {text}."),
                    _ if done == all => format!("{whole}: {text}."),
                    _ => format!("{whole} for {} of {}: {text}.", count_of(done), photos(all)),
                })
            }
        };
    }

    fn take_repair(&mut self, found: Vec<String>, left: Vec<String>, is_over: bool) {
        let before = self.files.leftover.take().unwrap_or_default();
        let Some(first) = found.first() else {
            self.errors.retain(|line| !before.contains(line));
            return;
        };
        if is_over && left.is_empty() {
            self.errors.retain(|line| !before.contains(line));
            self.notice = Some(match found.len() {
                1 => first.clone(),
                _ => format!("{first} Its files have been put right."),
            });
        } else {
            let lines = if left.is_empty() { &found[1..] } else { &left };
            let mut lines: Vec<String> = lines.iter().map(|l| format!("{first} {l}")).collect();
            if lines.is_empty() {
                lines.push(first.clone());
            }
            // The user may have read and dismissed this already.
            if lines != before {
                self.errors.retain(|line| !before.contains(line));
                self.errors.extend(lines.iter().cloned());
            }
            if !is_over {
                self.files.leftover = Some(lines);
            }
        }
        // Photos may have come and gone.
        if let Some(watch) = &self.watch {
            watch.rescan();
        }
    }

    /// Ends the work after the photo that it is at. `is_ending_files` says when
    /// that is done.
    pub(super) fn close_files(&mut self) {
        if let Some(worker) = &mut self.files.worker {
            worker.close();
        }
        if let Some(job) = &mut self.files.job {
            job.waiting = None;
        }
    }

    /// Whether the thread still works after `close_files`. All its events are
    /// there once it does not.
    pub(super) fn is_ending_files(&self) -> bool {
        self.files.worker.as_ref().is_some_and(FileWorker::is_alive)
    }

    /// Nothing more comes from the thread, or it is not waited for any longer.
    /// What it holds then stays held, as its photos may be on their way.
    pub(super) fn leave_files(&mut self) {
        if let Some(saving) = self.files.saving.take() {
            self.files.held = saving.mover;
        }
        if !self.is_ending_files() {
            self.files.held = None;
        }
        if let Some(mut worker) = self.files.worker.take() {
            worker.leave();
        }
    }
}

impl Job {
    /// The photos by their main files before.
    pub(super) fn ids(&self) -> impl Iterator<Item = (&PathBuf, PhotoId)> {
        self.ids.iter().map(|(main, id)| (main, *id))
    }

    fn new(
        number: u64,
        purpose: Purpose,
        work: Work,
        photos: HashMap<PhotoId, Photo>,
        label: &Label,
    ) -> Self {
        let ids = photos
            .iter()
            .map(|(id, photo)| (photo.primary.clone(), *id));
        Self {
            number,
            purpose,
            work,
            text: String::new(),
            to: label.to.clone(),
            past: None,
            ids: ids.collect(),
            photos,
            moved: HashMap::new(),
            targets: HashMap::new(),
            planned: HashSet::new(),
            skipped: Vec::new(),
            mover: None,
            waiting: None,
            rejected: None,
            progress: (0, 0),
            bytes: (0, 0),
            together: None,
            is_stopping: false,
        }
    }

    fn start(&mut self, plan: &FilePlan) {
        self.work = plan.work;
        self.planned = plan.units.iter().flat_map(|u| &u.photos).copied().collect();
        self.progress.1 = plan.units.iter().map(|unit| unit.photos.len().max(1)).sum();
        self.bytes.1 = plan.units.iter().map(|unit| unit.bytes).sum();
        // By where they are after the steps so far, which can park them.
        let mut starts: HashMap<PathBuf, PathBuf> = HashMap::new();
        for step in plan.units.iter().flat_map(|unit| &unit.steps) {
            if let Some(to) = &step.to {
                let start = starts.remove(&step.from);
                let start = start.unwrap_or_else(|| step.from.clone());
                starts.insert(to.clone(), start);
            }
        }
        self.targets = starts.into_iter().map(|(to, from)| (from, to)).collect();
    }

    /// What happens to the photos.
    fn verb(&self) -> &'static str {
        if self.purpose == Purpose::Undo {
            return "put back";
        }
        match self.past.as_ref().map_or(self.work, |past| past.label.work) {
            Work::Move | Work::CopyThenRemove => "moved",
            Work::Copy => "copied",
            Work::Rename => "renamed",
            Work::Trash => crate::words::own("moved to the Trash"),
            Work::NewFolder => "made",
            Work::RemoveFolder => "removed",
        }
    }
}

impl Past {
    fn new(work: Work, done: Vec<Done>, job: &Job, label: Label) -> Self {
        let mut photos = HashMap::new();
        for done in &done {
            for id in &done.unit.photos {
                let copy = || follow_steps(job.photos.get(id)?, &done.unit.steps);
                if let Some(photo) = job.moved.get(id).cloned().or_else(copy) {
                    photos.insert(*id, photo);
                }
            }
        }
        let steps = done.iter().flat_map(|done| &done.unit.steps);
        let ends = steps.flat_map(|step| [Some(step.from.as_path()), step.to.as_deref()]);
        let folders = ends.flatten().filter_map(Path::parent);
        Self {
            folders: folders.map(Path::to_owned).collect(),
            work,
            done,
            photos,
            label,
        }
    }

    fn count(&self) -> usize {
        self.done.iter().map(count).sum()
    }
}

/// For paths that may be spelled in different ways: drives, choosers and the
/// app disagree about the form of accents, and most drives ignore letter case.
fn path_key(path: &Path) -> PathBuf {
    let path = composed_path(path);
    let key = path.to_str().map(|path| path.to_lowercase().into());
    key.unwrap_or(path)
}

/// Finds photos in the list, also if their paths are spelled differently there.
#[derive(Default)]
struct Listed {
    /// Made only if it is needed.
    keys: Option<HashMap<PathBuf, usize>>,
}

impl Listed {
    /// The index of the photo.
    fn find(&mut self, library: &Library, photo: &Photo) -> Option<usize> {
        let id = library.ids.get(&photo.primary);
        if let Some(&index) = id.and_then(|id| library.index.get(id)) {
            return Some(index);
        }
        let keys = self.keys.get_or_insert_with(|| {
            let photos = library.photos.iter().enumerate();
            photos
                .map(|(index, photo)| (path_key(&photo.primary), index))
                .collect()
        });
        let index = *keys.get(&path_key(&photo.primary))?;
        // Some drives do tell letter case apart.
        let found = &library.photos[index];
        (found.size == photo.size && found.modified == photo.modified).then_some(index)
    }
}

/// The photos of it, or 1 for a folder.
fn count(done: &Done) -> usize {
    done.unit.photos.len().max(1)
}

impl Label {
    fn of<'s>(work: Work, steps: impl Iterator<Item = &'s Step>) -> Self {
        let mut steps = steps.peekable();
        let first = steps.peek().copied();
        let photo = steps.find(|step| step.role == Role::Photo).or(first);
        let folder = |path: &Path| path.parent().unwrap_or(path).to_owned();
        let is_folder = matches!(work, Work::NewFolder | Work::RemoveFolder);
        Self {
            work,
            from: match photo {
                Some(step) if is_folder => step.to.as_ref().unwrap_or(&step.from).clone(),
                Some(step) => folder(&step.from),
                None => PathBuf::new(),
            },
            to: match work {
                Work::Move | Work::CopyThenRemove | Work::Copy => {
                    photo.and_then(|step| Some(folder(step.to.as_ref()?)))
                }
                _ => None,
            },
        }
    }

    fn text(&self, count: usize) -> String {
        let (photos, from) = (photos(count), name(&self.from));
        let to = self.to.as_deref().map(name).unwrap_or_default();
        match self.work {
            Work::Move | Work::CopyThenRemove => {
                format!("Moving {photos} from “{from}” to “{to}”")
            }
            Work::Copy => format!("Copying {photos} from “{from}” to “{to}”"),
            Work::Rename => format!("Renaming {photos} in “{from}”"),
            Work::Trash => {
                let trash = crate::words::trash();
                format!("Moving {photos} from “{from}” to the {trash}")
            }
            Work::NewFolder | Work::RemoveFolder => format!("Making the folder “{from}”"),
        }
    }
}

fn photos(count: usize) -> String {
    match count {
        1 => "1 photo".to_owned(),
        many => plural(many, "photo"),
    }
}

/// To go on with after a colon.
fn lower(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(|first| first.to_ascii_lowercase());
    first.into_iter().chain(letters).collect()
}

/// One line for each reason.
fn failures(failed: &[&Skipped], verb: &str) -> Vec<String> {
    let mut reasons: Vec<(&str, Vec<&Path>)> = Vec::new();
    let mut known: HashMap<&str, usize> = HashMap::new();
    // An undo runs backwards.
    let mut failed = failed.to_vec();
    failed.sort_by(|a, b| a.photo.cmp(&b.photo));
    for failed in failed {
        let index = *known.entry(&failed.reason).or_insert(reasons.len());
        match reasons.get_mut(index) {
            Some((_, photos)) => photos.push(&failed.photo),
            None => reasons.push((&failed.reason, vec![&failed.photo])),
        }
    }
    let lines = reasons.into_iter().map(|(reason, photos)| {
        if let [photo] = photos[..] {
            return format!("“{}” was not {verb}: {reason}.", name(photo));
        }
        let mut names: Vec<String> = photos.iter().take(NAMES).map(|p| name(p)).collect();
        if photos.len() > NAMES {
            names.push(format!("and {} more", count_of(photos.len() - NAMES)));
        }
        let count = count_of(photos.len());
        format!(
            "{count} photos were not {verb}: {reason} ({}).",
            names.join(", ")
        )
    });
    lines.collect()
}

#[cfg(test)]
mod tests;
