//! The filmstrip while files are moved, copied or put right.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use culler_core::PhotoId;
use culler_core::files::OnClash;
use culler_xmp::Rating;
use eframe::egui::accesskit::Role;
use eframe::egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{AccessKitNode, Queryable};
use tempfile::TempDir;

use crate::app::CullerApp;
use crate::app::tests::config_in;
use crate::files::{How, Moment, Order, Tools};
use crate::settings::View;

const LIMIT: Duration = Duration::from_secs(120);

type Hook = dyn Fn(Moment, &Path) -> io::Result<()> + Send + Sync;

/// Where the work on files waits.
#[derive(Clone, Default)]
struct Stop(Arc<(AtomicBool, AtomicBool)>);

impl Stop {
    fn wait(&self) {
        self.0.0.store(true, Ordering::SeqCst);
        while !self.0.1.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn is_reached(&self) -> bool {
        self.0.0.load(Ordering::SeqCst)
    }

    fn open(&self) {
        self.0.1.store(true, Ordering::SeqCst);
    }
}

/// Work that fails from the `count`th name on until it is to be put right, which
/// waits.
struct Broken {
    is_failing: Arc<AtomicBool>,
    repairing: Stop,
}

fn broken(count: usize) -> (Broken, Box<Hook>) {
    let broken = Broken {
        is_failing: Arc::new(AtomicBool::new(true)),
        repairing: Stop::default(),
    };
    let (fails, stop) = (Arc::clone(&broken.is_failing), broken.repairing.clone());
    let names = AtomicUsize::new(0);
    let hook = move |moment, _: &Path| {
        if !matches!(moment, Moment::BeforeName | Moment::Step) {
            return Ok(());
        }
        if !fails.load(Ordering::SeqCst) {
            stop.wait();
            return Ok(());
        }
        if moment == Moment::BeforeName {
            names.fetch_add(1, Ordering::SeqCst);
        }
        match names.load(Ordering::SeqCst) > count {
            true => Err(io::Error::other("failed")),
            false => Ok(()),
        }
    };
    (broken, Box::new(hook))
}

/// The folders `in`, which is open in the filmstrip, and `out`.
struct Desk {
    harness: Harness<'static, CullerApp>,
    stop: Stop,
    folder: TempDir,
}

/// Also when a test fails.
impl Drop for Desk {
    fn drop(&mut self) {
        self.stop.open();
    }
}

impl Desk {
    /// `count` photos are listed. Each file has its first name as its content.
    fn new(names: &[&str], count: usize, hook: Box<Hook>, stop: &Stop) -> Self {
        let folder = tempfile::tempdir().unwrap();
        for sub in ["in", "out"] {
            fs::create_dir(folder.path().join(sub)).unwrap();
        }
        for name in names {
            fs::write(folder.path().join("in").join(name), name).unwrap();
        }
        let mut config = config_in(folder.path());
        config.settings.view = View::Filmstrip;
        let harness = Harness::builder()
            .with_size([900.0, 600.0])
            .build_eframe(|cc| CullerApp::new(&cc.egui_ctx, config));
        let mut desk = Self {
            harness,
            stop: stop.clone(),
            folder,
        };
        let tools = Tools {
            trash: Box::new(|_| panic!("nothing goes to the Trash")),
            hook,
        };
        let journal = desk.path("journal");
        desk.app().library.work_with(journal, tools);
        desk.open("in", count);
        desk
    }

    fn app(&mut self) -> &mut CullerApp {
        self.harness.state_mut()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    #[track_caller]
    fn open(&mut self, folder: &str, count: usize) {
        let path = self.path(folder);
        self.app().open(path);
        self.listed(count);
    }

    #[track_caller]
    fn listed(&mut self, count: usize) {
        self.until("the photos", |app| {
            app.library.progress() == (count, count)
                && app.selection.visible().len() == count
                && !app.follows_first
        });
    }

    #[track_caller]
    fn until(&mut self, what: &str, is_done: impl Fn(&mut CullerApp) -> bool) {
        let start = Instant::now();
        while !is_done(self.app()) {
            let app = self.app();
            assert!(
                start.elapsed() < LIMIT,
                "waited too long for {what}: {:?}, {:?}",
                app.library.errors(),
                app.library.notice()
            );
            self.harness.step();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[track_caller]
    fn settled(&mut self) {
        self.until("the end", |app| {
            app.library.leftover().is_none()
                && !app.library.is_working_on_files()
                && app.library.pending_saves() == 0
        });
        self.app().library.refocused();
        self.harness.run_steps(6);
    }

    #[track_caller]
    fn start(&mut self, ids: &[PhotoId], order: Order) {
        let library = &mut self.app().library;
        library.prepare_files(ids, order, OnClash::Skip).unwrap();
        let start = Instant::now();
        let prepared = loop {
            assert!(start.elapsed() < LIMIT);
            self.harness.step();
            if let Some(prepared) = self.app().library.take_prepared() {
                break prepared;
            }
        };
        assert_eq!(prepared.problem, None);
        self.app().library.run_files(prepared.plan);
    }

    /// The repair, up to where it moves the first file.
    #[track_caller]
    fn repair(&mut self, broken: &Broken) {
        broken.is_failing.store(false, Ordering::SeqCst);
        self.app().library.dismiss_errors();
        self.app().library.repair_files();
        let repairing = broken.repairing.clone();
        self.until("the repair", move |_| repairing.is_reached());
        self.harness.run_steps(3);
    }

    fn id(&mut self, file: &str) -> PhotoId {
        let path = self.path(file);
        let mut photos = self.app().library.photos().iter();
        let photo = photos.find(|photo| photo.primary == path);
        photo.unwrap_or_else(|| panic!("no {file}")).id
    }

    fn ids(&mut self) -> Vec<PhotoId> {
        self.app().selection.visible().to_vec()
    }

    #[track_caller]
    fn highlight(&mut self, id: PhotoId) {
        self.app().selection.click(id);
        self.harness.run_steps(3);
        let app = self.app();
        assert_eq!(app.seen_focus, app.focused_cell());
    }

    /// What the highlighted photo has in its main file.
    #[track_caller]
    fn highlighted(&mut self) -> String {
        let app = self.app();
        let id = app.selection.focused().expect("a highlight");
        assert_eq!(app.selection.ids(), [id]);
        let path = app.photo(id).expect("the photo").primary.clone();
        fs::read_to_string(path).unwrap()
    }

    fn press(&mut self, key: Key) {
        self.press_with(key, Modifiers::NONE);
    }

    /// Its stars are there from then on.
    #[track_caller]
    fn hover_cell(&mut self, name: &str) {
        let is_it = |node: &AccessKitNode<'_>| {
            node.role() == Role::ListBoxOption
                && node.label().is_some_and(|label| label.starts_with(name))
        };
        self.harness.get_by(is_it).hover();
        self.harness.run_steps(3);
    }

    fn press_with(&mut self, key: Key, modifiers: Modifiers) {
        for pressed in [true, false] {
            self.harness.input_mut().events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            });
        }
        self.harness.step();
    }

    /// The rating on disk of each photo in the folder, by what is in its main file.
    fn on_disk(&self, folder: &str) -> HashMap<String, Option<Rating>> {
        let photos = culler_core::scan(&self.path(folder), false).unwrap();
        let rating = |path: &Path| culler_xmp::parse(&fs::read(path).ok()?).ok()?.rating;
        let photos = photos.iter().map(|photo| {
            let content = fs::read_to_string(&photo.primary).unwrap();
            (content, rating(&photo.sidecar.path))
        });
        photos.collect()
    }

    #[track_caller]
    fn assert_on_disk(&self, folder: &str, expected: &[(&str, Option<u8>)]) {
        assert_eq!(self.on_disk(folder), expected_ratings(expected), "{folder}");
    }

    /// None since the last repair began.
    #[track_caller]
    fn assert_no_errors(&mut self) {
        let errors = self.app().library.errors();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(self.app().library.unsaved(), []);
    }
}

fn expected_ratings(expected: &[(&str, Option<u8>)]) -> HashMap<String, Option<Rating>> {
    let expected = expected.iter();
    let expected = expected.map(|&(name, stars)| (name.to_owned(), stars.map(Rating::Stars)));
    expected.collect()
}

#[test]
fn keys_rate_the_photo_on_screen_while_it_is_moved_or_copied() {
    for how in [How::Move, How::Copy] {
        let stop = Stop::default();
        let waits = stop.clone();
        let hook = move |moment, _: &Path| {
            if moment == Moment::BeforeName {
                waits.wait();
            }
            Ok(())
        };
        let names = ["a.cr3", "a.jpg", "b.cr3", "c.cr3", "d.cr3"];
        let mut desk = Desk::new(&names, 4, Box::new(hook), &stop);
        let ids = desk.ids();
        desk.highlight(ids[0]);
        let to = desk.path("out");
        desk.start(&ids[..2], Order::Transfer { to, how });
        let reached = stop.clone();
        desk.until("the work", move |_| reached.is_reached());
        desk.press(Key::Num3);
        desk.press(Key::ArrowRight);
        desk.press(Key::Num4);
        desk.press(Key::ArrowRight);
        desk.press(Key::Num2);
        desk.press(Key::ArrowLeft);
        assert_eq!(desk.highlighted(), "b.cr3");
        let is_move = matches!(how, How::Move);
        // The originals of a copy stay where they are, so nothing has to wait.
        let waiting = if is_move { 2 } else { 0 };
        desk.until("the ratings", move |app| {
            app.library.pending_saves() == waiting
        });
        stop.open();
        desk.settled();
        let rated = [("a.cr3", Some(3)), ("b.cr3", Some(4))];
        let others = [("c.cr3", Some(2)), ("d.cr3", None)];
        if is_move {
            desk.assert_on_disk("out", &rated);
            desk.assert_on_disk("in", &others);
        } else {
            desk.assert_on_disk("in", &[rated, others].concat());
        }
        let next = if is_move { "c.cr3" } else { "b.cr3" };
        assert_eq!(desk.highlighted(), next);
        desk.assert_no_errors();
    }
}

/// Two photos were to exchange their names. The repair gives them their own ones
/// back, so each comes to where the other was.
#[test]
fn highlight_and_keys_stay_with_the_photo_that_a_repair_renames() {
    for at in 0..2 {
        let (broken, hook) = broken(2);
        let names = ["a.cr3", "b.cr3", "c.cr3"];
        let mut desk = Desk::new(&names, 3, hook, &broken.repairing);
        let ids = desk.ids();
        let new = [(ids[0], "b".to_owned()), (ids[1], "a".to_owned())];
        desk.start(&ids[..2], Order::Rename(new.into()));
        desk.until("the leftover", |app| app.library.leftover().is_some());
        desk.app().library.refocused();
        desk.listed(3);
        let before = desk.ids();
        desk.highlight(before[at]);
        let shown = desk.highlighted();
        let path = |desk: &mut Desk| {
            let id = desk.app().selection.focused().unwrap();
            desk.app().photo(id).unwrap().primary.clone()
        };
        let was_at = path(&mut desk);

        desk.repair(&broken);
        desk.press(Key::Num3);
        broken.repairing.open();
        desk.settled();
        desk.listed(3);
        assert_eq!(desk.highlighted(), shown);
        if at == 0 {
            assert_ne!(path(&mut desk), was_at, "it has got another name");
        }
        desk.press(Key::Num5);
        desk.settled();
        let stars = |name: &str| (shown == name).then_some(5);
        let expected = names.map(|name| (name, stars(name)));
        desk.assert_on_disk("in", &expected);
        desk.assert_no_errors();
    }
}

/// A pair was to get another name, and only one of its files has it. Both halves are
/// in the list then, and `c.cr3`. `None` if it does not end like that when the work
/// fails from the `count`th name on.
fn halves(count: usize) -> Option<(Desk, Broken)> {
    let (broken, hook) = broken(count);
    let names = ["a.cr3", "a.jpg", "c.cr3"];
    let mut desk = Desk::new(&names, 2, hook, &broken.repairing);
    let ids = desk.ids();
    desk.start(&ids[..1], Order::Rename([(ids[0], "b".to_owned())].into()));
    // Whatever fails is tried again at once.
    let is_over = |app: &mut CullerApp| {
        !app.library.is_working_on_files() && !app.library.is_repairing_files()
    };
    desk.until("the end", is_over);
    desk.app().library.refocused();
    desk.until("the second try", is_over);
    desk.harness.run_steps(6);
    let is_half = desk.path("in/a.cr3").exists() != desk.path("in/a.jpg").exists();
    if desk.app().library.leftover().is_none() || !is_half {
        return None;
    }
    desk.listed(3);
    Some((desk, broken))
}

#[test]
fn the_highlight_goes_to_the_pair_that_a_repair_brings_together() {
    let mut found = Vec::new();
    for count in 0..4 {
        for at in 0..2 {
            let Some((mut desk, broken)) = halves(count) else {
                continue;
            };
            let half = desk.ids()[at];
            desk.highlight(half);
            found.push(desk.highlighted());
            desk.repair(&broken);
            broken.repairing.open();
            desk.settled();
            desk.listed(2);
            assert_eq!(desk.highlighted(), "a.cr3", "{count}, {at}");
            desk.press(Key::Num4);
            desk.settled();
            desk.assert_on_disk("in", &[("a.cr3", Some(4)), ("c.cr3", None)]);
        }
    }
    found.sort();
    found.dedup();
    assert_eq!(found, ["a.cr3", "a.jpg"]);
}

/// The rating and the highlight go the same way. Until it is saved, the note for a
/// crash has it.
#[test]
fn a_rating_that_waits_while_a_repair_brings_a_pair_together_is_for_the_pair() {
    let mut waited = Vec::new();
    for (count, at) in (0..4).flat_map(|count| [(count, 0), (count, 1)]) {
        let Some((mut desk, broken)) = halves(count) else {
            continue;
        };
        let half = desk.ids()[at];
        desk.highlight(half);
        let name = desk.highlighted();
        desk.repair(&broken);
        desk.press(Key::Num4);
        let note = desk.path("held-ratings.json");
        let read = || fs::read_to_string(&note).unwrap_or_default();
        if desk.app().library.pending_saves() > 0 {
            desk.until("the note", |_| read().contains("\"stars\": 4"));
            waited.push(name.clone());
        }
        broken.repairing.open();
        desk.settled();
        desk.listed(2);
        assert_eq!(desk.highlighted(), "a.cr3", "{count}, {name}");
        desk.assert_on_disk("in", &[("a.cr3", Some(4)), ("c.cr3", None)]);
        desk.until("the end of the note", |_| !note.exists());
        desk.assert_no_errors();
        assert_eq!(desk.app().library.missing_ratings(), [""; 0]);
    }
    assert!(waited.iter().any(|name| name == "a.jpg"), "{waited:?}");
}

/// The JPEG and `c.cr3` are selected, but not the RAW, when a repair brings the pair
/// together. In that very frame, no more may change than what was drawn as chosen.
#[test]
fn a_pair_brought_together_is_not_chosen_for_its_jpeg_beside_others() {
    let mut tried = 0;
    for (count, is_on_jpeg, act) in (0..4).flat_map(|count| {
        [false, true]
            .into_iter()
            .flat_map(move |is| ["key", "Trash", "star"].map(|act| (count, is, act)))
    }) {
        let Some((mut desk, broken)) = halves(count) else {
            continue;
        };
        tried += 1;
        let what = format!("{count}, {act}, on the JPEG: {is_on_jpeg}");
        // All fit in, so nothing scrolls away from the pointer.
        desk.harness.set_size(vec2(1400.0, 1000.0));
        let app = desk.app();
        app.settings.view = View::Gallery;
        app.settings.thumbnail_size = 130.0;
        app.settings.auto_advance = false;
        app.refresh();
        let [raw, jpeg, other] = ["a.cr3", "a.jpg", "c.cr3"].map(|name| {
            let photos = desk.app().library.photos().iter();
            let mut found = photos.filter(|p| fs::read_to_string(&p.primary).unwrap() == name);
            found.next().unwrap().id
        });
        let (first, last) = if is_on_jpeg {
            (other, jpeg)
        } else {
            (jpeg, other)
        };
        desk.highlight(first);
        desk.app().selection.toggle(last);
        desk.harness.run_steps(3);
        desk.repair(&broken);
        let name = |app: &CullerApp| {
            let path = &app.photo(raw).unwrap().primary;
            path.file_stem().unwrap().to_str().unwrap().to_owned()
        };
        let cell = format!("{}.cr3", name(desk.app()));
        desk.hover_cell(&cell);
        let app = desk.app();
        assert_eq!(app.seen_focus, app.focused_cell(), "{what}");
        broken.repairing.open();
        let start = Instant::now();
        while desk.app().library.photos().len() == 3 {
            assert!(start.elapsed() < LIMIT);
            if desk.app().library.poll() {
                desk.app().refresh();
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        match act {
            "key" => desk.press(Key::Num5),
            "Trash" => {
                desk.press_with(Key::Backspace, Modifiers::COMMAND);
                let dialog = desk.app().files.dialog.take();
                let asked = dialog.map(|dialog| dialog.scope().photos.clone());
                assert_eq!(asked, (!is_on_jpeg).then(|| vec![other]), "{what}");
            }
            _ => {
                desk.harness.get_by_label("5 stars (5)").click();
                desk.harness.step();
            }
        }
        if act != "star" {
            assert_eq!(desk.highlighted(), "c.cr3", "{what}");
        }
        desk.settled();
        let five = |is_so: bool| is_so.then_some(5);
        let expected = [
            ("a.cr3", five(act == "star")),
            ("c.cr3", five(act == "key" && !is_on_jpeg)),
        ];
        assert_eq!(desk.on_disk("in"), expected_ratings(&expected), "{what}");
        desk.assert_no_errors();
    }
    assert!(tried >= 6, "{tried}");
}

/// The photo on screen goes back to the folder it came from. The one that takes its
/// place has not been seen when the next key comes.
#[test]
fn a_key_is_not_for_the_photo_that_follows_one_a_repair_takes_away() {
    // The photo itself has moved, and then the file beside it could not.
    let (broken, hook) = broken(1);
    let names = ["a.cr3", "a.cr3.dop", "b.cr3"];
    let mut desk = Desk::new(&names, 2, hook, &broken.repairing);
    fs::write(desk.path("out/z.cr3"), "z.cr3").unwrap();
    let ids = desk.ids();
    let to = desk.path("out");
    desk.start(&ids[..1], Order::Transfer { to, how: How::Move });
    desk.until("the leftover", |app| app.library.leftover().is_some());
    assert!(desk.path("out/a.cr3").exists());
    desk.open("out", 2);
    let id = desk.id("out/a.cr3");
    desk.highlight(id);
    desk.repair(&broken);
    desk.press(Key::Num3);
    assert_eq!(desk.highlighted(), "a.cr3");
    broken.repairing.open();
    // The frame in which it is gone is the one with the key.
    let start = Instant::now();
    while desk.app().library.photos().len() == 2 {
        assert!(start.elapsed() < LIMIT);
        if desk.app().library.poll() {
            desk.app().refresh();
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    desk.press(Key::Num5);
    desk.settled();
    assert_eq!(desk.highlighted(), "z.cr3");
    desk.assert_on_disk("out", &[("z.cr3", None)]);
    desk.assert_on_disk("in", &[("a.cr3", Some(3)), ("b.cr3", None)]);
    // It is seen now.
    desk.press(Key::Num1);
    desk.settled();
    desk.assert_on_disk("out", &[("z.cr3", Some(1))]);
    desk.assert_no_errors();
}
