//! The worker with stand-ins for the Trash and for whatever can go wrong. What
//! needs none of that is in `tests/file_work.rs`.

#[path = "../../tests/support/drive.rs"]
pub(crate) mod drive;
#[path = "../../tests/support/vdisk.rs"]
pub(crate) mod vdisk;
// It ends a process with a signal of unix.
#[cfg(unix)]
mod kill;
mod left;
mod probe;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, ErrorKind};
#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use culler_core::files::{FilePlan, NEEDED, OnClash, Role, Work};
use culler_core::{FileKind, Photo, PhotoId, SharedSidecar, SidecarPath};

use super::disk::Moment;
use super::prepare::prepare;
use super::repair::repair_with;
use super::run::{Runner, Settled};
use super::*;
use crate::jobs::{Finished, Outbox};
use crate::moved::Shared;

/// The app knows a Trash by its name, which is another one on Windows.
const TRASH: &str = if cfg!(windows) {
    "$Recycle.Bin"
} else {
    ".Trash"
};

/// A folder with photos, and everything a worker needs beside it.
struct Desk {
    folder: tempfile::TempDir,
    photos: Vec<Photo>,
}

impl Desk {
    /// Each photo is a raw file, with a sidecar and a companion. Every file has
    /// a content of its own.
    fn new(names: &[&str]) -> Self {
        Self::within(tempfile::tempdir().unwrap(), names)
    }

    fn within(folder: tempfile::TempDir, names: &[&str]) -> Self {
        fs::create_dir(folder.path().join("in")).unwrap();
        fs::create_dir(folder.path().join("out")).unwrap();
        let mut desk = Self {
            folder,
            photos: Vec::new(),
        };
        for (id, name) in (0..).zip(names) {
            desk.photos.push(make(&desk.input(), id, name));
        }
        desk
    }

    fn path(&self) -> &Path {
        self.folder.path()
    }

    fn input(&self) -> PathBuf {
        self.path().join("in")
    }

    fn output(&self) -> PathBuf {
        self.path().join("out")
    }

    fn journal(&self) -> PathBuf {
        self.path().join("support/work.journal")
    }

    fn rename(&self, names: &[&str]) -> Order {
        let names = names.iter().map(|name| (*name).to_owned());
        Order::Rename(
            self.photos
                .iter()
                .map(|photo| photo.id)
                .zip(names)
                .collect(),
        )
    }

    fn transfer(&self, how: How) -> Order {
        Order::Transfer {
            to: self.output(),
            how,
        }
    }

    fn plan(&self, order: &Order) -> FilePlan {
        let prepared = prepare(&self.photos, order, OnClash::Skip);
        assert_eq!(prepared.problem, None);
        assert_eq!(prepared.plan.skipped, []);
        prepared.plan
    }

    /// As if the target were on another drive.
    fn plan_across(&self) -> FilePlan {
        FilePlan {
            work: Work::CopyThenRemove,
            ..self.plan(&self.transfer(How::Copy))
        }
    }

    /// Without the thread and the wait for ratings.
    fn carry_out(&self, plan: &FilePlan, tools: &Tools) -> (Outcome, Moves) {
        carry_out(plan, &self.photos, &self.journal(), tools)
    }

    fn files(&self) -> BTreeMap<String, String> {
        files(self.path())
    }
}

fn make(folder: &Path, id: u32, name: &str) -> Photo {
    let sidecar = folder.join(format!("{name}.xmp"));
    let primary = folder.join(format!("{name}.cr3"));
    fs::write(&sidecar, format!("sidecar of {name}")).unwrap();
    fs::write(&primary, format!("photo {name}")).unwrap();
    fs::write(
        folder.join(format!("{name}.cr3.dop")),
        format!("dop {name}"),
    )
    .unwrap();
    photo(id, &primary)
}

fn photo(id: u32, primary: &Path) -> Photo {
    let sidecar = primary.with_extension("xmp");
    let exists = sidecar.exists();
    Photo {
        id: PhotoId(id),
        primary: primary.to_owned(),
        paired: Vec::new(),
        kind: FileKind::Raw,
        size: fs::metadata(primary).unwrap().len(),
        paired_size: 0,
        modified: fs::metadata(primary).unwrap().modified().unwrap(),
        created: None,
        modified_day: 0,
        sidecar: SidecarPath {
            path: sidecar,
            exists,
        },
        shared_sidecar: if exists {
            SharedSidecar::Known
        } else {
            SharedSidecar::None
        },
        xmp: Default::default(),
        captured: None,
        captured_nanos: None,
        problem: None,
        sidecar_problem: None,
    }
}

/// All files below `folder` and what is in them, but not the journal.
fn files(folder: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut open = vec![folder.to_owned()];
    while let Some(next) = open.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(folder).unwrap().display().to_string();
            // As unix writes it, which is how the tests name files.
            let name = name.replace('\\', "/");
            // What macOS itself puts on a drive.
            if name.starts_with(".fseventsd") || name.contains("._") || name.starts_with("support")
            {
                continue;
            }
            if path.is_dir() {
                open.push(path);
            } else {
                found.insert(name, fs::read_to_string(&path).unwrap());
            }
        }
    }
    found
}

/// What the library would hear of moved photos.
struct News(crossbeam_channel::Receiver<Finished>);

impl News {
    /// What is new since the last call.
    fn moves(&self) -> Moves {
        let news = self.0.try_iter().filter_map(|news| match news {
            Finished::Moved { moved, .. } => Some(moved),
            _ => None,
        });
        news.flatten().map(|moved| (moved.from, moved.to)).collect()
    }
}

fn mover() -> (Mover, News) {
    let (sender, news) = crossbeam_channel::unbounded();
    let outbox = Outbox::new(sender, Arc::new(|| {}));
    let mover = Mover::new(1, Shared::default(), Arc::new(outbox));
    (mover, News(news))
}

fn carry_out(plan: &FilePlan, photos: &[Photo], journal: &Path, tools: &Tools) -> (Outcome, Moves) {
    let photos: HashMap<PhotoId, Photo> = photos.iter().map(|p| (p.id, p.clone())).collect();
    let (mover, news) = mover();
    let stop = AtomicBool::new(false);
    let mut settle = |mover| {
        Some(Settled {
            photos: Vec::new(),
            rejected: HashMap::new(),
            mover,
        })
    };
    let mut runner = Runner::new(plan.work, tools, &stop, &mut settle, &|_| {});
    runner.mover = Some(mover);
    runner.photos = photos;
    runner.carry_out(plan, journal);
    drop(runner.mover);
    let outcome = runner.outcome;
    (outcome, news.moves())
}

/// A Trash of its own in the folder that holds `in` and `out`.
fn trash(path: &Path) -> Result<PathBuf, NotTrashed> {
    let trash = path.parent().unwrap().parent().unwrap().join(TRASH);
    fs::create_dir_all(&trash).unwrap();
    let mut to = trash.join(path.file_name().unwrap());
    while to.exists() {
        to.as_mut_os_string().push(" 2");
    }
    fs::rename(path, &to).map_err(|_| "It was refused.")?;
    Ok(to)
}

fn tools(hook: impl Fn(Moment, &Path) -> io::Result<()> + Send + Sync + 'static) -> Tools {
    Tools {
        trash: Box::new(trash),
        hook: Box::new(hook),
    }
}

fn plain() -> Tools {
    tools(|_, _| Ok(()))
}

/// Fails with `kind` when `moment` comes for a file with this name.
fn failing(moment: Moment, name: &'static str, kind: ErrorKind) -> Tools {
    tools(move |now, path| {
        // The names are given as unix writes them.
        if now == moment && path.to_string_lossy().replace('\\', "/").contains(name) {
            return Err(kind.into());
        }
        Ok(())
    })
}

/// Drives a worker as the app does.
struct Office {
    worker: FileWorker,
    events: Receiver<FileEvent>,
    news: Mutex<News>,
}

impl Office {
    fn new(desk: &Desk, tools: Tools) -> Self {
        let (send, events) = channel();
        let send = Box::new(move |event| drop(send.send(event)));
        Self {
            worker: FileWorker::with_tools(desk.journal(), send, tools),
            events,
            news: Mutex::new(mover().1),
        }
    }

    fn next(&self) -> FileEvent {
        self.events.recv_timeout(Duration::from_secs(60)).unwrap()
    }

    fn prepared(&self, photos: &[Photo], order: Order) -> Prepared {
        self.worker.prepare(photos.to_vec(), order, OnClash::Skip);
        match self.next() {
            FileEvent::Prepared(prepared) => prepared,
            other => panic!("{other:?}"),
        }
    }

    fn settle(&self, photos: &[Photo]) {
        let (mover, news) = mover();
        *self.news.lock().unwrap() = news;
        self.worker.settled(photos.to_vec(), mover);
    }

    /// Since the last call or `settle`.
    fn moves(&self) -> Moves {
        self.news.lock().unwrap().moves()
    }

    fn finish(&self) -> Outcome {
        loop {
            if let FileEvent::Finished(outcome) = self.next() {
                return outcome;
            }
        }
    }

    fn run(&self, photos: &[Photo], order: Order) -> Outcome {
        let prepared = self.prepared(photos, order);
        assert_eq!(prepared.problem, None);
        self.worker.run(prepared.plan);
        loop {
            match self.next() {
                FileEvent::Freeze(_) => self.settle(photos),
                FileEvent::Settle(mover) => self.worker.settled(Vec::new(), mover),
                FileEvent::Finished(outcome) => return outcome,
                _ => {}
            }
        }
    }
}

fn reasons(outcome: &Outcome) -> Vec<(String, &str)> {
    let failed = outcome.failed.iter();
    failed
        .map(|failed| (name(&failed.photo), failed.reason.as_str()))
        .collect()
}

fn lock(path: &Path, is_locked: bool) {
    let flag = if is_locked { "uchg" } else { "nouchg" };
    let status = Command::new("chflags").arg(flag).arg(path).status();
    assert!(status.unwrap().success());
}

#[test]
fn a_step_that_fails_puts_the_photo_back_and_the_next_goes_on() {
    for failing_file in ["new-b.xmp", "new-b.cr3.dop", "new-b.cr3"] {
        let desk = Desk::new(&["a", "b", "c"]);
        let plan = desk.plan(&desk.rename(&["new-a", "new-b", "new-c"]));
        let tools = tools(move |moment, path| {
            if moment == Moment::BeforeName && path.ends_with(failing_file) {
                return Err(ErrorKind::PermissionDenied.into());
            }
            Ok(())
        });
        let (outcome, moves) = desk.carry_out(&plan, &tools);
        assert_eq!(
            reasons(&outcome),
            [(
                "b.cr3".to_owned(),
                "the file or its folder is read-only or locked"
            )]
        );
        assert_eq!(outcome.done.len(), 2);
        assert!(!outcome.needs_repair);
        let names: Vec<String> = files(&desk.input()).into_keys().collect();
        assert_eq!(
            names,
            [
                "b.cr3",
                "b.cr3.dop",
                "b.xmp",
                "new-a.cr3",
                "new-a.cr3.dop",
                "new-a.xmp",
                "new-c.cr3",
                "new-c.cr3.dop",
                "new-c.xmp",
            ]
        );
        let moved: Vec<String> = moves.iter().map(|(from, _)| name(from)).collect();
        assert_eq!(moved, ["a.cr3", "c.cr3"]);
        assert!(!desk.journal().exists());
    }
}

#[test]
fn a_ring_goes_back_from_every_step() {
    let steps = {
        let desk = Desk::new(&["a", "b", "c"]);
        let plan = desk.plan(&desk.rename(&["b", "c", "a"]));
        assert_eq!(plan.units.len(), 1);
        plan.units[0].steps.len()
    };
    for failing in 0..=steps {
        let desk = Desk::new(&["a", "b", "c"]);
        let before = desk.files();
        let plan = desk.plan(&desk.rename(&["b", "c", "a"]));
        let count = AtomicUsize::new(0);
        let tools = tools(move |moment, _| {
            let is_failing =
                moment == Moment::Step && count.fetch_add(1, Ordering::Relaxed) == failing;
            if is_failing {
                return Err(io::Error::other("failed"));
            }
            Ok(())
        });
        let (outcome, moves) = desk.carry_out(&plan, &tools);
        if failing == steps {
            assert_eq!(outcome.failed, []);
            assert_eq!(files(&desk.input())["b.xmp"], "sidecar of a");
            assert_eq!(files(&desk.input())["a.cr3"], "photo c");
            assert_eq!(moves.len(), 3);
        } else {
            assert_eq!(outcome.failed.len(), 3, "{failing}");
            assert_eq!(desk.files(), before, "{failing}");
            assert_eq!(moves, []);
        }
    }
}

#[test]
fn a_unit_that_needs_one_that_failed_is_passed_over() {
    let desk = Desk::new(&["a", "b", "c"]);
    let plan = desk.plan(&desk.rename(&["b", "c", "d"]));
    let (outcome, _) = desk.carry_out(
        &plan,
        &failing(Moment::BeforeName, "in/d.cr3", ErrorKind::Other),
    );
    assert_eq!(outcome.done.len(), 0);
    let needed = reasons(&outcome)
        .iter()
        .filter(|(_, r)| *r == NEEDED)
        .count();
    assert_eq!(needed, 2);
    assert_eq!(files(&desk.input())["a.cr3"], "photo a");
    assert_eq!(files(&desk.input()).len(), 9);
}

#[test]
fn the_sidecar_is_there_before_the_photo() {
    let desk = Desk::new(&["a"]);
    for (order, folder) in [
        (desk.rename(&["n"]), desk.input()),
        (desk.transfer(How::Move), desk.output()),
        (desk.transfer(How::Copy), desk.output()),
    ] {
        let plan = desk.plan(&order);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let names = Arc::clone(&seen);
        let tools = tools(move |moment, path| {
            if moment == Moment::BeforeName {
                assert_eq!(path.parent().unwrap(), folder);
                names.lock().unwrap().push(name(path));
            }
            Ok(())
        });
        let base = if matches!(order, Order::Rename(_)) {
            "n"
        } else {
            "a"
        };
        let (outcome, _) = desk.carry_out(&plan, &tools);
        assert_eq!(outcome.failed, []);
        let expected = ["xmp", "cr3", "cr3.dop"].map(|ending| format!("{base}.{ending}"));
        assert_eq!(*seen.lock().unwrap(), expected);
        for file in files(&desk.output()).keys() {
            fs::rename(desk.output().join(file), desk.input().join(file)).unwrap();
        }
        for file in files(&desk.input())
            .keys()
            .filter(|file| file.starts_with('n'))
        {
            let back = file.replacen('n', "a", 1);
            fs::rename(desk.input().join(file), desk.input().join(back)).unwrap();
        }
    }
}

#[test]
fn a_sidecar_that_appears_at_the_new_place_is_kept() {
    let desk = Desk::new(&["a"]);
    let plan = desk.plan(&desk.transfer(How::Move));
    let other = desk.output().join("a.xmp");
    let made = other.clone();
    let tools = tools(move |moment, path| {
        if moment == Moment::BeforeName && path == made {
            fs::write(&made, "rating").unwrap();
        }
        Ok(())
    });
    let (outcome, _) = desk.carry_out(&plan, &tools);
    assert_eq!(
        reasons(&outcome),
        [("a.cr3".to_owned(), "there is already a file with this name")]
    );
    assert_eq!(fs::read_to_string(other).unwrap(), "rating");
    assert_eq!(files(&desk.input()).len(), 3);
}

#[test]
fn a_full_drive_ends_the_rest() {
    let desk = Desk::new(&["a", "b", "c", "d"]);
    let plan = desk.plan(&desk.transfer(How::Copy));
    let (outcome, _) = desk.carry_out(
        &plan,
        &failing(Moment::Copied, "b.cr3.dop", ErrorKind::StorageFull),
    );
    assert_eq!(outcome.done.len(), 1);
    let full = "the drive is full";
    let expected = ["b.cr3", "c.cr3", "d.cr3"].map(|name| (name.to_owned(), full));
    assert_eq!(reasons(&outcome), expected);
    assert_eq!(files(&desk.input()).len(), 12);
    assert_eq!(files(&desk.output()).len(), 3);
}

#[test]
fn a_drive_that_goes_away_ends_the_rest() {
    let desk = Desk::new(&["a", "b", "c"]);
    let plan = desk.plan(&desk.transfer(How::Copy));
    let (from, to) = (desk.output(), desk.path().join("unplugged"));
    let tools = tools(move |moment, path| {
        if moment == Moment::Step && path.ends_with("b.cr3") && from.exists() {
            fs::rename(&from, &to).unwrap();
        }
        Ok(())
    });
    let (outcome, _) = desk.carry_out(&plan, &tools);
    assert_eq!(outcome.done.len(), 1);
    let gone = "its folder is missing, or the drive was disconnected";
    let expected = [("b.cr3", gone), ("c.cr3", super::run::AWAY)];
    let expected = expected.map(|(name, reason)| (name.to_owned(), reason));
    assert_eq!(reasons(&outcome), expected);
    assert_eq!(files(&desk.input()).len(), 9);
    // The first photo, and what nobody could delete of the second: its sidecar
    // was copied by then.
    let away = files(&desk.path().join("unplugged"));
    assert_eq!(away.len(), 4, "{away:?}");
    assert!(outcome.needs_repair);
    let repaired = {
        fs::rename(desk.path().join("unplugged"), desk.output()).unwrap();
        repair_with(&desk.journal(), &plain())
    };
    assert!(
        repaired.is_over && repaired.lines.is_empty(),
        "{repaired:?}"
    );
    let names: Vec<String> = files(&desk.output()).into_keys().collect();
    assert_eq!(names, ["a.cr3", "a.cr3.dop", "a.xmp"]);
}

#[test]
fn stop_ends_the_rest_after_the_photo_that_is_moved() {
    let desk = Desk::new(&["a", "b", "c", "d"]);
    let (reached, at_b) = channel();
    let (go_on, wait) = channel::<()>();
    let wait = Mutex::new(wait);
    let tools = tools(move |moment, path| {
        if moment == Moment::BeforeName && path.ends_with("new-b.xmp") {
            reached.send(()).unwrap();
            wait.lock().unwrap().recv().unwrap();
        }
        Ok(())
    });
    let office = Office::new(&desk, tools);
    let order = desk.rename(&["new-a", "new-b", "new-c", "new-d"]);
    let prepared = office.prepared(&desk.photos, order);
    office.worker.run(prepared.plan);
    assert!(matches!(office.next(), FileEvent::Freeze(mains) if mains.len() == 4));
    office.settle(&desk.photos);
    at_b.recv().unwrap();
    office.worker.stop();
    go_on.send(()).unwrap();
    let outcome = office.finish();
    assert!(outcome.is_stopped);
    assert_eq!(outcome.done.len(), 2);
    let expected = ["c.cr3", "d.cr3"].map(|name| (name.to_owned(), STOPPED));
    assert_eq!(reasons(&outcome), expected);
    assert_eq!(files(&desk.input()).len(), 12);
    assert!(!desk.journal().exists());

    // It does not stop what comes later.
    let photos: Vec<Photo> = desk.photos[2..].to_vec();
    let names = photos
        .iter()
        .map(|photo| (photo.id, format!("late-{}", photo.id.0)));
    let outcome = office.run(&photos, Order::Rename(names.collect()));
    assert_eq!(outcome.done.len(), 2);
    assert!(!outcome.is_stopped);
}

#[test]
fn across_drives_nothing_is_removed_if_the_sidecar_is_not_verified() {
    let desk = Desk::new(&["a"]);
    let before = desk.files();
    let plan = desk.plan_across();
    let (outcome, moves) =
        desk.carry_out(&plan, &failing(Moment::Verified, "a.xmp", ErrorKind::Other));
    assert_eq!(outcome.failed.len(), 1);
    assert_eq!(desk.files(), before);
    assert_eq!(moves, []);
}

#[test]
fn a_copy_that_cannot_get_its_name_takes_the_others_with_it() {
    let desk = Desk::new(&["a"]);
    let plan = desk.plan_across();
    let (outcome, _) = desk.carry_out(
        &plan,
        &failing(Moment::BeforeName, "out/a.cr3", ErrorKind::Other),
    );
    assert_eq!(outcome.failed.len(), 1);
    assert_eq!(files(&desk.output()).len(), 0);
    assert_eq!(files(&desk.input()).len(), 3);
    // The two copies that had their names by then: not deleted.
    let trashed = files(&desk.path().join(TRASH)).len();
    assert!((1..=2).contains(&trashed), "{trashed}");
}

#[test]
fn a_move_across_drives_removes_the_originals() {
    let desk = Desk::new(&["a", "b"]);
    let before = files(&desk.input());
    let (outcome, moves) = desk.carry_out(&desk.plan_across(), &plain());
    assert_eq!(outcome.failed, []);
    assert_eq!(files(&desk.input()).len(), 0);
    assert_eq!(files(&desk.output()), before);
    let now = moves[0].1.as_ref().unwrap();
    assert_eq!(now.primary, desk.output().join("a.cr3"));
    assert_eq!(now.sidecar.path, desk.output().join("a.xmp"));
}

#[cfg(target_os = "macos")] // locks a file with a flag of the Mac
#[test]
fn a_source_that_cannot_be_removed_counts_as_copied() {
    let desk = Desk::new(&["a", "b"]);
    let plan = desk.plan_across();
    let sidecar = desk.input().join("a.xmp");
    lock(&sidecar, true);
    let (outcome, moves) = desk.carry_out(&plan, &plain());
    lock(&sidecar, false);
    assert_eq!(outcome.done.len(), 1);
    assert_eq!(outcome.copied.len(), 1);
    let [(photo, reason)] = &reasons(&outcome)[..] else {
        panic!("{outcome:?}");
    };
    assert_eq!(photo, "a.cr3");
    assert!(reason.contains("the original is still there"), "{reason}");
    // All three, not only the locked one.
    assert_eq!(files(&desk.input()).len(), 3);
    assert_eq!(files(&desk.output()).len(), 6);
    assert_eq!(moves.len(), 1);
    assert!(!outcome.needs_repair);
}

#[test]
fn a_photo_in_two_places_is_named_with_both_and_can_be_repaired() {
    let desk = Desk::new(&["a", "b"]);
    let before = desk.files();
    let plan = desk.plan(&desk.transfer(How::Move));
    // The photo cannot come, and the sidecar cannot go back.
    let tools = tools(|moment, path| {
        let is_back = path.ends_with("in/a.xmp") || path.ends_with("in/a.cr3.dop");
        if moment == Moment::BeforeName && (path.ends_with("out/a.cr3") || is_back) {
            return Err(io::Error::other("failed"));
        }
        Ok(())
    });
    let (outcome, moves) = desk.carry_out(&plan, &tools);
    assert!(outcome.needs_repair);
    assert_eq!(outcome.done.len(), 0);
    assert_eq!(outcome.failed.len(), 2);
    let reason = &outcome.failed[0].reason;
    for place in [desk.input(), desk.output()] {
        assert!(reason.contains(&*place.to_string_lossy()), "{reason}");
    }
    // The main file is where it was.
    assert_eq!(moves, []);

    // The repair must not expect anything of the photo that was never begun.
    let journal = fs::read_to_string(desk.journal()).unwrap();
    assert!(journal.contains("{\"passed\":1}"), "{journal}");
    let left = leftover(&desk.journal()).unwrap();
    assert!(left.can_repair);
    assert!(
        left.lines.iter().any(|line| line.contains("a.cr3")),
        "{left:?}"
    );
    // Nothing else can start before that.
    let (refused, _) = desk.carry_out(&desk.plan(&desk.rename(&["x", "y"])), &plain());
    assert_eq!(refused.done.len(), 0);
    assert!(refused.failed[0].reason.contains("repaired"));

    let repaired = repair_with(&desk.journal(), &plain());
    assert_eq!(repaired.lines, Vec::<String>::new());
    assert!(repaired.is_over);
    assert_eq!(desk.files(), before);
    assert!(!desk.journal().exists());
}

#[test]
fn a_panic_is_reported_and_loses_nothing() {
    let desk = Desk::new(&["a", "b", "c"]);
    let office = Office::new(
        &desk,
        tools(|moment, path| {
            assert!(
                moment != Moment::BeforeName || !path.ends_with("new-b.cr3"),
                "on purpose"
            );
            Ok(())
        }),
    );
    let outcome = office.run(&desk.photos, desk.rename(&["new-a", "new-b", "new-c"]));
    assert_eq!(outcome.done.len(), 1);
    let expected = ["b.cr3", "c.cr3"].map(|name| (name.to_owned(), INTERNAL));
    assert_eq!(reasons(&outcome), expected);
    assert!(outcome.needs_repair);
    let moves = office.moves();
    assert!(moves[0].1.is_some());
    assert_eq!(moves[1], (desk.photos[1].primary.clone(), None));
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(
        repaired.is_over && repaired.lines.is_empty(),
        "{repaired:?}"
    );
    assert_eq!(files(&desk.input())["b.xmp"], "sidecar of b");
    assert_eq!(files(&desk.input()).len(), 9);
}

#[cfg(target_os = "macos")] // locks a file with a flag of the Mac
#[test]
fn what_cannot_work_is_found_while_preparing() {
    let desk = Desk::new(&["a", "b"]);
    let problem = |to: &Path| {
        let how = How::Copy;
        let order = Order::Transfer {
            to: to.to_owned(),
            how,
        };
        prepare(&desk.photos, &order, OnClash::Skip)
            .problem
            .unwrap()
    };
    assert!(problem(&desk.path().join("nowhere")).contains("missing"));
    assert!(problem(&desk.input()).contains("already in"));
    let link = desk.path().join("link");
    symlink(desk.input(), &link).unwrap();
    assert!(problem(&link).contains("already in"));
    crate::access::set_access(desk.output(), 0o555);
    assert!(problem(&desk.output()).contains("locked"));
    crate::access::set_access(desk.output(), 0o755);

    let sidecar = desk.input().join("a.xmp");
    lock(&sidecar, true);
    let moved = prepare(&desk.photos, &desk.transfer(How::Move), OnClash::Skip);
    let copied = prepare(&desk.photos, &desk.transfer(How::Copy), OnClash::Skip);
    lock(&sidecar, false);
    assert_eq!(moved.plan.units.len(), 1);
    assert!(moved.plan.skipped[0].reason.contains("a.xmp"));
    assert_eq!(copied.plan.units.len(), 2);
    assert_eq!(
        copied.bytes,
        copied.plan.units.iter().map(|unit| unit.bytes).sum::<u64>()
    );
    assert!(copied.free.unwrap() > copied.bytes);
}

#[test]
fn too_little_space_is_found_while_preparing() {
    let desk = Desk::new(&["a"]);
    let mut prepared = prepare(&desk.photos, &desk.transfer(How::Copy), OnClash::Skip);
    prepared.free = Some(prepared.bytes);
    super::prepare::check_space(&mut prepared);
    assert_eq!(prepared.problem, None);
    prepared.free = Some(prepared.bytes - 1);
    super::prepare::check_space(&mut prepared);
    assert!(prepared.problem.unwrap().contains("not enough free space"));
}

#[test]
fn nothing_starts_before_the_photos_are_settled() {
    let mut desk = Desk::new(&["a"]);
    let sidecar = desk.input().join("a.xmp");
    fs::remove_file(&sidecar).unwrap();
    desk.photos[0] = photo(0, &desk.input().join("a.cr3"));
    let is_settled = Arc::new(AtomicBool::new(false));
    let settled = Arc::clone(&is_settled);
    let office = Office::new(
        &desk,
        tools(move |_, _| {
            assert!(settled.load(Ordering::Relaxed));
            Ok(())
        }),
    );
    let prepared = office.prepared(&desk.photos, desk.rename(&["n"]));
    office.worker.run(prepared.plan);
    assert!(
        matches!(office.next(), FileEvent::Freeze(mains) if mains == [desk.photos[0].primary.clone()])
    );
    assert!(
        office
            .events
            .recv_timeout(Duration::from_millis(100))
            .is_err()
    );
    // Saving its rating made a sidecar.
    fs::write(&sidecar, "rating").unwrap();
    is_settled.store(true, Ordering::Relaxed);
    office.settle(&[photo(0, &desk.input().join("a.cr3"))]);
    let outcome = office.finish();
    assert_eq!(outcome.failed, []);
    assert_eq!(files(&desk.input())["n.xmp"], "rating");
}

#[test]
fn a_photo_that_is_gone_when_settled_is_named() {
    let desk = Desk::new(&["a", "b"]);
    let office = Office::new(&desk, plain());
    let prepared = office.prepared(&desk.photos, desk.rename(&["n", "m"]));
    office.worker.run(prepared.plan);
    assert!(matches!(office.next(), FileEvent::Freeze(_)));
    fs::remove_file(&desk.photos[0].primary).unwrap();
    // The folder is closed by now, so the app knows nothing of the photos.
    office.settle(&[]);
    let outcome = office.finish();
    assert_eq!(outcome.done.len(), 1);
    assert_eq!(outcome.failed.len(), 1);
    assert_eq!(outcome.failed[0].photo, desk.photos[0].primary);
}

#[test]
fn each_lot_waits_for_the_photos_and_looks_for_new_sidecars() {
    let desk = Desk::new(&[]);
    let photos: Vec<Photo> = (0..300)
        .map(|id| {
            let primary = desk.input().join(format!("{id:03}.cr3"));
            fs::write(&primary, format!("photo {id}")).unwrap();
            photo(id, &primary)
        })
        .collect();
    let office = Office::new(&desk, plain());
    let names = photos
        .iter()
        .map(|photo| (photo.id, format!("n{:03}", photo.id.0)));
    let prepared = office.prepared(&photos, Order::Rename(names.collect()));
    office.worker.run(prepared.plan);
    assert!(matches!(office.next(), FileEvent::Freeze(mains) if mains.len() == 300));
    office.settle(&photos);
    let mut done = 0;
    let mover = loop {
        match office.next() {
            FileEvent::UnitDone(_) => done += 1,
            FileEvent::Settle(mover) => break mover,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(done, 256);
    // Another app rates one that is still to come.
    fs::write(desk.input().join("280.xmp"), "rating").unwrap();
    assert!(
        office
            .events
            .recv_timeout(Duration::from_millis(50))
            .is_err()
    );
    office.worker.settled(Vec::new(), mover);
    let outcome = office.finish();
    assert_eq!(outcome.done.len(), 299);
    assert_eq!(reasons(&outcome), [("280.cr3".to_owned(), CHANGED)]);
    assert!(desk.input().join("280.cr3").exists());
    assert_eq!(office.moves().len(), 299);
}

#[test]
fn a_sidecar_made_during_a_copy_keeps_the_original() {
    let desk = Desk::new(&["a"]);
    let plan = desk.plan_across();
    let sidecar = desk.input().join("a.cr3.xmp");
    let made = sidecar.clone();
    let tools = tools(move |moment, _| {
        if moment == Moment::Verified {
            fs::write(&made, "rating").unwrap();
        }
        Ok(())
    });
    let (outcome, moves) = desk.carry_out(&plan, &tools);
    assert_eq!(outcome.copied.len(), 1);
    assert_eq!(moves, []);
    assert_eq!(files(&desk.input()).len(), 4);
}

#[test]
fn stop_works_while_the_photos_are_settled() {
    let desk = Desk::new(&["a"]);
    let before = desk.files();
    let office = Office::new(&desk, plain());
    let prepared = office.prepared(&desk.photos, desk.rename(&["n"]));
    office.worker.run(prepared.plan);
    assert!(matches!(office.next(), FileEvent::Freeze(_)));
    office.worker.stop();
    let outcome = office.finish();
    assert!(outcome.is_stopped);
    assert_eq!(reasons(&outcome), [("a.cr3".to_owned(), STOPPED)]);
    // An answer that comes too late releases the photos and does nothing.
    office.settle(&desk.photos);
    assert_eq!(desk.files(), before);
}

#[test]
fn trash_undo_and_redo() {
    let desk = Desk::new(&["a", "b"]);
    let before = files(&desk.input());
    let office = Office::new(&desk, plain());
    let trashed = office.run(&desk.photos, Order::Trash);
    assert_eq!(trashed.failed, []);
    assert_eq!(files(&desk.input()).len(), 0);
    {
        let moves = office.moves();
        let place = &moves[0].1.as_ref().unwrap().primary;
        assert_eq!(*place, desk.path().join(TRASH).join("a.cr3"));
    }
    let undo = |outcome: &Outcome| Order::Undo {
        work: outcome.work,
        done: outcome.done.clone(),
    };
    let undone = office.run(&[], undo(&trashed));
    assert_eq!(undone.failed, []);
    assert_eq!(files(&desk.input()), before);
    let redone = office.run(&desk.photos, undo(&undone));
    assert_eq!(redone.work, Work::Trash);
    assert_eq!(redone.failed, []);
    assert_eq!(files(&desk.input()).len(), 0);
    let undone = office.run(&[], undo(&redone));
    assert_eq!(undone.failed, []);
    assert_eq!(files(&desk.input()), before);
}

/// The original can also have gone in a repair, which ends a move to another drive.
#[test]
fn to_undo_a_copy_leaves_one_that_can_be_the_only_one() {
    let desk = Desk::new(&["a", "b", "c", "d", "e"]);
    let office = Office::new(&desk, plain());
    let order = Order::Transfer {
        how: How::Copy,
        to: desk.output(),
    };
    let copied = office.run(&desk.photos, order);
    assert_eq!(copied.failed, []);
    fs::remove_file(desk.input().join("a.cr3")).unwrap();
    fs::write(desk.input().join("b.cr3"), "another photo").unwrap();
    fs::remove_file(desk.input().join("d.xmp")).unwrap();
    // Another photo of the same size.
    let other = fs::File::options()
        .write(true)
        .open(desk.input().join("e.cr3"));
    let time = std::time::SystemTime::now() - Duration::from_secs(3600);
    other.unwrap().set_modified(time).unwrap();
    let undo = Order::Undo {
        work: copied.work,
        done: copied.done,
    };
    let prepared = office.prepared(&[], undo.clone());
    let reasons: Vec<_> = prepared.plan.skipped.iter().map(|s| &s.reason).collect();
    assert_eq!(reasons.len(), 3, "{reasons:?}");
    let is_told = |reason: &&String| reason.contains("can be the only one");
    assert!(reasons.iter().all(is_told), "{reasons:?}");
    office.run(&[], undo);
    let mut left: Vec<String> = files(&desk.output()).into_keys().collect();
    left.retain(|name| name.ends_with(".cr3"));
    assert_eq!(left, ["a.cr3", "b.cr3", "e.cr3"]);
}

#[test]
fn a_file_that_changed_in_the_trash_stays_there() {
    let desk = Desk::new(&["a", "b", "c"]);
    let office = Office::new(&desk, plain());
    let trashed = office.run(&desk.photos, Order::Trash);
    let trash = desk.path().join(TRASH);
    fs::write(trash.join("a.xmp"), "changed").unwrap();
    fs::remove_file(trash.join("b.cr3")).unwrap();
    let undo = Order::Undo {
        work: trashed.work,
        done: trashed.done,
    };
    let prepared = office.prepared(&[], undo);
    assert_eq!(prepared.plan.units.len(), 1);
    let reasons: Vec<&str> = prepared.plan.skipped.iter().map(|s| &*s.reason).collect();
    assert_eq!(reasons.len(), 2);
    assert!(
        reasons.iter().any(|reason| reason.contains("changed")),
        "{reasons:?}"
    );
    assert!(
        reasons.iter().any(|reason| reason.contains("no longer")),
        "{reasons:?}"
    );
}

#[test]
fn an_error_of_the_trash_does_not_hide_that_the_file_is_there() {
    let desk = Desk::new(&["a", "b"]);
    let plan = desk.plan(&Order::Trash);
    let tools = Tools {
        trash: Box::new(|path| {
            if path.ends_with("a.xmp") {
                trash(path)?;
                return Err("It did not say where.".into());
            }
            if path.ends_with("b.cr3.dop") {
                return Err("It was refused.".into());
            }
            trash(path)
        }),
        ..plain()
    };
    let (outcome, _) = desk.carry_out(&plan, &tools);
    assert_eq!(outcome.done.len(), 1);
    let steps = &outcome.done[0].unit.steps;
    let sidecar = steps
        .iter()
        .find(|step| step.role == Role::Sidecar)
        .unwrap();
    assert_eq!(sidecar.to, None);
    assert_eq!(reasons(&outcome), [("b.cr3".to_owned(), "It was refused")]);
    let names: Vec<String> = files(&desk.input()).into_keys().collect();
    assert_eq!(names, ["b.cr3", "b.cr3.dop", "b.xmp"]);
}

/// Windows recycles them like the others, so the question has to name them.
#[test]
fn photos_marked_as_read_only_are_counted_for_the_question_on_windows() {
    let desk = Desk::new(&["a", "b", "c"]);
    for name in ["a.cr3", "a.xmp", "c.cr3.dop"] {
        let file = desk.input().join(name);
        let mut permissions = fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&file, permissions).unwrap();
    }
    let prepared = prepare(&desk.photos, &Order::Trash, OnClash::Skip);
    assert_eq!(prepared.problem, None);
    assert_eq!(prepared.plan.units.len(), 3);
    assert_eq!(prepared.protected, if cfg!(windows) { 2 } else { 0 });
    let moved = prepare(&desk.photos, &desk.transfer(How::Move), OnClash::Skip);
    assert_eq!(moved.protected, 0);
}

/// As Windows can do it, in spite of all that it was told.
#[test]
fn a_file_that_the_system_deleted_instead_is_told_and_ends_the_work() {
    let desk = Desk::new(&["a", "b"]);
    let plan = desk.plan(&Order::Trash);
    let said = "The system has deleted “a.cr3” for good.";
    let tools = Tools {
        trash: Box::new(move |path| {
            if path.ends_with("a.cr3") {
                fs::remove_file(path).unwrap();
                return Err(NotTrashed::Deleted(said.to_owned()));
            }
            trash(path)
        }),
        ..plain()
    };
    let (outcome, _) = desk.carry_out(&plan, &tools);
    // Not among those that went to the Trash.
    assert_eq!(outcome.done.len(), 0);
    let reasons = reasons(&outcome);
    assert_eq!(reasons[0].0, "a.cr3");
    assert!(
        reasons[0].1.starts_with(said.trim_end_matches('.')),
        "{reasons:?}"
    );
    let names: Vec<String> = files(&desk.input()).into_keys().collect();
    assert!(!names.contains(&"a.cr3".to_owned()));
    for name in ["b.cr3", "b.cr3.dop", "b.xmp"] {
        assert!(names.contains(&name.to_owned()), "{names:?}");
    }
}

#[test]
fn a_new_folder_gets_a_free_name_and_one_undo_removes_it() {
    let desk = Desk::new(&[]);
    fs::create_dir(desk.output().join("New folder")).unwrap();
    let office = Office::new(&desk, plain());
    let parent = desk.output();
    let made = office.run(&[], Order::NewFolder { parent });
    let folder = made.done[0].unit.steps[0].from.clone();
    assert_eq!(folder, desk.output().join("New folder 2"));
    assert!(folder.is_dir());
    // Only the case differs from the one that is there.
    let name = "NEW FOLDER".to_owned();
    let taken = office.prepared(
        &[],
        Order::NameFolder {
            folder: folder.clone(),
            name,
        },
    );
    // On Linux, names that differ only in case are two names.
    assert_eq!(taken.problem.is_some(), cfg!(not(target_os = "linux")));
    let name = "Best".to_owned();
    let named = office.run(&[], Order::NameFolder { folder, name });
    let best = desk.output().join("Best");
    assert!(best.is_dir());
    let undo = Order::Undo {
        work: named.work,
        done: named.done,
    };
    fs::write(best.join("file"), "").unwrap();
    let refused = office.run(&[], undo.clone());
    assert_eq!(refused.failed[0].reason, "it is not empty");
    fs::remove_file(best.join("file")).unwrap();
    let removed = office.run(&[], undo);
    assert_eq!(removed.failed, []);
    assert!(!best.exists());
    let redo = Order::Undo {
        work: removed.work,
        done: removed.done,
    };
    assert_eq!(office.run(&[], redo).failed, []);
    assert!(best.is_dir());
}

#[test]
fn the_journal_is_there_before_the_first_step_and_gone_after_the_last() {
    let desk = Desk::new(&["a", "b"]);
    let plan = desk.plan(&desk.rename(&["n", "m"]));
    let journal = desk.journal();
    let steps = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&steps);
    let tools = tools(move |moment, _| {
        if moment == Moment::Step {
            count.fetch_add(1, Ordering::Relaxed);
            let text = fs::read_to_string(&journal).unwrap();
            for name in ["a.cr3", "a.xmp", "n.cr3", "m.xmp"] {
                assert!(text.contains(name), "{text}");
            }
            // To another instance of the app this is nothing to repair.
            assert_eq!(leftover(&journal), None);
            assert!(journal.exists());
        }
        Ok(())
    });
    let (outcome, _) = desk.carry_out(&plan, &tools);
    assert_eq!(outcome.failed, []);
    assert_eq!(steps.load(Ordering::Relaxed), 6);
    assert!(!desk.journal().exists());
}

/// Leaves the work as a crash does, at the first `BeforeName` for `name`.
fn cut_off(desk: &Desk, plan: &FilePlan, name: &'static str) {
    let journal = desk.journal();
    let kept = desk.path().join("support/kept");
    let copy = kept.clone();
    let tools = tools(move |moment, path| {
        if moment == Moment::BeforeName && path.ends_with(name) && !copy.exists() {
            fs::copy(&journal, &copy).unwrap();
        }
        if copy.exists() {
            return Err(io::Error::other("crashed"));
        }
        Ok(())
    });
    desk.carry_out(plan, &tools);
    fs::rename(kept, desk.journal()).unwrap();
}

#[test]
fn a_journal_that_ends_within_a_line_is_read() {
    let desk = Desk::new(&["a", "b"]);
    let before = desk.files();
    cut_off(&desk, &desk.plan(&desk.rename(&["n", "m"])), "in/n.cr3");
    let mut text = fs::read_to_string(desk.journal()).unwrap();
    text.push_str("{\"ended\":");
    fs::write(desk.journal(), text).unwrap();
    let left = leftover(&desk.journal()).unwrap();
    assert!(
        left.lines.iter().any(|line| line.contains("a.cr3")),
        "{left:?}"
    );
    assert!(repair_with(&desk.journal(), &plain()).lines.is_empty());
    assert_eq!(desk.files(), before);
}

#[test]
fn a_journal_that_says_nothing_yet_is_removed() {
    let desk = Desk::new(&["a"]);
    fs::create_dir_all(desk.journal().parent().unwrap()).unwrap();
    for text in ["", "{\"work\":{\"ver"] {
        fs::write(desk.journal(), text).unwrap();
        assert_eq!(leftover(&desk.journal()), None);
        assert!(!desk.journal().exists());
    }
    fs::write(desk.journal(), "nonsense\n").unwrap();
    let left = leftover(&desk.journal()).unwrap();
    assert!(!left.can_repair);
    forget_leftover(&desk.journal());
    assert!(!desk.journal().exists());
}

#[test]
fn a_missing_drive_keeps_the_journal() {
    let desk = Desk::new(&["a"]);
    let before = desk.files();
    cut_off(&desk, &desk.plan(&desk.transfer(How::Move)), "out/a.cr3");
    let away = desk.path().join("away");
    fs::rename(desk.output(), &away).unwrap();
    let left = leftover(&desk.journal()).unwrap();
    assert!(!left.can_repair);
    let text = left.lines.join(" ");
    assert!(text.contains("missing") && text.contains("a.cr3"), "{text}");
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(!repaired.is_over);
    assert!(desk.journal().exists());
    fs::rename(away, desk.output()).unwrap();
    assert!(repair_with(&desk.journal(), &plain()).is_over);
    assert_eq!(desk.files(), before);
}

/// As a crash on exFAT leaves it, between claiming the name and the rename.
#[test]
fn an_empty_file_that_claims_a_name_is_removed_unless_it_was_used() {
    for content in ["", "of someone else"] {
        let desk = Desk::new(&["a"]);
        let before = desk.files();
        cut_off(&desk, &desk.plan(&desk.rename(&["n"])), "in/n.cr3");
        fs::write(desk.input().join("n.cr3"), content).unwrap();
        let repaired = repair_with(&desk.journal(), &plain());
        if content.is_empty() {
            assert!(repaired.lines.is_empty(), "{repaired:?}");
        } else {
            let line = &repaired.lines[0];
            assert!(line.contains("n.cr3"), "{line}");
            // Nothing was touched. The sidecar and companion are at the new
            // name, and the user was told.
            let now = desk.files();
            assert_eq!(now["in/n.cr3"], content);
            assert_eq!(now["in/a.cr3"], "photo a");
            assert_eq!(now.len(), before.len() + 1);
            continue;
        }
        assert_eq!(desk.files(), before);
    }
}

#[test]
fn a_temporary_file_is_kept_when_it_is_the_only_copy() {
    for is_verified in [true, false] {
        let desk = Desk::new(&["a"]);
        let plan = desk.plan_across();
        let kept = desk.path().join("support/kept");
        let (journal, copy, out) = (desk.journal(), kept.clone(), desk.output());
        let saved = desk.path().join("support/temporary");
        fs::create_dir_all(&saved).unwrap();
        let to = saved.clone();
        let hook = tools(move |moment, _| {
            let is_now = if is_verified {
                moment == Moment::BeforeName
            } else {
                moment == Moment::Copied && files(&out).len() == 3
            };
            if is_now && !copy.exists() {
                fs::copy(&journal, &copy).unwrap();
                for file in fs::read_dir(&out).unwrap() {
                    let file = file.unwrap();
                    fs::hard_link(file.path(), to.join(file.file_name())).unwrap();
                }
                return Err(io::Error::other("crashed"));
            }
            Ok(())
        });
        desk.carry_out(&plan, &hook);
        fs::rename(kept, desk.journal()).unwrap();
        for file in fs::read_dir(&saved).unwrap() {
            let file = file.unwrap();
            fs::rename(file.path(), desk.output().join(file.file_name())).unwrap();
        }
        // A power cut can keep that the original was deleted, not the new name.
        for file in files(&desk.input()).keys() {
            fs::remove_file(desk.input().join(file)).unwrap();
        }
        let repaired = repair_with(&desk.journal(), &plain());
        let now = files(&desk.output());
        if is_verified {
            assert!(repaired.lines.is_empty(), "{repaired:?}");
            assert_eq!(now["a.cr3"], "photo a");
            assert_eq!(now["a.xmp"], "sidecar of a");
        } else {
            assert!(
                repaired
                    .lines
                    .iter()
                    .any(|line| line.contains(".culler-tmp"))
            );
            assert!(!now.contains_key("a.cr3"));
        }
        assert_eq!(now.len(), 3);
    }
}

#[test]
fn copies_that_differ_are_both_kept() {
    let desk = Desk::new(&["a"]);
    let plan = desk.plan_across();
    let (journal, kept) = (desk.journal(), desk.path().join("support/kept"));
    let copy = kept.clone();
    let tools = tools(move |moment, _| {
        if moment == Moment::BeforeRemove {
            fs::copy(&journal, &copy).unwrap();
            return Err(io::Error::other("crashed"));
        }
        Ok(())
    });
    desk.carry_out(&plan, &tools);
    fs::rename(kept, desk.journal()).unwrap();
    fs::write(desk.output().join("a.cr3"), "phOto a").unwrap();
    let repaired = repair_with(&desk.journal(), &plain());
    assert_eq!(repaired.lines.len(), 1);
    assert_eq!(files(&desk.input()).len(), 3);
    assert_eq!(files(&desk.output()).len(), 3);
    // It is told again and again, until the user has seen it.
    assert!(!repaired.is_over);
    assert_eq!(repair_with(&desk.journal(), &plain()), repaired);
    assert!(leftover(&desk.journal()).is_some());
    forget_leftover(&desk.journal());
    assert_eq!(leftover(&desk.journal()), None);
    assert_eq!(files(&desk.input()).len(), 3);
    assert_eq!(files(&desk.output()).len(), 3);
}

/// Prints how long many renames take: small files on the Mac's own drive.
#[test]
#[ignore = "only measures"]
fn renames_of_6000_photos_take() {
    let desk = Desk::new(&[]);
    let mut photos = Vec::new();
    for id in 0..6_000 {
        photos.push(make(&desk.input(), id, &format!("photo-{id}")));
    }
    let names = photos
        .iter()
        .map(|photo| (photo.id, format!("new-{}", photo.id.0)));
    let order = Order::Rename(names.collect());
    let start = SystemTime::now();
    let prepared = prepare(&photos, &order, OnClash::Skip);
    let planned = start.elapsed().unwrap();
    let start = SystemTime::now();
    let (outcome, _) = carry_out(&prepared.plan, &photos, &desk.journal(), &plain());
    println!(
        "plan: {planned:?}, 18,000 files renamed: {:?}",
        start.elapsed().unwrap()
    );
    assert_eq!(outcome.done.len(), 6_000);
}

/// Photos without a sidecar, as another app finds them.
fn bare(names: &[&str]) -> Desk {
    let mut desk = Desk::new(names);
    for bare in &mut desk.photos {
        fs::remove_file(&bare.sidecar.path).unwrap();
        *bare = photo(bare.id.0, &bare.primary);
    }
    desk
}

/// Writes `file` once, right before the file at `at` is moved.
fn writing(file: PathBuf, at: PathBuf) -> Tools {
    tools(move |moment, path| {
        if moment == Moment::Step && path == at && !file.exists() {
            fs::write(&file, "rating").unwrap();
        }
        Ok(())
    })
}

/// The run has looked by then. Without another look, b would lie beside it.
#[test]
fn a_sidecar_written_as_its_photo_leaves_the_name_keeps_the_photo_there() {
    let desk = bare(&["a", "b"]);
    let plan = desk.plan(&desk.rename(&["b", "a"]));
    let (a, sidecar) = (desk.input().join("a.cr3"), desk.input().join("a.xmp"));
    let (outcome, moves) = desk.carry_out(&plan, &writing(sidecar, a));
    assert_eq!(
        reasons(&outcome),
        [("a.cr3", CHANGED), ("b.cr3", CHANGED)].map(|(name, reason)| (name.to_owned(), reason))
    );
    assert!(!outcome.needs_repair);
    assert_eq!(moves, []);
    let files = files(&desk.input());
    assert_eq!(files["a.cr3"], "photo a");
    assert_eq!(files["a.xmp"], "rating");
    assert_eq!(files["b.cr3"], "photo b");
    assert_eq!(files.len(), 5, "{files:?}");
}

/// Nobody takes the old name here. The sidecar would be left without a photo.
#[test]
fn a_sidecar_written_as_its_photo_leaves_is_not_left_alone() {
    let desk = bare(&["a", "b"]);
    let plan = desk.plan(&desk.rename(&["n", "m"]));
    let (a, sidecar) = (desk.input().join("a.cr3"), desk.input().join("a.xmp"));
    let (outcome, moves) = desk.carry_out(&plan, &writing(sidecar, a));
    assert_eq!(reasons(&outcome), [("a.cr3".to_owned(), CHANGED)]);
    assert!(!outcome.needs_repair);
    assert_eq!(moves.len(), 1);
    let names: Vec<String> = files(&desk.input()).into_keys().collect();
    assert_eq!(names, ["a.cr3", "a.cr3.dop", "a.xmp", "m.cr3", "m.cr3.dop"]);
}

/// It comes back from the Trash, beside what was written for it.
#[test]
fn a_sidecar_written_as_its_photo_goes_to_the_trash_brings_the_photo_back() {
    let desk = bare(&["a"]);
    let plan = desk.plan(&Order::Trash);
    let (a, sidecar) = (desk.input().join("a.cr3"), desk.input().join("a.xmp"));
    let (outcome, moves) = desk.carry_out(&plan, &writing(sidecar, a));
    assert_eq!(reasons(&outcome), [("a.cr3".to_owned(), CHANGED)]);
    assert!(!outcome.needs_repair);
    assert_eq!(moves, []);
    let files = desk.files();
    assert_eq!(files["in/a.cr3"], "photo a");
    assert_eq!(files["in/a.xmp"], "rating");
    assert_eq!(files["in/a.cr3.dop"], "dop a");
    assert_eq!(files.len(), 3, "{files:?}");
}

/// Both spellings are one name on most drives. What is there is new all the same.
#[test]
fn a_sidecar_written_as_its_photo_gets_another_case_keeps_the_photo_as_it_was() {
    let desk = bare(&["a"]);
    let plan = desk.plan(&desk.rename(&["A"]));
    let (a, sidecar) = (desk.input().join("a.cr3"), desk.input().join("a.xmp"));
    let (outcome, moves) = desk.carry_out(&plan, &writing(sidecar, a));
    assert_eq!(reasons(&outcome), [("a.cr3".to_owned(), CHANGED)]);
    assert!(!outcome.needs_repair);
    assert_eq!(moves, []);
    let names: Vec<String> = files(&desk.input()).into_keys().collect();
    assert_eq!(names, ["a.cr3", "a.cr3.dop", "a.xmp"]);
}

/// The old sidecar has gone ahead, and its name is taken when it comes back.
#[test]
fn a_sidecar_written_anew_where_the_old_one_was_is_told_as_unfinished() {
    let desk = Desk::new(&["a"]);
    let plan = desk.plan(&desk.rename(&["n"]));
    let (a, sidecar) = (desk.input().join("a.cr3"), desk.input().join("a.xmp"));
    let (outcome, _) = desk.carry_out(&plan, &writing(sidecar, a));
    assert!(outcome.needs_repair);
    assert_eq!(outcome.done, []);
    let files = files(&desk.input());
    assert_eq!(files["a.cr3"], "photo a");
    assert_eq!(files["a.xmp"], "rating");
    assert_eq!(files["n.xmp"], "sidecar of a");
    let reason = &outcome.failed[0].reason;
    assert!(reason.starts_with(CHANGED), "{reason}");
    let before = desk.files();
    assert!(reason.contains("n.xmp"), "{reason}");
    // Both sidecars are named then, and stay.
    let repaired = repair_with(&desk.journal(), &plain());
    assert!(!repaired.is_over);
    assert!(repaired.lines[0].contains("a.xmp or"), "{repaired:?}");
    assert_eq!(desk.files(), before);
}

/// Written after a has left the name and the run has looked there: for a file
/// that is gone. The photo that is to get the name must not get it, too.
#[test]
fn a_sidecar_written_at_a_name_that_is_free_for_a_moment_keeps_the_next_photo_away() {
    // Exchanged in one unit, and one after the other with names that shift.
    for (new, left) in [(["b", "a"], "a"), (["b", "c"], "b")] {
        let desk = bare(&["a", "b"]);
        let before = desk.files();
        let plan = desk.plan(&desk.rename(&new));
        let photo = desk.input().join(format!("{left}.cr3"));
        let sidecar = photo.with_extension("xmp");
        let (outcome, moves) = desk.carry_out(&plan, &writing_after(sidecar, photo));
        let failed = reasons(&outcome);
        assert!(!outcome.needs_repair);
        let mut after = desk.files();
        assert_eq!(after.remove(&format!("in/{left}.xmp")).unwrap(), "rating");
        if left == "a" {
            assert_eq!(failed.len(), 2, "{failed:?}");
            assert_eq!((after, moves.len()), (before, 0));
        } else {
            // It is beside no photo now: b is c.
            let why = "b.xmp was just written for the photo that is now c.cr3; rename it to \
                       c.xmp, then try again";
            assert_eq!(failed, [("a.cr3".to_owned(), why)]);
            assert_eq!(after["in/c.cr3"], "photo b");
            assert_eq!(after["in/a.cr3"], "photo a");
            assert!(!after.contains_key("in/b.cr3"));
        }
    }
}

/// The photo that it was written for has a sidecar under its new name. Nothing
/// that is said may lead to one of them replacing the other.
#[test]
fn a_sidecar_written_for_a_photo_that_has_one_is_not_to_be_renamed_over_it() {
    let mut desk = Desk::new(&["a", "b"]);
    fs::remove_file(desk.input().join("a.xmp")).unwrap();
    desk.photos[0] = photo(0, &desk.input().join("a.cr3"));
    let plan = desk.plan(&desk.rename(&["b", "c"]));
    let (b, sidecar) = (desk.input().join("b.cr3"), desk.input().join("b.xmp"));
    let (outcome, _) = desk.carry_out(&plan, &writing_after(sidecar, b));
    let why = "b.xmp was just written for the photo that is now c.cr3, which has c.xmp already; \
               keep the one you want under that name and move the other away, then try again";
    assert_eq!(reasons(&outcome), [("a.cr3".to_owned(), why)]);
    let files = files(&desk.input());
    assert_eq!(files["c.xmp"], "sidecar of b");
    assert_eq!(files["b.xmp"], "rating");
    assert_eq!(files["a.cr3"], "photo a");
}

/// Writes `file` once, right before the first file is moved after the one at `at`
/// was there, and is not any more.
fn writing_after(file: PathBuf, at: PathBuf) -> Tools {
    tools(move |moment, _| {
        if moment == Moment::Step && !at.exists() && !file.exists() {
            fs::write(&file, "rating").unwrap();
        }
        Ok(())
    })
}
