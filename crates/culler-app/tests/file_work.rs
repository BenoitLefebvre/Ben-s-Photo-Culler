//! File work from outside: what the app sees of it.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use culler_app::files::{FileEvent, FileWorker, How, Mover, Moves, Order, Outcome};
use culler_core::files::OnClash;
use culler_core::{FileKind, Photo, PhotoId, SharedSidecar, SidecarPath};

struct Desk {
    folder: tempfile::TempDir,
    photos: Vec<Photo>,
    worker: FileWorker,
    events: Receiver<FileEvent>,
    moves: Arc<Mutex<Moves>>,
}

impl Desk {
    fn new(count: u32) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let (send, events) = channel();
        let send = Box::new(move |event| drop(send.send(event)));
        let worker = FileWorker::new(folder.path().join("support/journal"), send);
        fs::create_dir(folder.path().join("in")).unwrap();
        fs::create_dir(folder.path().join("out")).unwrap();
        let photos = (0..count).map(|id| photo(&folder.path().join("in"), id));
        Self {
            photos: photos.collect(),
            folder,
            worker,
            events,
            moves: Arc::default(),
        }
    }

    fn next(&self) -> FileEvent {
        self.events.recv_timeout(Duration::from_secs(120)).unwrap()
    }

    /// Everything that came until the end, and how it ended.
    fn run(&self, order: Order) -> (Vec<FileEvent>, Outcome) {
        self.worker
            .prepare(self.photos.clone(), order, OnClash::Skip);
        let FileEvent::Prepared(prepared) = self.next() else {
            panic!("not prepared");
        };
        assert_eq!(prepared.problem, None);
        self.worker.run(prepared.plan);
        let mut events = Vec::new();
        loop {
            match self.next() {
                FileEvent::Settle(mover) => self.worker.settled(Vec::new(), mover),
                FileEvent::Freeze(mains) => {
                    assert_eq!(mains.len(), self.photos.len());
                    let moves = Arc::clone(&self.moves);
                    let tell = move |new| moves.lock().unwrap().extend::<Moves>(new);
                    let mover = Mover::new(Box::new(tell));
                    self.worker.settled(self.photos.clone(), mover);
                }
                FileEvent::Finished(outcome) => return (events, outcome),
                event => events.push(event),
            }
        }
    }

    fn names(&self, folder: &str) -> Vec<String> {
        let entries = fs::read_dir(self.folder.path().join(folder)).unwrap();
        let mut names: Vec<String> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn out(&self) -> PathBuf {
        self.folder.path().join("out")
    }
}

fn photo(folder: &Path, id: u32) -> Photo {
    let primary = folder.join(format!("{id:03}.jpg"));
    fs::write(&primary, format!("photo {id}")).unwrap();
    let path = folder.join(format!("{id:03}.xmp"));
    fs::write(&path, format!("sidecar {id}")).unwrap();
    let metadata = fs::metadata(&primary).unwrap();
    Photo {
        id: PhotoId(id),
        primary,
        paired: Vec::new(),
        kind: FileKind::Jpeg,
        size: metadata.len(),
        paired_size: 0,
        modified: metadata.modified().unwrap(),
        created: None,
        modified_day: 0,
        sidecar: SidecarPath { path, exists: true },
        shared_sidecar: SharedSidecar::Known,
        xmp: Default::default(),
        captured: None,
        captured_nanos: None,
        problem: None,
        sidecar_problem: None,
    }
}

#[test]
fn renames_300_photos_and_reports_each_in_order() {
    let desk = Desk::new(300);
    let names = desk
        .photos
        .iter()
        .map(|photo| (photo.id, format!("new-{:03}", photo.id.0)));
    let (events, outcome) = desk.run(Order::Rename(names.collect()));
    let reported = events.iter().map(|event| match event {
        FileEvent::UnitDone(done) => done.unit.photos[0].0,
        other => panic!("{other:?}"),
    });
    assert!(reported.eq(0..300));
    assert_eq!((outcome.done.len(), outcome.failed.len()), (300, 0));
    assert_eq!(desk.names("in").len(), 600);
    assert_eq!(desk.names("in")[0], "new-000.jpg");
    for (id, (from, to)) in (0..).zip(desk.moves.lock().unwrap().iter()) {
        assert_eq!(*from, desk.photos[id].primary);
        let to = to.as_ref().unwrap();
        assert_eq!(
            fs::read_to_string(&to.primary).unwrap(),
            format!("photo {id}")
        );
        let sidecar = fs::read_to_string(&to.sidecar.path).unwrap();
        assert_eq!(sidecar, format!("sidecar {id}"));
    }
    assert_eq!(desk.names("support"), Vec::<String>::new());

    let undo = Order::Undo {
        work: outcome.work,
        done: outcome.done,
    };
    let (_, undone) = desk.run(undo);
    assert_eq!((undone.done.len(), undone.failed.len()), (300, 0));
    assert_eq!(desk.names("in")[599], "299.xmp");
}

#[test]
fn a_move_within_a_drive_keeps_the_files_and_a_copy_makes_new_ones() {
    let desk = Desk::new(3);
    let to = desk.out();
    let (events, copied) = desk.run(Order::Transfer {
        to: to.clone(),
        how: How::Copy,
    });
    let bytes = events.iter().map(|event| match event {
        FileEvent::Copied(bytes) => *bytes,
        _ => 0,
    });
    assert_eq!(
        bytes.sum::<u64>(),
        3 * ("photo 0".len() + "sidecar 0".len()) as u64
    );
    assert_eq!(desk.names("in"), desk.names("out"));
    assert_eq!(copied.failed, []);
    fs::remove_dir_all(&to).unwrap();
    fs::create_dir(&to).unwrap();
    let how = How::Auto;
    let (_, moved) = desk.run(Order::Transfer { to, how });
    assert_eq!(moved.failed, []);
    assert_eq!(desk.names("in"), Vec::<String>::new());
    assert_eq!(desk.names("out").len(), 6);
}
