//! Handing photos to other apps and to the Finder: what the menu of a photo
//! offers, and what happens once an app is chosen.
//!
//! Everything that asks the system or a drive is on a thread of its own, since
//! either may take long. That includes looking whether a file is still there.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use culler_core::PhotoId;
use eframe::egui;

use super::shortcuts::is_typing;
use super::{CullerApp, Mode, Said};
use crate::command::Command;
use crate::library::{Library, Places};
use crate::platform;
pub use crate::platform::App;
use crate::quit::Quit;
use crate::tree::{Chosen, Wake, name};
use crate::ui::status::plural;

/// More photos than this are opened only after a question.
const MANY: usize = 20;
/// How many apps are remembered as used.
const RECENT: usize = 5;
/// How long ratings may take to get to the drive before the photos are handed
/// over all the same.
const PATIENCE: Duration = Duration::from_secs(2);
/// How long the app does not quit for photos on their way: until macOS is asked,
/// which only a drive can hold up, and then until it answers, which it may never
/// do.
const LIMITS: (Duration, Duration) = (Duration::from_secs(10), Duration::from_secs(2));
/// How long the list of apps waits to know which of those used last are gone.
const CHECK_TIME: Duration = Duration::from_millis(300);
/// How many problems are shown at most. The oldest goes first.
const PROBLEMS: usize = 5;

/// Gets what went wrong, if anything did, on any thread. It may never be called.
pub type Done = Box<dyn Fn(Option<String>) + Send>;

type FindApps = dyn Fn(&[PathBuf]) -> Vec<App> + Send + Sync;
/// To be asked right before the system is, once nothing is left that can take
/// long. If the answer is no, it is too late, and the system must not be asked.
pub type MayAsk<'a> = &'a dyn Fn() -> bool;

type OpenFiles = dyn Fn(&Path, &[PathBuf], MayAsk, Done) + Send + Sync;
type ShowFiles = dyn Fn(&[PathBuf], MayAsk) + Send + Sync;
type AskFile = dyn Fn(&Path) -> bool + Send + Sync;

/// What the system does with other apps. Tests have their own.
#[derive(Clone)]
pub struct OtherApps {
    /// The apps that open all of the files, the default one of the first file
    /// first. May take long.
    pub apps_for: Arc<FindApps>,
    /// Opens the files in the app, as one request. Returns once the system was
    /// asked, which can take long.
    pub open: Arc<OpenFiles>,
    /// Shows the files in the Finder. Returns once it was asked, which can take
    /// long.
    pub show: Arc<ShowFiles>,
    /// Lets the user choose an app. Returns at once.
    pub choose: Arc<dyn Fn(Chosen) + Send + Sync>,
    /// Whether a file or app is no longer there. Takes long if its drive does.
    pub is_gone: Arc<AskFile>,
}

pub fn system() -> OtherApps {
    OtherApps {
        apps_for: Arc::new(platform::apps_for),
        open: Arc::new(platform::open_in),
        show: Arc::new(platform::show_in_finder),
        choose: Arc::new(platform::choose_app),
        is_gone: Arc::new(is_gone),
    }
}

/// Kinds of files, told apart by their extension in lower case.
type Kind = String;

/// What other threads have found out.
enum News {
    Apps(Kind, Vec<App>),
    /// Whether this app is no longer there.
    Checked {
        app: PathBuf,
        is_gone: bool,
    },
    /// The user has chosen an app, or none, for the files with this number.
    Chosen(usize, Option<PathBuf>),
    Problem(String),
    /// The system was asked to open these photos.
    Asked(Number),
    /// It has answered, or there was nothing to ask.
    Answered(Number),
}

/// Tells apart what is under way.
type Number = usize;

/// Photos that are being handed over.
struct Flight {
    /// When the app no longer waits for this to quit, or to move the files.
    until: Instant,
    files: Arc<[PathBuf]>,
    turn: Turn,
    /// `until` is about the answer of the system by now.
    is_asked: bool,
}

impl Flight {
    /// Whether the app still waits for this. If not, the system will not be asked
    /// any more, as the paths can be those of other photos from now on.
    fn counts(&mut self, now: Instant) -> bool {
        if self.until <= now && !self.is_asked && !self.turn.take() {
            // It was asked just now, or is about to be.
            self.ask(now);
        }
        self.until > now
    }

    fn ask(&mut self, now: Instant) {
        self.is_asked = true;
        self.until = now + LIMITS.1;
    }
}

/// Whoever takes it first says what happens: the thread, that the system is asked,
/// or the window, that it is too late for that.
#[derive(Clone, Default)]
struct Turn(Arc<AtomicBool>);

impl Turn {
    /// Whether nobody was first.
    fn take(&self) -> bool {
        !self.0.swap(true, Ordering::SeqCst)
    }

    /// For the thread: whether to ask the system. If not, says `late`.
    fn ask(&self, late: &str, tell: impl Fn(News)) -> bool {
        let may_ask = self.take();
        if !may_ask {
            tell(News::Problem(late.to_owned()));
        }
        may_ask
    }
}

/// Files on their way to an app, or to the Finder if there is none.
struct HandOver {
    app: Option<PathBuf>,
    files: Vec<PathBuf>,
    since: Instant,
}

/// Whether so many files are meant to be opened.
pub(crate) struct Question {
    app: PathBuf,
    files: Vec<PathBuf>,
    /// It was drawn, so the keys pressed since then can be meant for it.
    pub is_seen: bool,
}

impl Question {
    pub fn text(&self) -> String {
        let photos = plural(self.files.len(), "photo");
        format!("Open {photos} in {}?", app_name(&self.app))
    }
}

/// The menu of photos that is open.
#[derive(Default)]
pub(crate) struct PhotoMenu {
    /// Those that were highlighted, or the one clicked, when it was opened.
    pub photos: Vec<PhotoId>,
    /// There were none, so it is for what needs no selection.
    pub is_without: bool,
    /// Stays as it is while the menu is open, so that no other app gets under the
    /// pointer. `None` until the apps are known.
    pub apps: Option<Apps>,
    /// The apps were not known yet when it was opened.
    pub has_waited: bool,
}

/// The apps that are offered.
#[derive(Clone, Default)]
pub(crate) struct Apps {
    /// The one that a double click in the Finder opens the first photo in.
    pub default: Option<App>,
    pub recent: Vec<App>,
    pub others: Vec<App>,
}

pub(crate) struct OpenIn {
    system: OtherApps,
    /// What opens each kind of photo, as far as that was asked.
    known: HashMap<Kind, Vec<App>>,
    pub menu: PhotoMenu,
    waiting: Vec<HandOver>,
    pub question: Option<Question>,
    /// What went wrong, until the user has closed it: it often comes while the
    /// other app is in front.
    pub problems: Vec<String>,
    /// The files for which the user is choosing an app.
    choosing: HashMap<usize, Vec<PathBuf>>,
    flights: HashMap<Number, Flight>,
    /// The last number of a flight or a choice.
    last_number: usize,
    /// The app quits because the user logs out or shuts the Mac down.
    is_logout: bool,
    /// A problem came while the app was quitting.
    is_unread: bool,
    /// Apps of which it is not known yet whether they are gone.
    checking: HashSet<PathBuf>,
    sender: Sender<News>,
    news: Receiver<News>,
    wake: Wake,
}

impl OpenIn {
    /// `wake` is called, from any thread, when there is news.
    pub fn new(system: OtherApps, wake: Wake) -> Self {
        let (sender, news) = unbounded();
        Self {
            system,
            known: HashMap::new(),
            menu: PhotoMenu::default(),
            waiting: Vec::new(),
            question: None,
            problems: Vec::new(),
            choosing: HashMap::new(),
            flights: HashMap::new(),
            last_number: 0,
            is_logout: false,
            is_unread: false,
            checking: HashSet::new(),
            sender,
            news,
            wake,
        }
    }

    /// Tells the window something, from any thread.
    fn teller(&self) -> impl Fn(News) + Send + Clone + 'static {
        let (sender, wake) = (self.sender.clone(), Arc::clone(&self.wake));
        move |news| {
            let _ = sender.send(news);
            wake();
        }
    }

    /// Finds out which apps open these kinds of files, and which of those used last
    /// are gone. Also if that is known: apps come and go.
    fn look_for_apps(&mut self, samples: BTreeMap<Kind, PathBuf>, recent: &[PathBuf]) {
        let start = Instant::now();
        let (checked, checks) = bounded::<()>(RECENT);
        for app in recent {
            // Each on its own, and only once: its drive may never answer.
            if self.checking.insert(app.clone()) {
                let checked = checked.clone();
                self.check(app.clone(), move || drop(checked));
            }
        }
        drop(checked);
        let (apps_for, tell) = (Arc::clone(&self.system.apps_for), self.teller());
        thread::spawn(move || {
            let samples = samples.into_iter();
            let lists = samples.map(|(kind, sample)| (kind, apps_for(&[sample])));
            let lists: Vec<_> = lists.collect();
            // Nothing is ever sent. This ends when the last check does.
            let _ = checks.recv_deadline(start + CHECK_TIME);
            for (kind, apps) in lists {
                tell(News::Apps(kind, apps));
            }
        });
    }

    /// Finds out whether an app is gone. Does `then` after it has told that.
    fn check(&self, app: PathBuf, then: impl FnOnce() + Send + 'static) {
        let (is_gone, tell) = (Arc::clone(&self.system.is_gone), self.teller());
        thread::spawn(move || {
            let is_gone = is_gone(&app);
            tell(News::Checked { app, is_gone });
            then();
        });
    }

    /// The apps that open files of all these kinds. `None` if that is not known of
    /// each yet.
    fn apps_for(&self, kinds: &[Kind], recent: &[PathBuf]) -> Option<Apps> {
        let lists: Option<Vec<_>> = kinds.iter().map(|kind| self.known.get(kind)).collect();
        let lists = lists?;
        let (first, rest) = lists.split_first()?;
        let opens_all = |app: &&App| rest.iter().all(|list| list.contains(app));
        let default = first.first().filter(opens_all).cloned();
        let mut others: Vec<_> = first.iter().filter(opens_all).cloned().collect();
        let is_default = |path: &Path| default.as_ref().is_some_and(|app| app.path == path);
        let recent: Vec<_> = (recent.iter())
            .filter(|path| !is_default(path))
            .map(|path| App {
                name: app_name(path),
                path: path.clone(),
            })
            .collect();
        others.retain(|app| {
            !is_default(&app.path) && recent.iter().all(|other| other.path != app.path)
        });
        others.sort_by_cached_key(|app| app.name.to_lowercase());
        Some(Apps {
            default,
            recent,
            others,
        })
    }

    /// Follows photos that were moved, so that nothing goes by an old path: that can
    /// be the one of another photo by now. Returns what there is to say.
    fn follow(&mut self, lots: &[Places]) -> Vec<String> {
        if lots.is_empty() {
            return Vec::new();
        }
        let question = self.question.iter_mut().map(|question| &mut question.files);
        let waiting = self.waiting.iter_mut().map(|order| &mut order.files);
        let all = question.chain(waiting).chain(self.choosing.values_mut());
        let mut problems = Vec::new();
        for files in all {
            let count = files.len();
            for places in lots {
                files.retain_mut(|file| match places.get(file) {
                    Some(Some(to)) => {
                        file.clone_from(to);
                        true
                    }
                    Some(None) => false,
                    None => true,
                });
            }
            problems.extend(left_out(count - files.len(), files.len()));
        }
        self.waiting.retain(|order| !order.files.is_empty());
        self.question.take_if(|question| question.files.is_empty());
        problems
    }

    /// Hands the files over once they are where they are to stay and their ratings
    /// are on disk, so that the other app reads those too. Returns how long to wait
    /// for the next look, and whether some went before their ratings. While the app
    /// quits, none do.
    fn hand_over(&mut self, library: &Library, is_quitting: bool) -> (Option<Duration>, bool) {
        let mut next: Option<Duration> = None;
        let mut is_late = false;
        for mut order in std::mem::take(&mut self.waiting) {
            if order.files.iter().any(|file| library.is_to_move(file)) {
                // Their ratings are not saved before that either.
                order.since = Instant::now();
                self.waiting.push(order);
                continue;
            }
            let is_saving =
                order.app.is_some() && order.files.iter().any(|file| library.is_saving(file));
            let left = PATIENCE.checked_sub(order.since.elapsed());
            match left.filter(|_| is_saving) {
                Some(left) => {
                    next = Some(next.map_or(left, |next| next.min(left)));
                    self.waiting.push(order);
                }
                None if is_saving && is_quitting => self.waiting.push(order),
                None => {
                    is_late |= is_saving;
                    self.send(order);
                }
            }
        }
        (next, is_late)
    }

    fn new_number(&mut self) -> usize {
        self.last_number += 1;
        self.last_number
    }

    fn send(&mut self, order: HandOver) {
        let number = self.new_number();
        let HandOver { app, files, .. } = order;
        let turn = Turn::default();
        let flight = Flight {
            until: Instant::now() + LIMITS.0,
            files: files.as_slice().into(),
            turn: turn.clone(),
            is_asked: false,
        };
        self.flights.insert(number, flight);
        match app {
            Some(app) => self.open(app, files, number, turn),
            None => self.show(files, number, turn),
        }
    }

    fn open(&self, app: PathBuf, files: Vec<PathBuf>, flight: Number, turn: Turn) {
        let (open, is_gone) = (
            Arc::clone(&self.system.open),
            Arc::clone(&self.system.is_gone),
        );
        let tell = self.teller();
        thread::spawn(move || {
            let late = too_late(files.len(), "opened");
            let Some(files) = remaining(files, &*is_gone, &turn, &late, &tell) else {
                return tell(News::Answered(flight));
            };
            let what = if files.len() == 1 { "photo" } else { "photos" };
            let what = format!("{} could not open the {what}.", app_name(&app));
            let opened = app.clone();
            let tell_later = tell.clone();
            // Nothing may wait long for this: macOS does not always answer.
            let done = move |problem: Option<String>| {
                if let Some(problem) = problem {
                    tell_later(News::Problem(format!("{what} {problem}")));
                    tell_later(News::Answered(flight));
                    let is_gone = is_gone(&app);
                    let app = app.clone();
                    tell_later(News::Checked { app, is_gone });
                } else {
                    tell_later(News::Answered(flight));
                }
            };
            open(&opened, &files, &|| turn.ask(&late, &tell), Box::new(done));
            tell(News::Asked(flight));
        });
    }

    fn show(&self, files: Vec<PathBuf>, flight: Number, turn: Turn) {
        let (show, is_gone) = (
            Arc::clone(&self.system.show),
            Arc::clone(&self.system.is_gone),
        );
        let tell = self.teller();
        thread::spawn(move || {
            let late = too_late(files.len(), "shown");
            if let Some(files) = remaining(files, &*is_gone, &turn, &late, &tell) {
                show(&files, &|| turn.ask(&late, &tell));
            }
            tell(News::Answered(flight));
        });
    }

    /// Shows those of `files` that are there in the Finder.
    pub fn show_any(&self, files: Vec<PathBuf>) {
        let (show, is_gone) = (
            Arc::clone(&self.system.show),
            Arc::clone(&self.system.is_gone),
        );
        let tell = self.teller();
        thread::spawn(move || {
            let files: Vec<_> = files.into_iter().filter(|file| !is_gone(file)).collect();
            if files.is_empty() {
                let text = "These photos cannot be found now. Maybe their drive is disconnected.";
                tell(News::Problem(text.into()));
            } else {
                // Nothing waits for this, so it is never too late.
                show(&files, &|| true);
            }
        });
    }

    fn add_problem(&mut self, text: String) {
        self.problems.retain(|other| *other != text);
        self.problems.push(text);
        let too_many = self.problems.len().saturating_sub(PROBLEMS);
        self.problems.drain(..too_many);
    }

    /// Whether the app must not close by itself, as there is a problem that perhaps
    /// nobody has read yet.
    pub fn has_unread(&self) -> bool {
        self.is_unread && !self.is_logout
    }

    /// How many requests the app must not quit before.
    pub fn on_their_way(&self) -> usize {
        self.waiting.len() + self.flights.len()
    }
}

/// Those of `files` that are still there. `None` if there are none, or if it took
/// too long to find out. Says how many are not, or that it is too `late`.
fn remaining(
    files: Vec<PathBuf>,
    is_gone: &AskFile,
    turn: &Turn,
    late: &str,
    tell: impl Fn(News),
) -> Option<Vec<PathBuf>> {
    let count = files.len();
    let files: Vec<_> = files.into_iter().filter(|file| !is_gone(file)).collect();
    // A photo that is not at its old path by now may only have been renamed.
    if turn.0.load(Ordering::SeqCst) {
        tell(News::Problem(late.to_owned()));
        return None;
    }
    if let Some(text) = left_out(count - files.len(), files.len()) {
        tell(News::Problem(text));
    }
    (!files.is_empty()).then_some(files)
}

/// What to say when so many photos were not `done` because of their drive.
fn too_late(count: usize, done: &str) -> String {
    match count {
        1 => format!("The photo was not {done} because its drive took too long to answer."),
        _ => format!("The photos were not {done} because their drive took too long to answer."),
    }
}

/// What to say when so many photos are gone, and so many are not.
fn left_out(gone: usize, left: usize) -> Option<String> {
    match (gone, left) {
        (0, _) => None,
        (1, 0) => Some("The photo is no longer there.".to_owned()),
        (_, 0) => Some("The photos are no longer there.".to_owned()),
        (1, _) => Some("1 photo was left out because it is no longer there.".to_owned()),
        (_, _) => {
            let gone = plural(gone, "photo");
            Some(format!(
                "{gone} were left out because they are no longer there."
            ))
        }
    }
}

/// Reads the disk. A drive that does not answer does not make a file gone.
pub fn is_gone(file: &Path) -> bool {
    let answer = file.symlink_metadata();
    answer.is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

fn app_name(app: &Path) -> String {
    let name = name(app);
    name.strip_suffix(".app").unwrap_or(&name).to_owned()
}

fn kind(file: &Path) -> Kind {
    let extension = file.extension().unwrap_or_default();
    extension.to_string_lossy().to_lowercase()
}

impl CullerApp {
    /// The photos that a menu is about if it does not belong to one of them.
    pub(crate) fn photos_for_menu(&self) -> Vec<PhotoId> {
        match self.mode {
            Mode::Compare => self.compared_or_targets(),
            Mode::Grid | Mode::Loupe => self.targets(),
        }
    }

    /// To be called when a menu about `photos` opens.
    pub(crate) fn begin_photo_menu(&mut self, photos: Vec<PhotoId>) {
        self.open_in.menu = PhotoMenu {
            is_without: photos.is_empty(),
            photos,
            ..PhotoMenu::default()
        };
        if self.open_in.menu.is_without {
            return;
        }
        let mut samples = BTreeMap::new();
        for file in self.files_in_menu() {
            samples.entry(kind(&file)).or_insert(file);
        }
        self.open_in
            .look_for_apps(samples, &self.settings.recent_apps);
        self.update_photo_menu();
        self.open_in.menu.has_waited = self.open_in.menu.apps.is_none();
    }

    /// Leaves out photos that are gone, and takes in the apps once they are known.
    pub(crate) fn update_photo_menu(&mut self) {
        let mut photos = std::mem::take(&mut self.open_in.menu.photos);
        photos.retain(|&id| self.photo(id).is_some());
        self.open_in.menu.photos = photos;
        if self.open_in.menu.apps.is_none() {
            let mut kinds: Vec<Kind> = Vec::new();
            for kind in self.files_in_menu().iter().map(|file| kind(file)) {
                if !kinds.contains(&kind) {
                    kinds.push(kind);
                }
            }
            let recent = &self.settings.recent_apps;
            self.open_in.menu.apps = self.open_in.apps_for(&kinds, recent);
        }
    }

    /// Whether a key, pressed now, would do the same as its entry in the menu, to
    /// exactly the same photos.
    pub(crate) fn acts_on_menu(&self, command: &Command) -> bool {
        let of_key = match command {
            // Both only leave the compare view, or return to it.
            Command::ToggleCompare if self.is_comparing() => return true,
            // Unlike the others, it is for the selection in the loupe too.
            Command::ToggleCompare => self.selection.ids(),
            _ => self.compared_or_targets(),
        };
        // Sorting may have changed their order since the menu was opened.
        let of_menu = &self.open_in.menu.photos;
        let is_same = || of_key.iter().collect::<HashSet<_>>() == of_menu.iter().collect();
        of_key == *of_menu || is_same()
    }

    /// The originals. Of a RAW and a JPEG taken together, that is the RAW.
    fn files_in_menu(&self) -> Vec<PathBuf> {
        let photos = self.open_in.menu.photos.iter();
        let photos = photos.filter_map(|&id| self.photo(id));
        photos.map(|photo| photo.primary.clone()).collect()
    }

    pub(crate) fn show_in_finder(&mut self) {
        self.send(None, self.files_in_menu());
    }

    /// Lets the user choose the app to open the photos of the menu in.
    pub(crate) fn choose_other_app(&mut self) {
        let files = self.files_in_menu();
        let number = self.open_in.new_number();
        self.open_in.choosing.insert(number, files);
        let tell = self.open_in.teller();
        (self.open_in.system.choose)(Box::new(move |app| tell(News::Chosen(number, app))));
    }

    /// Opens the photos of the menu in `app`.
    pub(crate) fn open_in_app(&mut self, app: PathBuf) {
        self.open_files_in(app, self.files_in_menu());
    }

    fn open_files_in(&mut self, app: PathBuf, files: Vec<PathBuf>) {
        if files.len() > MANY {
            // What was ordered may still wait, without a window.
            if self.is_file_dialog_open() {
                return;
            }
            self.open_in.question = Some(Question {
                app,
                files,
                is_seen: false,
            });
        } else if !files.is_empty() {
            self.order(app, files);
        }
    }

    /// To be called when the question was answered with yes.
    pub(crate) fn open_many(&mut self, question: Question) {
        self.order(question.app, question.files);
    }

    fn order(&mut self, app: PathBuf, files: Vec<PathBuf>) {
        let recent = &mut self.settings.recent_apps;
        recent.retain(|other| *other != app);
        recent.insert(0, app.clone());
        recent.truncate(RECENT);
        self.send(Some(app), files);
    }

    /// To an app, or to the Finder if there is none.
    fn send(&mut self, app: Option<PathBuf>, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        if files.iter().any(|file| self.library.is_to_move(file)) {
            // That can take long.
            let text = "This waits until the photos have been moved.";
            self.say(Said::Text(text.into()));
        }
        self.open_in.waiting.push(HandOver {
            app,
            files,
            since: Instant::now(),
        });
    }

    /// Takes in what other threads have found out, and hands over what is ready.
    pub(super) fn update_open_in(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.viewport().close_requested()) {
            let is_logout = self.is_logout.swap(false, Ordering::SeqCst);
            let was_logout = self.quit.is_open() && self.open_in.is_logout;
            self.open_in.is_logout = is_logout || was_logout;
            self.open_in.is_unread &= self.quit.is_open();
        }
        let mut problems = self.open_in.follow(&self.library.take_places());
        while let Ok(news) = self.open_in.news.try_recv() {
            match news {
                News::Apps(kind, apps) => {
                    // None is also the answer for a photo that is gone.
                    let known = self.open_in.known.entry(kind).or_default();
                    if !apps.is_empty() {
                        *known = apps;
                    }
                }
                News::Checked { app, is_gone } => {
                    self.open_in.checking.remove(&app);
                    if is_gone {
                        self.settings.recent_apps.retain(|other| *other != app);
                    }
                }
                News::Chosen(number, app) => {
                    let files = self.open_in.choosing.remove(&number);
                    if let (Some(app), Some(files)) = (app, files) {
                        self.open_files_in(app, files);
                    }
                }
                News::Problem(text) => problems.push(text),
                News::Asked(flight) => {
                    // Unless it has answered already.
                    if let Some(flight) = self.open_in.flights.get_mut(&flight) {
                        flight.ask(Instant::now());
                    }
                }
                News::Answered(flight) => drop(self.open_in.flights.remove(&flight)),
            }
        }
        for text in problems {
            self.open_in.add_problem(text);
            // Else nobody would ever see it. A logout goes on all the same.
            if self.quit.is_open() && !self.open_in.is_logout {
                self.open_in.is_unread = true;
                self.quit.interrupt(self.library.errors().len());
            }
        }
        let is_quitting = self.quit != Quit::No;
        let (next, is_late) = self.open_in.hand_over(&self.library, is_quitting);
        if is_late {
            let text = "The last ratings are still being saved. The other app may not show them.";
            self.say(Said::Text(text.into()));
        }
        // The window has to say that it can close.
        let now = Instant::now();
        self.open_in.flights.retain(|_, flight| flight.counts(now));
        let dragged = self.drag.handed_over();
        self.keep_in_place(dragged);
        let ends = self
            .open_in
            .flights
            .values()
            .map(|flight| flight.until - now);
        if let Some(next) = ends.chain(next).min() {
            ctx.request_repaint_after(next);
        }
    }

    /// No file work begins with photos that other apps are getting. `dragged` are those
    /// of the drag that has left the window.
    pub(super) fn keep_in_place(&mut self, dragged: Option<Arc<[PathBuf]>>) {
        let flights = self.open_in.flights.values();
        let files = flights.map(|flight| Arc::clone(&flight.files));
        self.library.keep_in_place(files.chain(dragged).collect());
    }

    /// To be called in each frame before anything reads the keys. When a question
    /// comes by itself, those pressed until it is there are for nobody: whoever
    /// pressed them did not know of it.
    pub(super) fn drop_keys_before_question(&self, ctx: &egui::Context) {
        let question = self.open_in.question.as_ref();
        if question.is_some_and(|question| !question.is_seen) && !self.quit.is_open() {
            ctx.input_mut(|input| input.events.retain(|event| !is_typing(event)));
        }
    }
}

#[cfg(test)]
mod tests;
