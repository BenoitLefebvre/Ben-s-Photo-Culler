//! Random sequences of all that the user can do with a burst of photos that only their
//! exact dates tell apart, with the app cut off again and again. Whatever happens, no
//! photo gets a rating that was not for it, and none gets lost without a word.
//!
//! From seed 1000 on, things also go wrong around the note about waiting ratings: the
//! disk is full, another instance of the app has the lock, the one before has not quite
//! ended, or nobody may look into the Trash.
//!
//! From seed 100000 on, another app gives a photo a label while one of an earlier run
//! waits for it, and nothing tells the app of that.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::time::SystemTime;

use culler_xmp::Label;

use super::*;

const NOTE: &str = "held-ratings.json";
const OTHER: &str = "other drive";
const UNPLUGGED: &str = "unplugged";
const LOCK: &str = "held-ratings.lock";
const FULL: &str = "disk is full";
/// Below this, a seed does what it did before there were faults.
const FAULTS_FROM: u64 = 1000;
/// Below this, no other app changes a sidecar.
const OTHER_APP_FROM: u64 = 100_000;
const NAMES: [&str; 5] = ["a", "b", "c", "d", "e"];

/// Random numbers, the same for each seed.
struct Dice(u64);

impl Dice {
    fn new(seed: u64) -> Self {
        Self((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }

    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % limit
    }

    /// Once in so many times.
    fn is_one_in(&mut self, count: usize) -> bool {
        self.below(count) == 0
    }

    fn some<T: Clone>(&mut self, all: &[T]) -> Vec<T> {
        let mut some: Vec<T> = all.iter().filter(|_| self.is_one_in(2)).cloned().collect();
        if some.is_empty() && !all.is_empty() {
            some.push(all[self.below(all.len())].clone());
        }
        some
    }
}

/// Where the thread that moves files is to wait: after so many steps.
#[derive(Default)]
struct Pause(Mutex<Option<(usize, Stop)>>);

impl Pause {
    fn set(&self, steps: usize) -> Stop {
        let stop = Stop::default();
        *self.0.lock().unwrap() = Some((steps, stop.clone()));
        stop
    }

    fn step(&self) {
        let mut pause = self.0.lock().unwrap();
        let Some((left, stop)) = &mut *pause else {
            return;
        };
        if *left > 0 {
            *left -= 1;
            return;
        }
        let stop = stop.clone();
        *pause = None;
        drop(pause);
        stop.wait();
    }
}

/// What the user gives to one photo: labels, each unlike all others.
struct Given {
    /// What the photo showed after what the user did, in this order. It has none at first.
    labels: Vec<Option<String>>,
    /// From here on, one of them has to be there in the end.
    floor: usize,
    /// The app was cut off when it was not known what of this was on the disk. Or the
    /// user gave what the app showed, after another app had given something else.
    is_vague: bool,
    /// The same, but it is known that only the last one or none can be.
    can_be_cleared: bool,
    /// Another app gave the last one, and the app may not have seen it.
    is_from_outside: bool,
}

struct Burst {
    desk: Desk,
    /// What the photos of this run were made as.
    names: HashMap<PhotoId, String>,
    dice: Dice,
    pause: Arc<Pause>,
    given: BTreeMap<String, Given>,
    /// All that was told in all runs of the app.
    told: String,
    /// What was done, for the message of a failed test.
    log: String,
    /// The folder of the photos at first. It can get another name.
    home: &'static str,
    open: String,
    last_label: usize,
    held: Option<Stop>,
    /// Most photos have no label then, so that one which was not for them does not differ
    /// from what the note says was there before.
    is_rarely_rated: bool,
    /// What goes wrong around the note, if anything does. With numbers of its own, so
    /// that the rest of a seed stays what it was.
    faults: Option<Dice>,
    /// As another instance of the app has it. With a time if that is the one before,
    /// which ends then.
    lock: Option<(fs::File, Option<Instant>)>,
    /// When another app changes a sidecar, if one does. With numbers of its own too.
    other_app: Option<Dice>,
}

/// Also when a test fails, for the one who clears up.
impl Drop for Burst {
    fn drop(&mut self) {
        self.open_trash();
    }
}

fn library_in(root: &Path, pause: &Arc<Pause>) -> Library {
    let config = LibraryConfig::new("/does/not/exist".into());
    let mut library = Library::new(config, Arc::new(|| {}));
    let pause = Arc::clone(pause);
    let hook = move |_, _: &Path| {
        pause.step();
        Ok(())
    };
    library.work_with(root.join("journal"), tools(Box::new(hook)));
    library
}

/// The files in a folder and below it.
fn files_in(folder: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => files.extend(files_in(&path)),
            false => files.push(path),
        }
    }
    files
}

fn label_in(path: &Path) -> Option<String> {
    match parse(&fs::read(path).ok()?).ok()?.label? {
        Label::Other(name) => Some(name),
        other => panic!("{other:?}"),
    }
}

impl Burst {
    fn new(seed: u64) -> Self {
        let mut dice = Dice::new(seed);
        let mut faults = (seed >= FAULTS_FROM).then(|| Dice::new(seed ^ 0x5EED));
        // Then nothing but the place tells the photos apart.
        let is_all_twins = faults.as_mut().is_some_and(|dice| dice.is_one_in(3));
        let desk = Desk::new(&[]);
        fs::create_dir(desk.path(OTHER)).unwrap();
        fs::write(desk.path("no patience"), "").unwrap();
        if dice.is_one_in(2) {
            fs::write(desk.path("drive rounds"), "").unwrap();
        }
        let mut given = BTreeMap::new();
        let mut date = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_001);
        for name in NAMES {
            let is_pair = dice.is_one_in(3);
            for kind in ["cr3", "jpg"].into_iter().take(1 + usize::from(is_pair)) {
                let path = desk.path(&format!("in/{name}.{kind}"));
                fs::write(&path, format!("photo {name}.{kind}")).unwrap();
                let file = fs::File::options().write(true).open(path).unwrap();
                file.set_modified(date).unwrap();
            }
            let later = Duration::from_millis([0, 500, 1000, 2000][dice.below(4)]);
            if !is_all_twins {
                date += later;
            }
            let nothing = Given {
                labels: vec![None],
                floor: 0,
                is_vague: false,
                can_be_cleared: false,
                is_from_outside: false,
            };
            given.insert(name.to_owned(), nothing);
        }
        let is_rarely_rated = dice.is_one_in(2);
        let mut burst = Self {
            desk,
            names: HashMap::new(),
            dice,
            pause: Arc::default(),
            given,
            told: String::new(),
            log: format!("seed {seed}, all twins: {is_all_twins}"),
            home: "in",
            open: "in".to_owned(),
            last_label: 0,
            held: None,
            is_rarely_rated,
            faults,
            lock: None,
            other_app: (seed >= OTHER_APP_FROM).then(|| Dice::new(seed ^ 0xA99)),
        };
        burst.desk.library.shutdown();
        burst.start();
        burst
    }

    fn log(&mut self, text: &str) {
        write!(self.log, "\n{text}").unwrap();
    }

    /// Whether this goes wrong now, once in so many times.
    fn is_wrong(&mut self, count: usize) -> bool {
        self.faults
            .as_mut()
            .is_some_and(|dice| dice.is_one_in(count))
    }

    /// Another app gives a photo a label, once in so many times, while a label of an
    /// earlier run waits: for a search that is held, or for a drive. Nothing tells the
    /// app. It is newer than what waits, so that must not replace it without a word.
    /// Not while the app saves something of this run: then nobody knows which was first.
    /// Files can be left in the middle of a move then: the repair has to see what is new.
    /// But not while the repair is at them: what is written for a file after another
    /// one has taken its name, no look can catch, and this test cannot tell that moment
    /// from the one before, which the repair does catch.
    fn write_as_other_app(&mut self, count: usize) {
        let library = &self.desk.library;
        let is_waiting = self.held.is_some() || !library.missing_ratings().is_empty();
        let is_busy = library.pending_saves() > 0
            || library.is_working_on_files()
            || library.is_repairing_files()
            || !library.files.is_repair_over();
        let Some(dice) = self.other_app.as_mut().filter(|_| is_waiting && !is_busy) else {
            return;
        };
        if !dice.is_one_in(count) {
            return;
        }
        let folders = [self.home, "out", OTHER].map(|name| self.desk.path(name));
        let folders = folders.iter().filter(|folder| folder.exists());
        let mut photos: Vec<Photo> = folders
            .flat_map(|folder| culler_core::scan(folder, false).unwrap())
            .collect();
        // Rather one that something waits for.
        let note = fs::read_to_string(self.desk.path(NOTE)).unwrap_or_default();
        let is_noted = |photo: &Photo| {
            let name = photo.primary.file_name().unwrap().to_str().unwrap();
            note.contains(&format!("/{name}\""))
        };
        if photos.iter().any(is_noted) {
            photos.retain(is_noted);
        }
        if photos.is_empty() {
            return;
        }
        let photo = &photos[dice.below(photos.len())];
        let Some(name) = made_as(&photo.primary) else {
            return;
        };
        self.last_label += 1;
        let label = format!("L{}x", self.last_label);
        let change = Change {
            rating: None,
            label: Some(Some(Label::Other(label.clone()))),
        };
        let sidecar = &photo.sidecar.path;
        let before = fs::read(sidecar).ok();
        let Ok(content) = culler_xmp::apply(before.as_deref(), &change, "2026", "CR3") else {
            return;
        };
        fs::write(sidecar, content).unwrap();
        self.log(&format!("another app\n  {name}: {label:?}"));
        let given = self.given.get_mut(&name).unwrap();
        given.labels.push(Some(label));
        given.floor = given.labels.len() - 1;
        (given.is_vague, given.can_be_cleared) = (false, false);
        given.is_from_outside = true;
    }

    fn open_trash(&self) {
        let trash = self.desk.path(".Trash");
        let _ = fs::set_permissions(trash, fs::Permissions::from_mode(0o755));
    }

    fn is_trash_closed(&self) -> bool {
        let trash = self.desk.path(".Trash");
        trash.exists() && fs::read_dir(trash).is_err()
    }

    fn free_lock(&mut self) {
        if self.lock.take().is_some() {
            self.log("the lock is free");
        }
    }

    /// What goes wrong before the app is started.
    fn start_faults(&mut self) -> bool {
        self.lock = None;
        let has_note = [NOTE, "held-ratings.doubtful.json"]
            .iter()
            .any(|name| self.desk.path(name).exists());
        if self.is_wrong(3) {
            let lock = fs::File::create(self.desk.path(LOCK)).unwrap();
            lock.lock().unwrap();
            // An instance that is still there would have taken what the note has.
            let end = has_note.then(|| Instant::now() + Duration::from_secs(1));
            self.lock = Some((lock, end));
            self.log(&format!("the lock is held, for a moment: {has_note}"));
            return has_note;
        }
        if self.desk.path(".Trash").exists() && self.is_wrong(3) {
            self.log("the Trash is closed");
            let closed = fs::Permissions::from_mode(0o000);
            fs::set_permissions(self.desk.path(".Trash"), closed).unwrap();
        }
        false
    }

    /// What goes wrong, or is right again, between two things that the user does.
    fn change_faults(&mut self) {
        if self.is_trash_closed() && self.is_wrong(3) {
            self.log("the Trash is open");
            self.open_trash();
        }
        let full = self.desk.path(FULL);
        if full.exists() && self.is_wrong(3) {
            self.log("the disk has room");
            fs::remove_file(full).unwrap();
        } else if !full.exists() && self.is_wrong(5) {
            self.log("the disk is full");
            fs::write(full, "").unwrap();
        }
    }

    fn start(&mut self) {
        let root = self.desk.folder.path().to_owned();
        let is_early = self.start_faults();
        self.desk.library = library_in(&root, &self.pause);
        self.held = None;
        if self.dice.is_one_in(2) {
            let stop = Stop::default();
            self.desk.stops.push(stop.clone());
            self.held = Some(stop.clone());
            let note = self.desk.library.files.held_note.as_mut().unwrap();
            note.hold = Some(Arc::new(move || stop.wait()));
        }
        self.log(&format!("start, held: {}", self.held.is_some()));
        self.open_folder();
        if is_early {
            // Before the app has heard of the note.
            self.work_of(2, true);
            self.free_lock();
        }
    }

    fn open_folder(&mut self) {
        let folder = self.desk.path(&self.open);
        self.names.clear();
        self.desk.library.open(folder, false);
        self.wait(20);
    }

    /// Lets the app run for so many milliseconds.
    fn wait(&mut self, time: u64) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(time) {
            self.desk.library.poll();
            self.end_lock();
            std::thread::sleep(Duration::from_millis(1));
        }
        self.listen();
    }

    /// The instance before this one has ended.
    fn end_lock(&mut self) {
        let is_over =
            |(_, end): &(fs::File, Option<Instant>)| end.is_some_and(|end| end < Instant::now());
        if self.lock.as_ref().is_some_and(is_over) {
            self.free_lock();
        }
    }

    /// Waits for something that need not come.
    fn wait_for(&mut self, mut is_over: impl FnMut(&mut Library) -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            self.desk.library.poll();
            self.end_lock();
            if is_over(&mut self.desk.library) {
                self.listen();
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.listen();
        false
    }

    /// Reads what the app tells.
    fn listen(&mut self) {
        self.learn();
        let library = &self.desk.library;
        let mut lines: Vec<String> = library.errors().to_vec();
        lines.extend(library.missing_ratings().iter().cloned());
        lines.extend(library.notice().map(str::to_owned));
        let lost = library.unsaved().into_iter();
        let lost = lost.filter(|lost| lost.reason.is_some());
        lines.extend(lost.map(|lost| crate::unsaved::line(&lost)));
        for line in lines {
            if !self.told.contains(&line) {
                writeln!(self.told, "{line}").unwrap();
            }
        }
    }

    /// Notes which photo each in the list is, as long as nothing is moved.
    fn learn(&mut self) {
        let library = &self.desk.library;
        if library.is_working_on_files() || !library.files.is_repair_over() {
            return;
        }
        for photo in library.photos() {
            let is_it = fs::metadata(&photo.primary)
                .is_ok_and(|now| now.modified().unwrap() == photo.modified);
            if let Some(name) = made_as(&photo.primary).filter(|_| is_it) {
                self.names.insert(photo.id, name);
            }
        }
    }

    /// The user changes ratings with `change`, and sees that. What `rated` has is given
    /// even if that shows nothing new: what it had before may not be known yet. After
    /// another app has given it something that the app does not show, it can be either.
    fn user<T>(&mut self, rated: Option<PhotoId>, change: impl FnOnce(&mut Library) -> T) -> T {
        let shown = |library: &Library| -> HashMap<PhotoId, Option<String>> {
            let label = |photo: &Photo| match &photo.xmp.label {
                Some(Label::Other(name)) => Some(name.clone()),
                _ => None,
            };
            let photos = library.photos().iter();
            photos.map(|photo| (photo.id, label(photo))).collect()
        };
        let before = shown(&self.desk.library);
        let result = change(&mut self.desk.library);
        let after = shown(&self.desk.library);
        for (id, before) in before {
            let is_given = |after: &&Option<String>| **after != before || rated == Some(id);
            let Some(after) = after.get(&id).filter(is_given) else {
                continue;
            };
            let Some(name) = self.names.get(&id) else {
                continue;
            };
            write!(self.log, "\n  {name}: {after:?}").unwrap();
            let given = self.given.get_mut(name).unwrap();
            // A key changes what the user sees. What the app shows already gives
            // nothing, and the label of the other app is shown after the next look.
            // But the app saves it if it has not read the sidecar yet. Both are right.
            if given.is_from_outside && *after == before {
                given.labels.push(after.clone());
                given.is_vague = true;
                continue;
            }
            given.is_from_outside = false;
            if std::mem::take(&mut given.can_be_cleared) {
                given.labels.push(None);
            }
            if rated.is_none() && after.is_none() && given.labels.len() > 1 {
                // What undo has brought back is not read yet, and can be what was there.
                given
                    .labels
                    .push(given.labels[given.labels.len() - 2].clone());
                given.can_be_cleared = true;
            } else {
                given.labels.push(after.clone());
            }
            given.is_vague = false;
        }
        result
    }

    fn listed(&self) -> Vec<PhotoId> {
        let photos = self.desk.library.photos().iter().map(|photo| photo.id);
        photos.filter(|id| self.names.contains_key(id)).collect()
    }

    fn rate(&mut self) {
        let all = self.listed();
        let mut some = self.dice.some(&all);
        if self.is_rarely_rated {
            some.truncate(1);
        }
        for id in some {
            let label = if self.dice.is_one_in(6) {
                None
            } else {
                self.last_label += 1;
                Some(Label::Other(format!("L{}x", self.last_label)))
            };
            self.log("rate");
            let change = Change {
                rating: None,
                label: Some(label),
            };
            self.user(Some(id), |library| library.mark(&[id], change));
        }
    }

    /// New names for photos of the list: one further, in a ring, or others.
    fn new_names(&mut self) -> BTreeMap<PhotoId, String> {
        let photos = self.desk.library.photos().iter();
        let stem = |photo: &Photo| {
            photo
                .primary
                .file_stem()
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned()
        };
        let all: Vec<_> = photos.map(|photo| (photo.id, stem(photo))).collect();
        let some = self.dice.some(&all);
        let (ids, mut names): (Vec<_>, Vec<_>) = some.into_iter().unzip();
        match self.dice.below(3) {
            0 => names.rotate_left(1),
            1 => {
                names.remove(0);
                let mut letters = ('a'..='z').map(String::from);
                let is_free = |name: &String| all.iter().all(|(_, other)| other != name);
                names.push(letters.find(is_free).unwrap());
            }
            _ => names.reverse(),
        }
        ids.into_iter().zip(names).collect()
    }

    /// Begins work on files, and lets it wait somewhere, where the user goes on rating
    /// or the app is cut off.
    fn work(&mut self) {
        let kind = self.dice.below(5);
        self.work_of(kind, false);
    }

    /// If `is_rated`, it waits soon, and the user rates meanwhile.
    fn work_of(&mut self, kind: usize, is_rated: bool) {
        let ids = self.listed();
        if ids.is_empty() {
            return;
        }
        let transfer = |to: PathBuf| Order::Transfer { to, how: How::Move };
        let mut some = self.dice.some(&ids);
        if kind == 2 {
            // The stand-in for the Trash keeps no two of one name apart.
            let there: Vec<_> = files_in(&self.desk.path(".Trash"))
                .iter()
                .filter_map(|file| Some(file.file_stem()?.to_owned()))
                .collect();
            let photos = self.desk.library.photos().iter();
            let is_twice = |photo: &&Photo| {
                let name = photo.primary.file_stem().unwrap();
                there.iter().any(|other| other == name)
            };
            let twice: Vec<_> = photos.filter(is_twice).map(|photo| photo.id).collect();
            some.retain(|id| !twice.contains(id));
            if some.is_empty() {
                return;
            }
        }
        let (ids, order) = match kind {
            0 | 1 => {
                let names = self.new_names();
                (
                    names.keys().copied().collect(),
                    Order::Rename(names.into_iter().collect()),
                )
            }
            2 => (some, Order::Trash),
            3 if self.desk.path(OTHER).exists() => (some, transfer(self.desk.path(OTHER))),
            _ => {
                let to = if self.open == "out" { self.home } else { "out" };
                (some, transfer(self.desk.path(to)))
            }
        };
        self.log(&format!("{order:?} of {ids:?}"));
        if let Err(problem) = self.desk.library.prepare_files(&ids, order, OnClash::Skip) {
            return self.log(&problem);
        }
        let mut found = None;
        self.wait_for(|library| {
            found = library.take_prepared();
            found.is_some()
        });
        let Some(prepared) = found.filter(|found| found.problem.is_none()) else {
            return self.log("no plan");
        };
        let steps = self.dice.below(if is_rated { 3 } else { 16 });
        let stop = self.pause_after(steps);
        self.desk.library.run_files(prepared.plan);
        let is_waiting =
            |library: &mut Library| stop.is_reached() || !library.is_working_on_files();
        if is_rated && self.wait_for(is_waiting) && stop.is_reached() {
            self.rate();
        }
        self.go_on(&stop);
    }

    fn pause_after(&mut self, steps: usize) -> Stop {
        let stop = self.pause.set(steps);
        self.desk.stops.push(stop.clone());
        stop
    }

    fn go_on(&mut self, stop: &Stop) {
        self.wait_for(|library| {
            stop.is_reached() || !library.is_working_on_files() && library.files.is_repair_over()
        });
        let is_reached = stop.is_reached();
        *self.pause.0.lock().unwrap() = None;
        self.log(&format!("waits: {is_reached}"));
        let is_repair = !self.desk.library.is_working_on_files();
        if self.dice.is_one_in(2) && !(self.is_rarely_rated && is_repair) {
            self.rate();
            let time = self.dice.below(20) as u64;
            self.wait(time);
        }
        if is_reached && self.dice.is_one_in(2) {
            return self.cut_off();
        }
        stop.open();
        self.wait_for(|library| !library.is_working_on_files());
        self.log("done");
    }

    /// Takes back or repeats what was done last, whatever it was.
    fn step_back(&mut self) {
        let steps = self.dice.below(16);
        let stop = self.pause_after(steps);
        let is_undo = !self.dice.is_one_in(3);
        self.log(if is_undo { "undo" } else { "redo" });
        self.user(None, |library| match is_undo {
            true => library.undo(),
            false => library.redo(),
        });
        self.go_on(&stop);
    }

    fn name_folder(&mut self) {
        let (from, to) = match self.home {
            "in" => ("in", "Web"),
            _ => ("Web", "in"),
        };
        let folder = self.desk.path(from);
        let order = Order::NameFolder {
            folder: folder.clone(),
            name: to.to_owned(),
        };
        if self.desk.library.prepare_folder(order).is_err() {
            return;
        }
        let mut found = None;
        self.wait_for(|library| {
            found = library.take_prepared_folder();
            found.is_some()
        });
        // As the window does it.
        let is_quiet = self.wait_for(|library| !library.is_saving_in(&folder));
        let Some(prepared) = found.filter(|found| found.problem.is_none() && is_quiet) else {
            return;
        };
        self.desk.library.run_files(prepared.plan);
        self.wait_for(|library| !library.is_working_on_files());
        for change in self.desk.library.take_folder_changes() {
            self.desk.library.follow_folder(&change);
        }
        if self.desk.path(to).exists() {
            self.log(&format!("{from} is called {to}"));
            self.home = to;
            if self.open == from {
                self.open = to.to_owned();
                self.open_folder();
            }
        }
    }

    fn plug(&mut self, is_in: bool) {
        let (here, away) = (self.desk.path(OTHER), self.desk.path(UNPLUGGED));
        let (from, to) = if is_in { (away, here) } else { (here, away) };
        if from.exists() {
            self.log(if is_in { "drive back" } else { "drive away" });
            fs::rename(from, to).unwrap();
            self.desk.library.refocused();
            self.open_folder();
        }
    }

    /// Ends the app as the user does it.
    fn close(&mut self) {
        self.free_lock();
        self.desk.stops.iter().for_each(Stop::open);
        let library = &mut self.desk.library;
        library.shutdown();
        let mut lines = library.told_at_end().to_vec();
        lines.extend(library.unsaved().iter().map(crate::unsaved::line));
        for line in lines {
            writeln!(self.told, "{line}").unwrap();
        }
        self.listen();
        self.desk.library.unsaved_are_noted();
        for given in self.given.values_mut().filter(|given| !given.is_vague) {
            given.floor = given.labels.len() - 1;
        }
        self.log(&format!("closed, files: {}", self.files()));
    }

    /// The app is killed. What is on the disk now is there again at the next start,
    /// whatever the old app does to come to its end.
    fn cut_off(&mut self) {
        self.free_lock();
        self.open_trash();
        let root = self.desk.folder.path().to_owned();
        let kept = tempfile::tempdir().unwrap();
        // First the notes: what was saved since is in them too, as in a real one.
        for entry in fs::read_dir(&root).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if path.is_file() && !name.ends_with(".lock") && !name.starts_with(".tmp") {
                let _ = fs::copy(&path, kept.path().join(name));
            }
        }
        for entry in fs::read_dir(&root).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                let to = kept.path().join(path.file_name().unwrap());
                fs::create_dir(&to).unwrap();
                for file in files_in(&path) {
                    let _ = fs::hard_link(&file, to.join(file.file_name().unwrap()));
                }
            }
        }
        let mut there = fs::read_to_string(kept.path().join(NOTE)).unwrap_or_default();
        for file in files_in(kept.path()) {
            if file.extension().is_some_and(|kind| kind == "xmp") {
                there += &label_in(&file).unwrap_or_default();
            }
        }
        self.listen();
        let note = fs::read_to_string(kept.path().join(NOTE)).unwrap_or_default();
        let note: Vec<&str> = note
            .lines()
            .filter(|l| l.contains(".cr3") || l.contains("other\""))
            .map(|l| l.rsplit('/').next().unwrap().trim())
            .collect();
        self.log(&format!("cut off, files: {}\nnote: {note:?}", self.files()));
        for given in self.given.values_mut() {
            let mut all = given.labels.iter();
            let is_there =
                |label: &Option<String>| label.as_ref().is_some_and(|l| there.contains(l));
            match all.rposition(is_there) {
                Some(last) if last >= given.floor => {
                    given.floor = last;
                    given.can_be_cleared |= last + 1 < given.labels.len();
                    given.labels.truncate(last + 1);
                }
                _ => given.is_vague = true,
            }
        }
        self.desk.stops.iter().for_each(Stop::open);
        self.desk.library.shutdown();
        self.desk.library.unsaved_are_noted();
        for entry in fs::read_dir(&root).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => fs::remove_dir_all(path).unwrap(),
                false => fs::remove_file(path).unwrap(),
            }
        }
        for entry in fs::read_dir(kept.path()).unwrap() {
            let path = entry.unwrap().path();
            fs::rename(&path, root.join(path.file_name().unwrap())).unwrap();
        }
        let steps = self.dice.below(40);
        let stop = self.pause_after(steps);
        self.start();
        self.go_on(&stop);
        // What was left waits for the search, and the names change meanwhile.
        while self.held.is_some() && !self.dice.is_one_in(3) {
            self.work_of(0, false);
        }
        // Or a place where it can be is not to be looked at any more.
        if self.held.is_some() && self.is_wrong(3) {
            match self.is_wrong(2) {
                true => self.work_of(2, false),
                false => self.plug(false),
            }
        }
        self.write_as_other_app(2);
        if self.dice.is_one_in(2) {
            self.find();
        }
    }

    /// The search for what was left gives its answers.
    fn find(&mut self) {
        if let Some(stop) = self.held.take() {
            self.log("found");
            stop.open();
        }
    }

    fn step(&mut self) {
        self.change_faults();
        self.write_as_other_app(3);
        match self.dice.below(16) {
            0..=3 if self.is_rarely_rated => self.work_of(0, false),
            0..=3 => self.rate(),
            4..=8 => self.work(),
            9 | 10 => self.step_back(),
            11 => self.name_folder(),
            12 => {
                let is_in = self.desk.path(UNPLUGGED).exists();
                self.plug(is_in);
            }
            13 => {
                let all = [self.home, "out", OTHER];
                self.open = all[self.dice.below(3)].to_owned();
                self.log(&format!("open {}", self.open));
                self.open_folder();
            }
            14 => self.find(),
            _ => {
                self.close();
                self.start();
            }
        }
        let time = [0, 0, 5, 60][self.dice.below(4)];
        self.wait(time);
    }

    /// Everything is there again, and the app is started once more.
    fn end(mut self) {
        self.close();
        self.plug(true);
        self.desk.library.shutdown();
        self.faults = None;
        self.open_trash();
        let _ = fs::remove_file(self.desk.path(FULL));
        self.start();
        self.desk.stops.iter().for_each(Stop::open);
        for folder in [self.home, "out", OTHER] {
            self.open = folder.to_owned();
            self.open_folder();
        }
        let note = self.desk.path(NOTE);
        let is_right =
            |library: &mut Library| library.leftover().is_none() && library.files.is_repair_over();
        if !self.wait_for(is_right) {
            // What was cut off on the way to the Trash is for the user to put right.
            self.log("dismiss the leftover");
            self.desk.library.forget_leftover();
        }
        let is_over = self.wait_for(|library| {
            is_right(library) && library.pending_saves() == 0 && !note.exists()
        });
        let left = self.desk.library.leftover().map(<[String]>::to_vec);
        assert!(
            is_over,
            "{left:?}\n{}\n{}",
            fs::read_to_string(&note).unwrap_or_default(),
            self.report()
        );
        self.close();
        self.check();
    }

    fn report(&self) -> String {
        format!(
            "{}\n--- told:\n{}\n--- files:\n{}",
            self.log,
            self.told,
            self.files()
        )
    }

    /// Where the photos and labels are.
    fn files(&self) -> String {
        let root = self.desk.folder.path();
        let mut files = files_in(root);
        files.sort();
        let about = |file: &PathBuf| {
            let what = made_as(file).or_else(|| label_in(file))?;
            Some(format!(
                "{}: {what}; ",
                file.strip_prefix(root).unwrap().display()
            ))
        };
        files.iter().filter_map(about).collect()
    }

    fn check(&self) {
        let folders = [self.home, "out", OTHER, ".Trash"].map(|name| self.desk.path(name));
        let folders = folders.iter().filter(|folder| folder.exists());
        let photos: Vec<Photo> = folders
            .flat_map(|folder| culler_core::scan(folder, false).unwrap())
            .collect();
        for (name, given) in &self.given {
            let is_it = |photo: &&Photo| made_as(&photo.primary).as_ref() == Some(name);
            let found: Vec<_> = photos.iter().filter(is_it).collect();
            assert_eq!(found.len(), 1, "{name}: {found:?}\n{}", self.report());
            let label = label_in(&found[0].sidecar.path);
            let why = || {
                format!(
                    "{name} has {label:?} of {:?}\n{}",
                    given.labels,
                    self.report()
                )
            };
            let is_own = label.is_none() || given.labels.contains(&label);
            assert!(is_own, "another photo's: {}", why());
            let last = &given.labels[given.floor..];
            // Such as a sidecar whose photo is in the Trash.
            let is_by_hand = files_in(self.desk.folder.path()).iter().any(|file| {
                let is_it = file.extension().is_some_and(|kind| kind == "xmp");
                let place = format!("is at {}", file.display());
                is_it && last.contains(&label_in(file)) && self.told.contains(&place)
            });
            let is_told = is_by_hand
                || last.iter().any(|label| match label {
                    Some(label) => self.told.contains(label),
                    None => self.told.contains("no label"),
                });
            let is_right = last.contains(&label) || given.can_be_cleared && label.is_none();
            assert!(is_right || is_told, "lost or too old: {}", why());
        }
    }
}

/// The name that a photo was made with.
fn made_as(path: &Path) -> Option<String> {
    let content = fs::read_to_string(path).ok()?;
    let name = content.strip_prefix("photo ")?.strip_suffix(".cr3")?;
    Some(name.to_owned())
}

fn run(seed: u64) {
    let mut burst = Burst::new(seed);
    for _ in 0..12 {
        burst.step();
    }
    burst.end();
}

#[test]
fn whatever_happens_to_a_burst_each_photo_keeps_its_own_ratings() {
    // The later ones have found a rating for the photo next to it, and answers of a search
    // that were used after the photos had swapped their names.
    // From 1000 on: a rating given on the way to the Trash was lost when the note could not
    // be written (1006, 1247) or was read late (1104, 1247). With 1837, one waited for good,
    // as a place in the Trash was noted that its photo never had. With 3250, a note that
    // was outdated when it was read stayed for the next start. With 100245, a label of a
    // run that was cut off replaced one that another app had given since. With 100128, a
    // repair moved a photo away from a sidecar that another app had written for it.
    for seed in [
        0, 1, 2, 23, 104, 137, 152, 207, 744, 1006, 1104, 1247, 1837, 3250, 100_128, 100_245,
    ] {
        run(seed);
    }
}

/// `CULLER_SEEDS` has the first seed and the one after the last, such as `100..200`.
#[test]
#[ignore = "takes as long as you like"]
fn whatever_happens_to_many_bursts_each_photo_keeps_its_own_ratings() {
    let seeds = std::env::var("CULLER_SEEDS").unwrap_or_else(|_| "0..100".to_owned());
    let (first, end) = seeds.split_once("..").unwrap();
    let mut failed = Vec::new();
    for seed in first.parse().unwrap()..end.parse().unwrap() {
        if std::panic::catch_unwind(|| run(seed)).is_err() {
            failed.push(seed);
        }
    }
    assert_eq!(failed, [0_u64; 0]);
}
