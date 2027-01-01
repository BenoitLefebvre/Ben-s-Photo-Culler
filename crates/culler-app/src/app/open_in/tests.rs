use std::sync::Mutex;

use super::*;
use crate::app::tests::config_in;

fn paths(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

fn lot(moves: &[(&str, Option<&str>)]) -> Places {
    let moves = moves.iter();
    moves
        .map(|(from, to)| (from.into(), to.map(PathBuf::from)))
        .collect()
}

#[test]
fn photos_that_are_gone_are_left_out_with_a_word() {
    let mut open_in = OpenIn::new(system(), Arc::new(|| ()));
    open_in.question = Some(Question {
        app: "Studio.app".into(),
        files: paths(&["a", "b", "c"]),
        is_seen: true,
    });
    open_in.waiting.push(HandOver {
        app: None,
        files: paths(&["b"]),
        since: Instant::now(),
    });
    open_in.choosing.insert(7, paths(&["c", "d"]));
    // Another photo gets the name of the one that is gone.
    let lots = [
        lot(&[("b", None), ("c", Some("b"))]),
        lot(&[("b", Some("e"))]),
    ];
    let problems = open_in.follow(&lots);
    assert_eq!(
        problems,
        [
            "1 photo was left out because it is no longer there.",
            "The photo is no longer there."
        ]
    );
    assert_eq!(open_in.question.unwrap().files, paths(&["a", "e"]));
    assert!(open_in.waiting.is_empty());
    assert_eq!(open_in.choosing[&7], paths(&["e", "d"]));
}

#[test]
fn a_photo_on_its_way_does_not_count_as_not_saved() {
    let folder = tempfile::tempdir().unwrap();
    let mut app = CullerApp::new(&egui::Context::default(), config_in(folder.path()));
    app.send(Some("Studio.app".into()), paths(&["a"]));
    app.note_unsaved();
    assert!(!app.is_unsaved.load(Ordering::SeqCst));
    assert!(app.is_handing_over.load(Ordering::SeqCst));
    app.open_in.waiting.clear();
    app.note_unsaved();
    assert!(!app.is_handing_over.load(Ordering::SeqCst));
}

/// Photos that are handed over, and the drives and apps for that.
struct Late {
    folder: tempfile::TempDir,
    app: CullerApp,
    ctx: egui::Context,
    /// While this is locked, no drive answers.
    drive: Arc<Mutex<()>>,
    /// While this is locked, macOS does not come back from being asked.
    mac: Arc<Mutex<()>>,
    asked: Arc<Mutex<Vec<PathBuf>>>,
}

impl Late {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let [drive, mac] = [(); 2].map(|()| Arc::<Mutex<()>>::default());
        let asked = Arc::<Mutex<Vec<PathBuf>>>::default();
        let mut config = config_in(folder.path());
        let ask = {
            let (mac, asked) = (Arc::clone(&mac), Arc::clone(&asked));
            move |files: &[PathBuf], may_ask: MayAsk| {
                if may_ask() {
                    asked.lock().unwrap().extend_from_slice(files);
                    drop(mac.lock().unwrap());
                }
            }
        };
        let (show, silent) = (ask.clone(), Arc::clone(&drive));
        config.other_apps = OtherApps {
            open: Arc::new(move |_, files, may_ask, _| ask(files, may_ask)),
            show: Arc::new(show),
            is_gone: Arc::new(move |file| {
                drop(silent.lock().unwrap());
                is_gone(file)
            }),
            ..system()
        };
        let ctx = egui::Context::default();
        let app = CullerApp::new(&ctx, config);
        Self {
            folder,
            app,
            ctx,
            drive,
            mac,
            asked,
        }
    }

    fn photo(&self, name: &str) -> PathBuf {
        let photo = self.folder.path().join(name);
        std::fs::write(&photo, "").unwrap();
        photo
    }

    fn update(&mut self) {
        let ctx = self.ctx.clone();
        self.app.update_open_in(&ctx);
    }

    #[track_caller]
    fn until(&mut self, is_done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !is_done(self) {
            assert!(start.elapsed() < Duration::from_secs(60), "waited too long");
            self.update();
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// The time of all that is on its way is up.
    fn time_out(&mut self) {
        for flight in self.app.open_in.flights.values_mut() {
            flight.until = Instant::now();
        }
        self.update();
    }

    fn problems(&self) -> &[String] {
        &self.app.open_in.problems
    }
}

#[test]
fn a_drive_that_answers_too_late_opens_nothing() {
    for (app, names, text) in [
        (
            Some("Studio.app"),
            &["a", "b"][..],
            "The photos were not opened because their drive took too long to answer.",
        ),
        (
            None,
            &["a"],
            "The photo was not shown because its drive took too long to answer.",
        ),
    ] {
        let mut late = Late::new();
        let photos: Vec<_> = names.iter().map(|name| late.photo(name)).collect();
        let drive = Arc::clone(&late.drive);
        let silent = drive.lock().unwrap();
        late.app.send(app.map(PathBuf::from), photos.clone());
        late.update();
        assert_eq!(late.app.open_in.on_their_way(), 1);
        late.time_out();
        assert_eq!(late.app.open_in.on_their_way(), 0, "it holds nothing up");
        // Another photo could have the name by now. This one has none, and to say
        // that it is no longer there would be wrong.
        std::fs::rename(&photos[0], late.folder.path().join("x")).unwrap();
        drop(silent);
        late.until(|late| !late.problems().is_empty());
        thread::sleep(Duration::from_millis(50));
        late.update();
        assert_eq!(late.problems(), [text]);
        assert_eq!(*late.asked.lock().unwrap(), paths(&[]));
    }
}

/// The photos stay in place then for as long as after any other request.
#[test]
fn a_request_made_at_the_last_moment_still_counts() {
    let mut late = Late::new();
    let photo = late.photo("a");
    let mac = Arc::clone(&late.mac);
    let busy = mac.lock().unwrap();
    late.app
        .send(Some("Studio.app".into()), vec![photo.clone()]);
    late.until(|late| !late.asked.lock().unwrap().is_empty());
    late.time_out();
    assert_eq!(late.app.open_in.on_their_way(), 1);
    late.time_out();
    assert_eq!(late.app.open_in.on_their_way(), 0);
    drop(busy);
    thread::sleep(Duration::from_millis(50));
    late.update();
    assert_eq!(late.problems(), [""; 0]);
    assert_eq!(*late.asked.lock().unwrap(), [photo]);
}
