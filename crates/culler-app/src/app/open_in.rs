//! Handing photos to other apps and to the Finder: what the menu of a photo
//! offers, and what happens once an app is chosen.
//!
//! Everything that asks the system or a drive is on a thread of its own, since
//! either may take long. That includes looking whether a file is still there.

use std::collections::{BTreeMap, HashMap};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use culler_core::PhotoId;
use eframe::egui;

use super::{CullerApp, Mode, Said};
use crate::library::Library;
use crate::platform;
pub use crate::platform::App;
use crate::tree::{Chosen, Wake, name};
use crate::ui::status::plural;

/// More photos than this are opened only after a question.
const MANY: usize = 20;
/// How many apps are remembered as used.
const RECENT: usize = 5;
/// How long ratings may take to get to the drive before the photos are handed
/// over all the same.
const PATIENCE: Duration = Duration::from_secs(2);

/// Gets what went wrong, if anything did, on any thread. It may never be called.
pub type Done = Box<dyn Fn(Option<String>) + Send>;

type FindApps = dyn Fn(&[PathBuf]) -> Vec<App> + Send + Sync;
type OpenFiles = dyn Fn(&Path, &[PathBuf], Done) + Send + Sync;
type ShowFiles = dyn Fn(&[PathBuf]) + Send + Sync;

/// What the system does with other apps. Tests have their own.
#[derive(Clone)]
pub struct OtherApps {
    /// The apps that open all of the files, the default one of the first file
    /// first. May take long.
    pub apps_for: Arc<FindApps>,
    /// Opens the files in the app, as one request.
    pub open: Arc<OpenFiles>,
    /// Shows the files in the Finder. Returns at once.
    pub show: Arc<ShowFiles>,
    /// Lets the user choose an app. Returns at once.
    pub choose: Arc<dyn Fn(Chosen) + Send + Sync>,
}

pub fn system() -> OtherApps {
    OtherApps {
        apps_for: Arc::new(platform::apps_for),
        open: Arc::new(platform::open_in),
        show: Arc::new(platform::show_in_finder),
        choose: Arc::new(platform::choose_app),
    }
}

/// Kinds of files, told apart by their extension in lower case.
type Kind = String;

/// What other threads have found out.
enum News {
    Apps(Kind, Vec<App>),
    /// This app is no longer there.
    Gone(PathBuf),
    /// The user has chosen an app for these files.
    Chosen(PathBuf, Vec<PathBuf>),
    Problem(String),
}

/// Files on their way to an app.
struct HandOver {
    app: PathBuf,
    files: Vec<PathBuf>,
    since: Instant,
}

/// Whether so many files are meant to be opened.
pub(crate) struct Question {
    app: PathBuf,
    files: Vec<PathBuf>,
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
    fn look_for_apps(&self, samples: BTreeMap<Kind, PathBuf>, recent: Vec<PathBuf>) {
        let (apps_for, tell) = (Arc::clone(&self.system.apps_for), self.teller());
        thread::spawn(move || {
            for app in recent.into_iter().filter(|app| is_gone(app)) {
                tell(News::Gone(app));
            }
            for (kind, sample) in samples {
                let apps = apps_for(std::slice::from_ref(&sample));
                tell(News::Apps(kind, apps));
            }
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

    /// Hands the files over once their ratings are on disk, so that the other app
    /// reads those too. Returns how long to wait for the next look, and whether
    /// some went before their ratings.
    fn hand_over(&mut self, library: &Library) -> (Option<Duration>, bool) {
        let mut next: Option<Duration> = None;
        let mut is_late = false;
        for order in std::mem::take(&mut self.waiting) {
            let is_saving = order.files.iter().any(|file| library.is_saving(file));
            let left = PATIENCE.checked_sub(order.since.elapsed());
            match left.filter(|_| is_saving) {
                Some(left) => {
                    next = Some(next.map_or(left, |next| next.min(left)));
                    self.waiting.push(order);
                }
                None => {
                    is_late |= is_saving;
                    self.open(order);
                }
            }
        }
        (next, is_late)
    }

    fn open(&self, order: HandOver) {
        let (open, tell) = (Arc::clone(&self.system.open), self.teller());
        thread::spawn(move || {
            let HandOver { app, files, .. } = order;
            let count = files.len();
            let files: Vec<_> = files.into_iter().filter(|file| !is_gone(file)).collect();
            if files.is_empty() {
                let text = match count {
                    1 => "The photo is no longer there.",
                    _ => "The photos are no longer there.",
                };
                return tell(News::Problem(text.into()));
            }
            let what = if files.len() == 1 { "photo" } else { "photos" };
            let what = format!("{} could not open the {what}.", app_name(&app));
            let opened = app.clone();
            // Nothing may wait for this: macOS does not always answer.
            let done = move |problem: Option<String>| {
                let Some(problem) = problem else {
                    return;
                };
                if is_gone(&app) {
                    tell(News::Gone(app.clone()));
                }
                tell(News::Problem(format!("{what} {problem}")));
            };
            open(&opened, &files, Box::new(done));
        });
    }
}

/// Reads the disk. A drive that does not answer does not make a file gone.
fn is_gone(file: &Path) -> bool {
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
            photos,
            ..PhotoMenu::default()
        };
        let mut samples = BTreeMap::new();
        for file in self.files_in_menu() {
            samples.entry(kind(&file)).or_insert(file);
        }
        let recent = self.settings.recent_apps.clone();
        self.open_in.look_for_apps(samples, recent);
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

    /// The originals. Of a RAW and a JPEG taken together, that is the RAW.
    fn files_in_menu(&self) -> Vec<PathBuf> {
        let photos = self.open_in.menu.photos.iter();
        let photos = photos.filter_map(|&id| self.photo(id));
        photos.map(|photo| photo.primary.clone()).collect()
    }

    pub(crate) fn show_in_finder(&self) {
        (self.open_in.system.show)(&self.files_in_menu());
    }

    /// Lets the user choose the app to open the photos of the menu in.
    pub(crate) fn choose_other_app(&self) {
        let (files, tell) = (self.files_in_menu(), self.open_in.teller());
        (self.open_in.system.choose)(Box::new(move |app| {
            if let Some(app) = app {
                tell(News::Chosen(app, files));
            }
        }));
    }

    /// Opens the photos of the menu in `app`.
    pub(crate) fn open_in_app(&mut self, app: PathBuf) {
        self.open_files_in(app, self.files_in_menu());
    }

    fn open_files_in(&mut self, app: PathBuf, files: Vec<PathBuf>) {
        if files.len() > MANY {
            self.open_in.question = Some(Question { app, files });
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
        self.open_in.waiting.push(HandOver {
            app,
            files,
            since: Instant::now(),
        });
    }

    /// Takes in what other threads have found out, and hands over what is ready.
    pub(super) fn update_open_in(&mut self, ctx: &egui::Context) {
        while let Ok(news) = self.open_in.news.try_recv() {
            match news {
                News::Apps(kind, apps) => {
                    // None is also the answer for a photo that is gone.
                    let known = self.open_in.known.entry(kind).or_default();
                    if !apps.is_empty() {
                        *known = apps;
                    }
                }
                News::Gone(app) => self.settings.recent_apps.retain(|other| *other != app),
                News::Chosen(app, files) => self.open_files_in(app, files),
                News::Problem(text) => self.library.notify(text),
            }
        }
        let (next, is_late) = self.open_in.hand_over(&self.library);
        if is_late {
            let text = "The last ratings are still being saved. The other app may not show them.";
            self.say(Said::Text(text.into()));
        }
        if let Some(next) = next {
            ctx.request_repaint_after(next);
        }
    }
}
