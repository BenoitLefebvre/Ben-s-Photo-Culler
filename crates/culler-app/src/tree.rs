//! The folders on the left: what is open, and what is in them.
//!
//! Every folder is listed on a thread of its own, because an external drive
//! that is asleep takes seconds to answer, and must not hold up the others.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use culler_core::{file_name_key, sort_folders, subfolders};
use serde::{Deserialize, Serialize};

use crate::library::FolderChange;
use crate::platform;
use crate::presence::{Answer, Presence};

/// How often to look for volumes that came or went.
const VOLUMES_INTERVAL: Duration = Duration::from_secs(2);
/// How long the first list of them may take before others stop waiting for it.
const VOLUMES_WAIT: Duration = Duration::from_secs(2);

pub const GONE: &str = "This folder is not available.";

#[cfg(not(target_os = "macos"))]
pub const PRIVACY_HINT: &str = "Your account may not be allowed to open it.";

#[cfg(target_os = "macos")]
pub const PRIVACY_HINT: &str = "macOS may be blocking access. You can allow it in \
    System Settings > Privacy & Security > Files and Folders.";

/// Where macOS puts all other volumes.
#[cfg(target_os = "macos")]
pub(crate) const VOLUMES: &str = "/Volumes";
/// Where Linux puts them, and how many folders further down each one is.
#[cfg(all(unix, not(target_os = "macos")))]
const VOLUMES: [(&str, usize); 3] = [("/run/media", 2), ("/media", 2), ("/mnt", 1)];

/// The disk that the system is on.
fn startup_disk() -> &'static Path {
    #[cfg(unix)]
    {
        Path::new("/")
    }
    #[cfg(windows)]
    {
        static DISK: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
            let mut disk = std::env::var_os("SystemDrive").unwrap_or_else(|| "C:".into());
            disk.push(r"\");
            PathBuf::from(disk)
        });
        &DISK
    }
}

/// Whether `path` is inside the startup disk by its name, but on another volume.
fn is_on_other_volume(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        path.starts_with(VOLUMES)
    }
    #[cfg(not(target_os = "macos"))]
    {
        drive_of(path) != startup_disk()
    }
}

/// Which folders are at the top of the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Tab {
    Favorites,
    #[default]
    Places,
    Volumes,
}

/// Why a folder cannot be reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Absence {
    /// The drive is not among the mounted volumes.
    Drive,
    /// The drive is there, and the folder is not.
    Folder,
}

impl Absence {
    pub fn text(self) -> &'static str {
        match self {
            Self::Drive => "This drive is not connected.",
            Self::Folder => "This folder was not found.",
        }
    }
}

/// A folder at the top of the tree, or a part of a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub path: PathBuf,
    pub name: String,
}

impl Root {
    fn holds(&self, path: &Path) -> bool {
        // Other volumes are inside a folder of the startup disk, but not on it.
        let is_other_volume = self.path == startup_disk() && is_on_other_volume(path);
        path.starts_with(&self.path) && !is_other_volume
    }
}

/// The volume that `path` is on, judged by the path alone.
pub fn drive_of(path: &Path) -> &Path {
    #[cfg(target_os = "macos")]
    let is_drive = |folder: &&Path| folder.parent() == Some(Path::new(VOLUMES));
    #[cfg(all(unix, not(target_os = "macos")))]
    let is_drive = |folder: &&Path| {
        let mut places = VOLUMES.iter();
        places.any(|(place, below)| folder.ancestors().nth(*below) == Some(Path::new(place)))
    };
    // The letter of the drive, or the share of a server.
    #[cfg(windows)]
    let is_drive = |folder: &&Path| folder.parent().is_none() && folder.has_root();
    let drive = path.ancestors().find(is_drive);
    drive.unwrap_or(startup_disk())
}

/// The folders in `folder` that the Finder shows as folders. Reads the disk.
pub(crate) fn folders_in(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = subfolders(folder)?;
    found.retain(|path| !platform::is_left_out(path));
    Ok(found)
}

/// Is to be called with what was chosen, or `None` if that was called off.
pub type Chosen = Box<dyn FnOnce(Option<PathBuf>) + Send>;
/// Lets the user choose a folder, beginning in the one given. It must not wait
/// for that, and can be called from any thread.
pub type ChooseFolder = Arc<dyn Fn(PathBuf, Chosen) + Send + Sync>;

/// Gives the mounted volumes. It may take long.
pub type ListVolumes = Arc<dyn Fn() -> Vec<Root> + Send + Sync>;
pub(crate) type Wake = Arc<dyn Fn() + Send + Sync>;

enum News {
    /// The number is that of the request.
    Folder(PathBuf, u64, Result<Vec<PathBuf>, String>),
    Volumes(Vec<Root>),
    /// Those that are folders of what was dropped on the window.
    Dropped(Vec<PathBuf>),
    /// What was missing, and the folder chosen for it.
    Located(PathBuf, PathBuf),
}

#[derive(Default)]
struct Node {
    is_open: bool,
    /// The request whose answer is awaited.
    awaited: Option<u64>,
    /// What was in it when last listed, or why that is not known.
    listing: Option<Result<Vec<PathBuf>, String>>,
}

pub struct Tree {
    places: Vec<Root>,
    /// Empty until they are known.
    volumes: Option<Vec<Root>>,
    /// Volumes that were there earlier.
    gone: Vec<Root>,
    /// Volumes that have just been connected.
    returned: Vec<PathBuf>,
    dropped: Vec<PathBuf>,
    located: Vec<(PathBuf, PathBuf)>,
    /// Whether the favorites are there.
    presence: Presence,
    nodes: HashMap<PathBuf, Node>,
    /// How many requests to list a folder were made.
    requests: u64,
    /// The folder that is to become visible, until its volume is there.
    revealing: Option<PathBuf>,
    started: Instant,
    news: Receiver<News>,
    sender: Sender<News>,
    wake: Wake,
    /// Ends the thread that looks for volumes, when dropped.
    _stop: Sender<()>,
}

/// One line of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Folder {
        path: PathBuf,
        name: String,
        /// The folder it is in, if the name alone is not clear.
        parent: Option<String>,
        depth: usize,
        is_open: bool,
        /// False once it is known to have no subfolders.
        can_open: bool,
        /// Why it cannot be reached, if that is known. Then it is shown closed.
        absence: Option<Absence>,
    },
    /// Why a folder cannot be listed, or that it is still being listed.
    Note { text: String, depth: usize },
}

impl Tree {
    /// `places` are the folders that are always there. `wake` is called, from
    /// any thread, when there is something to `poll`.
    pub fn new(places: Vec<Root>, volumes: ListVolumes, wake: Wake) -> Self {
        let (sender, news) = unbounded();
        let (stop, stopped) = unbounded::<()>();
        let (to, wake_window) = (sender.clone(), Arc::clone(&wake));
        thread::spawn(move || {
            let mut known = None;
            loop {
                let now = volumes();
                if known.as_ref() != Some(&now) {
                    known = Some(now.clone());
                    let _ = to.send(News::Volumes(now));
                    wake_window();
                }
                if stopped.recv_timeout(VOLUMES_INTERVAL) != Err(RecvTimeoutError::Timeout) {
                    return;
                }
            }
        });
        Self {
            places,
            volumes: None,
            gone: Vec::new(),
            returned: Vec::new(),
            dropped: Vec::new(),
            located: Vec::new(),
            presence: Presence::new(Arc::clone(&wake)),
            nodes: HashMap::new(),
            requests: 0,
            revealing: None,
            started: Instant::now(),
            news,
            sender,
            wake,
            _stop: stop,
        }
    }

    /// Takes in what the threads have found.
    pub fn poll(&mut self) {
        while let Ok(news) = self.news.try_recv() {
            match news {
                News::Folder(path, request, listing) => {
                    if let Some(node) = self.nodes.get_mut(&path)
                        && node.awaited == Some(request)
                    {
                        node.awaited = None;
                        let is_listed = listing.is_ok();
                        node.listing = Some(listing);
                        // It may have come or gone since it was last asked.
                        match self.presence.of(&path) {
                            Some(answer) if is_listed && answer.is_missing() => {
                                self.presence.forget(|other| other == path);
                            }
                            Some(Answer::There) if !is_listed => {
                                self.presence.ask_now(|other| other == path);
                            }
                            _ => {}
                        }
                    }
                }
                News::Volumes(volumes) => self.change_volumes(volumes),
                News::Dropped(folders) => self.dropped.extend(folders),
                News::Located(missing, folder) => self.located.push((missing, folder)),
            }
        }
        for (folder, was_missing) in self.presence.poll() {
            let listing = self
                .nodes
                .get(&folder)
                .and_then(|node| node.listing.as_ref());
            let is_outdated = matches!(listing, Some(Err(problem)) if problem == GONE);
            if was_missing || is_outdated {
                self.list_anew(folder);
            }
        }
    }

    /// To be called when `folder` is there again.
    fn list_anew(&mut self, folder: PathBuf) {
        let mut to_list = Vec::new();
        for (path, node) in &mut self.nodes {
            if path.starts_with(&folder) {
                node.listing = None;
                if node.is_open {
                    to_list.push(path.clone());
                }
            }
        }
        for path in to_list {
            self.list(&path);
        }
        self.returned.push(folder);
    }

    /// Finds out from now on whether these folders are there, and no others. Also
    /// if their drive seems not to be: it may be listed in another letter case
    /// or not at all, or the path may lead through a link.
    pub fn watch<'a>(&mut self, folders: impl Iterator<Item = &'a PathBuf>) {
        let folders = folders.filter(|_| self.volumes.is_some());
        let folders = folders.map(|path| (path.clone(), self.volume_of(path).path));
        self.presence.watch(&folders.collect::<Vec<_>>());
    }

    fn change_volumes(&mut self, volumes: Vec<Root>) {
        let is_first = self.volumes.is_none();
        let before = self.volumes.take().unwrap_or_default();
        // Which folders are open is remembered, for when it returns.
        let mut to_list = Vec::new();
        for (path, node) in &mut self.nodes {
            let is_on = |volumes: &[Root]| volumes.iter().any(|root| root.holds(path));
            match (is_on(&before), is_on(&volumes)) {
                (true, false) => {
                    node.awaited = None;
                    node.listing = Some(Err(GONE.into()));
                }
                // What is in it may be known only from before.
                (false, true) => {
                    node.listing = None;
                    if node.is_open {
                        to_list.push(path.clone());
                    }
                }
                _ => {}
            }
        }
        self.presence.forget(|path| {
            let is_on = |volumes: &[Root]| volumes.iter().any(|root| root.holds(path));
            is_on(&before) != is_on(&volumes)
        });
        self.presence.ask_now(|_| true);
        let is_in = |all: &[Root], root: &Root| all.iter().any(|other| other.path == root.path);
        let new = volumes.iter().filter(|root| !is_in(&before, root));
        // The first time, none of them has been away.
        let new = new.filter(|_| !is_first);
        self.returned.extend(new.map(|root| root.path.clone()));
        self.gone.extend(before);
        self.gone.retain(|root| !is_in(&volumes, root));
        self.volumes = Some(volumes);
        for path in to_list {
            self.list(&path);
        }
        if let Some(path) = self.revealing.take() {
            self.reveal(Tab::Volumes, &[], &path);
        }
    }

    /// The volumes that were connected since the last call, and the favorites
    /// that are there again.
    pub fn take_returned(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.returned)
    }

    /// Finds out which of `paths` are folders, for `take_dropped`.
    pub fn check_dropped(&self, paths: Vec<PathBuf>) {
        let (sender, wake) = (self.sender.clone(), Arc::clone(&self.wake));
        thread::spawn(move || {
            let folders = paths.into_iter().filter(|path| path.is_dir());
            let folders = folders.filter(|path| !platform::is_package(path));
            let _ = sender.send(News::Dropped(folders.map(as_on_disk).collect()));
            wake();
        });
    }

    /// The folders dropped on the window since the last call.
    pub fn take_dropped(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.dropped)
    }

    /// Lets the user choose the folder that `missing` is now, for `take_located`.
    pub fn locate(&self, missing: PathBuf, choose: ChooseFolder) {
        let (sender, wake) = (self.sender.clone(), Arc::clone(&self.wake));
        thread::spawn(move || {
            let mut above = missing.ancestors().skip(1);
            let start = above.find(|folder| folder.is_dir());
            let start = start.unwrap_or(startup_disk()).to_owned();
            let chosen = move |folder: Option<PathBuf>| {
                let Some(folder) = folder else { return };
                // This may be the window's thread.
                thread::spawn(move || {
                    if folder.is_dir() && !platform::is_package(&folder) {
                        let _ = sender.send(News::Located(missing, as_on_disk(folder)));
                        wake();
                    }
                });
            };
            choose(start, Box::new(chosen));
        });
    }

    /// The folders chosen since the last call, each after the one it was asked
    /// for.
    pub fn take_located(&mut self) -> Vec<(PathBuf, PathBuf)> {
        std::mem::take(&mut self.located)
    }

    /// The folders at the top of `tab`.
    fn roots(&self, tab: Tab, favorites: &[PathBuf]) -> Vec<Root> {
        match tab {
            Tab::Favorites => favorites.iter().map(|path| self.favorite(path)).collect(),
            Tab::Places => self.places.clone(),
            Tab::Volumes => self.volumes.clone().unwrap_or_default(),
        }
    }

    /// A favorite has the name it has in the other tabs.
    fn favorite(&self, path: &Path) -> Root {
        let known = self.places.iter().chain(self.volumes.iter().flatten());
        let known = known.chain(&self.gone).find(|root| root.path == path);
        known.cloned().unwrap_or_else(|| Root {
            path: path.to_owned(),
            name: name(path),
        })
    }

    /// The folder at the top of `tab` that has `path` in it, the closest one.
    pub fn root_of(&self, tab: Tab, favorites: &[PathBuf], path: &Path) -> Option<PathBuf> {
        let roots = self.roots(tab, favorites).into_iter();
        let above = roots.filter(|root| root.holds(path));
        let closest = above.max_by_key(|root| root.path.as_os_str().len());
        closest.map(|root| root.path)
    }

    /// Opens the folders above `path` in `tab`, so that it can be seen. Returns
    /// the one at the top. If there is none, that may be because the volumes are
    /// not known yet: it is opened in their tab when its volume comes.
    pub fn reveal(&mut self, tab: Tab, favorites: &[PathBuf], path: &Path) -> Option<PathBuf> {
        let Some(root) = self.root_of(tab, favorites, path) else {
            self.revealing = Some(path.to_owned());
            return None;
        };
        for folder in path.ancestors().skip(1) {
            if !folder.starts_with(&root) {
                break;
            }
            self.set_open(folder, true);
        }
        Some(root)
    }

    pub fn set_open(&mut self, path: &Path, is_open: bool) {
        let node = self.nodes.entry(path.to_owned()).or_default();
        node.is_open = is_open;
        if is_open {
            self.list(path);
        }
    }

    /// Looks at the open folders and the favorites again, as they may have
    /// changed.
    pub fn refresh(&mut self) {
        self.presence.ask_now(|_| true);
        let open = self.nodes.iter().filter(|(_, node)| node.is_open);
        for path in open.map(|(path, _)| path.clone()).collect::<Vec<_>>() {
            self.list(&path);
        }
    }

    /// Takes over what was found in `path` elsewhere.
    pub fn set_listing(&mut self, path: &Path, folders: &[PathBuf]) {
        let node = self.nodes.entry(path.to_owned()).or_default();
        node.awaited = None;
        node.listing = Some(Ok(folders.to_vec()));
    }

    /// Takes over that a folder was made, named or removed, and looks again at
    /// what it is in.
    pub fn follow_folder(&mut self, change: &FolderChange) {
        let (from, to) = change.ends();
        if let Some(from) = from {
            let inside = self.nodes.keys().filter(|path| path.starts_with(from));
            for path in inside.cloned().collect::<Vec<_>>() {
                let node = self.nodes.remove(&path);
                let is_open = node.is_some_and(|node| node.is_open);
                if let (true, Some(to), Ok(below)) = (is_open, to, path.strip_prefix(from)) {
                    // Without the slash that an empty rest would add.
                    let now: PathBuf = to.components().chain(below.components()).collect();
                    self.set_open(&now, true);
                }
            }
        }
        let Some(parent) = to.or(from).and_then(|folder| folder.parent()) else {
            return;
        };
        let Some(node) = self.nodes.get_mut(parent) else {
            return;
        };
        if let Some(Ok(folders)) = &mut node.listing {
            change_list(folders, parent, change);
        }
        // One that is on its way may be from before.
        node.awaited = None;
        if node.is_open {
            self.list(parent);
        }
    }

    fn list(&mut self, path: &Path) {
        let node = self.nodes.entry(path.to_owned()).or_default();
        if node.awaited.is_some() {
            return;
        }
        self.requests += 1;
        let request = self.requests;
        node.awaited = Some(request);
        let (path, sender) = (path.to_owned(), self.sender.clone());
        let wake = Arc::clone(&self.wake);
        thread::spawn(move || {
            let listing = folders_in(&path).map_err(|error| explain(&error));
            let _ = sender.send(News::Folder(path, request, listing));
            wake();
        });
    }

    /// How long to wait for the volumes before `volume_of` is asked about `path`.
    /// `None` if it is clear, or if they have taken too long: one drive that does
    /// not answer can hold up the list.
    pub fn wait_for_volumes(&self, path: &Path) -> Option<Duration> {
        if self.volumes.is_some() || drive_of(path) != startup_disk() {
            return None;
        }
        let rest = VOLUMES_WAIT.checked_sub(self.started.elapsed());
        rest.filter(|rest| !rest.is_zero())
    }

    /// The volume that `path` is on. If it is not connected, that is the one it
    /// was on, or would be.
    pub fn volume_of(&self, path: &Path) -> Root {
        let known = self.volumes.iter().flatten().chain(&self.gone);
        let known = known.filter(|root| root.holds(path));
        let closest = known.max_by_key(|root| root.path.as_os_str().len());
        closest.cloned().unwrap_or_else(|| {
            let drive = drive_of(path);
            Root {
                path: drive.to_owned(),
                name: name(drive),
            }
        })
    }

    /// `path` from its volume on, with one entry for each folder.
    pub fn parts(&self, path: &Path) -> Vec<Root> {
        let volume = self.volume_of(path);
        let below = path.ancestors();
        let below = below.take_while(|folder| *folder != volume.path);
        let below = below.filter(|folder| folder.file_name().is_some());
        let mut parts: Vec<_> = below
            .map(|folder| Root {
                path: folder.to_owned(),
                name: name(folder),
            })
            .collect();
        parts.push(volume);
        parts.reverse();
        parts
    }

    /// Whether the drive of `path` is not in the list of volumes.
    fn is_off(&self, path: &Path) -> bool {
        let is_on = |all: &[Root]| all.iter().any(|root| root.holds(path));
        self.volumes.as_ref().is_some_and(|volumes| {
            let is_external = drive_of(path) != startup_disk();
            !is_on(volumes) && (is_external || is_on(&self.gone))
        })
    }

    /// Why `path` cannot be reached, if that is known.
    pub fn absence(&self, path: &Path) -> Option<Absence> {
        let is_off = self.is_off(path);
        match self.presence.of(path) {
            Some(Answer::There | Answer::Refused) => return None,
            Some(Answer::Missing) => return Some(Absence::Folder),
            // If it is still in the list, that is about to change.
            Some(Answer::NoDrive) => return is_off.then_some(Absence::Drive),
            None if is_off => return Some(Absence::Drive),
            None => {}
        }
        let listing = self.nodes.get(path)?.listing.as_ref()?;
        matches!(listing, Err(problem) if problem == GONE).then_some(Absence::Folder)
    }

    /// The lines to show in `tab`.
    pub fn rows(&self, tab: Tab, favorites: &[PathBuf]) -> Vec<Row> {
        let mut rows = Vec::new();
        let roots = self.roots(tab, favorites);
        let mut seen = HashSet::new();
        let mut twice = HashSet::new();
        for root in &roots {
            let key = file_name_key(Path::new(&root.name));
            if !seen.insert(key.clone()) {
                twice.insert(key);
            }
        }
        for root in roots {
            let is_unclear = twice.contains(&file_name_key(Path::new(&root.name)));
            let parent = root.path.parent().filter(|_| is_unclear);
            let (absence, parent) = (self.absence(&root.path), parent.map(name));
            self.add_rows(&mut rows, &root.path, (root.name, parent), 0, absence);
        }
        if tab == Tab::Volumes && rows.is_empty() {
            let text = match self.volumes {
                None => "Loading…",
                Some(_) => "No volumes were found.",
            };
            let text = text.to_owned();
            rows.push(Row::Note { text, depth: 0 });
        }
        rows
    }

    fn add_rows(
        &self,
        rows: &mut Vec<Row>,
        path: &Path,
        (name_shown, parent): (String, Option<String>),
        depth: usize,
        absence: Option<Absence>,
    ) {
        let node = self.nodes.get(path);
        let listing = node.and_then(|node| node.listing.as_ref());
        // What was in it is not shown as if it were still there. That it is open
        // is remembered, for when it returns.
        let is_open = absence.is_none() && node.is_some_and(|node| node.is_open);
        let is_empty = matches!(listing, Some(Ok(folders)) if folders.is_empty());
        rows.push(Row::Folder {
            path: path.to_owned(),
            name: name_shown,
            parent,
            depth,
            is_open,
            can_open: absence.is_none() && !is_empty,
            absence,
        });
        if !is_open {
            return;
        }
        let depth = depth + 1;
        match listing {
            Some(Ok(folders)) => {
                for folder in folders {
                    self.add_rows(rows, folder, (name(folder), None), depth, None);
                }
            }
            Some(Err(problem)) => rows.push(Row::Note {
                text: problem.clone(),
                depth,
            }),
            None => rows.push(Row::Note {
                text: "Loading…".into(),
                depth,
            }),
        }
    }
}

/// Takes over a change in `folders`, those in `parent`.
pub(crate) fn change_list(folders: &mut Vec<PathBuf>, parent: &Path, change: &FolderChange) {
    let (from, to) = change.ends();
    folders.retain(|folder| Some(folder) != from);
    if let Some(to) = to.filter(|to| to.parent() == Some(parent) && !folders.contains(to)) {
        folders.push(to.clone());
        sort_folders(folders);
    }
}

pub fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// `path` with its names written as on disk. Other apps may give accents in
/// another form, or other letter case, and it would not be known as the same
/// folder.
fn as_on_disk(path: PathBuf) -> PathBuf {
    let keys = |path: &Path| -> Vec<_> {
        let names = path.components();
        names.map(|name| file_name_key(Path::new(&name))).collect()
    };
    // A path through a link stays as it is.
    match path.canonicalize() {
        Ok(real) if keys(&real) == keys(&path) => real,
        _ => path,
    }
}

fn explain(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::PermissionDenied => format!("Access was refused. {PRIVACY_HINT}"),
        io::ErrorKind::NotFound => GONE.into(),
        _ => format!("This folder cannot be read: {error}."),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Mutex;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(60);

    fn root(path: &Path) -> Root {
        Root {
            path: path.to_owned(),
            name: name(path),
        }
    }

    /// The X on a favorite whose drive is away rests on this.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_drive_of_a_path_is_where_linux_attaches_drives() {
        for (path, drive) in [
            ("/run/media/u/Disk/2027/a.cr3", "/run/media/u/Disk"),
            ("/media/u/Disk", "/media/u/Disk"),
            ("/mnt/data/shoot", "/mnt/data"),
            ("/home/u/Pictures", "/"),
            // The folder of a user there is no drive.
            ("/media/u", "/"),
            ("/mnt", "/"),
        ] {
            assert_eq!(drive_of(Path::new(path)), Path::new(drive), "{path}");
            assert_eq!(is_on_other_volume(Path::new(path)), drive != "/", "{path}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_drive_of_a_path_is_its_letter_or_its_share() {
        let system = std::env::var("SystemDrive").unwrap();
        let other = if system.eq_ignore_ascii_case("Q:") {
            "R:"
        } else {
            "Q:"
        };
        let here = format!(r"{system}\Users\u\Pictures");
        assert_eq!(drive_of(Path::new(&here)), startup_disk());
        assert!(!is_on_other_volume(Path::new(&here)));
        let there = format!(r"{other}\2027\a.cr3");
        assert_eq!(
            drive_of(Path::new(&there)),
            Path::new(&format!(r"{other}\"))
        );
        assert!(is_on_other_volume(Path::new(&there)));
        let shared = Path::new(r"\\server\photos\2027\a.cr3");
        assert_eq!(drive_of(shared), Path::new(r"\\server\photos\"));
        assert!(is_on_other_volume(shared));
    }

    fn no_volumes() -> ListVolumes {
        Arc::new(Vec::new)
    }

    #[track_caller]
    fn until(
        tree: &mut Tree,
        tab: Tab,
        favorites: &[PathBuf],
        is_done: impl Fn(&[Row]) -> bool,
    ) -> Vec<Row> {
        let start = Instant::now();
        loop {
            tree.poll();
            let rows = tree.rows(tab, favorites);
            if is_done(&rows) {
                return rows;
            }
            assert!(start.elapsed() < LIMIT, "{rows:?}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn names(rows: &[Row]) -> Vec<(usize, &str)> {
        fn line(row: &Row) -> (usize, &str) {
            match row {
                Row::Folder { name, depth, .. } => (*depth, name),
                Row::Note { text, depth } => (*depth, text),
            }
        }
        rows.iter().map(line).collect()
    }

    fn names_of(tree: &Tree, tab: Tab, favorites: &[PathBuf]) -> Vec<(usize, String)> {
        let rows = tree.rows(tab, favorites);
        let names = names(&rows).into_iter();
        names
            .map(|(depth, name)| (depth, name.to_owned()))
            .collect()
    }

    #[cfg(target_os = "macos")] // where the drives are is that of the Mac
    #[test]
    fn only_folders_on_an_unknown_drive_wait_for_the_volumes() {
        let (gate, closed) = unbounded::<()>();
        let list = Arc::new(move || {
            let _ = closed.recv();
            Vec::new()
        });
        let mut tree = Tree::new(Vec::new(), list, Arc::new(|| {}));
        assert_eq!(tree.wait_for_volumes(Path::new("/Volumes/Drive/a")), None);
        let wait = tree.wait_for_volumes(Path::new("/p")).unwrap();
        assert!(wait <= VOLUMES_WAIT);
        thread::sleep(wait);
        assert_eq!(tree.wait_for_volumes(Path::new("/p")), None);
        drop(gate);
        tree.started = Instant::now();
        while tree.volumes.is_none() {
            assert!(tree.started.elapsed() < Duration::from_secs(60));
            tree.poll();
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(tree.wait_for_volumes(Path::new("/p")), None);
    }

    #[test]
    fn folders_are_listed_when_opened() {
        let home = tempfile::tempdir().unwrap();
        for name in ["B/inside", "a", ".hidden"] {
            fs::create_dir_all(home.path().join(name)).unwrap();
        }
        let mut tree = Tree::new(vec![root(home.path())], no_volumes(), Arc::new(|| {}));
        assert_eq!(tree.rows(Tab::Places, &[]).len(), 1);
        assert!(tree.nodes.is_empty(), "nothing is read before it is needed");

        tree.set_open(home.path(), true);
        let rows = tree.rows(Tab::Places, &[]);
        assert_eq!(names(&rows)[1], (1, "Loading…"));
        let rows = until(&mut tree, Tab::Places, &[], |rows| rows.len() == 3);
        assert_eq!(names(&rows)[1..], [(1, "a"), (1, "B")]);

        // A folder without subfolders loses its arrow once that is known.
        tree.set_open(&home.path().join("a"), true);
        let has_no_arrow = |row: &Row| matches!(row, Row::Folder { can_open, .. } if !can_open);
        until(&mut tree, Tab::Places, &[], |rows| has_no_arrow(&rows[1]));
        // What was created since is found by a refresh.
        fs::create_dir(home.path().join("c")).unwrap();
        tree.refresh();
        until(&mut tree, Tab::Places, &[], |rows| rows.len() == 4);
        tree.set_open(home.path(), false);
        assert_eq!(tree.rows(Tab::Places, &[]).len(), 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn packages_are_left_out() {
        let home = tempfile::tempdir().unwrap();
        for name in ["a", "Editor.app"] {
            fs::create_dir(home.path().join(name)).unwrap();
        }
        assert_eq!(folders_in(home.path()).unwrap(), [home.path().join("a")]);
    }

    #[test]
    fn each_tab_shows_its_folders_and_what_is_revealed_in_it() {
        let home = tempfile::tempdir().unwrap();
        let shoot = home.path().join("2026/Été d'or");
        fs::create_dir_all(shoot.join("Selects")).unwrap();
        let drive = root(Path::new("/drive"));
        let volumes: ListVolumes = Arc::new(move || vec![drive.clone()]);
        let mut tree = Tree::new(vec![root(home.path())], volumes, Arc::new(|| {}));
        until(&mut tree, Tab::Volumes, &[], |rows| {
            names(rows) == [(0, "drive")]
        });
        let favorites = [shoot.clone()];
        assert_eq!(tree.rows(Tab::Favorites, &[]), []);
        let top = tree.reveal(Tab::Places, &favorites, &shoot);
        assert_eq!(top.as_deref(), Some(home.path()));
        until(&mut tree, Tab::Places, &favorites, |rows| {
            let title = name(home.path());
            names(rows) == [(0, title.as_str()), (1, "2026"), (2, "Été d'or")]
        });
        assert_eq!(
            names_of(&tree, Tab::Favorites, &favorites),
            [(0, "Été d'or".into())]
        );
        tree.reveal(Tab::Favorites, &favorites, &shoot.join("Selects"));
        until(&mut tree, Tab::Favorites, &favorites, |rows| {
            names(rows) == [(0, "Été d'or"), (1, "Selects")]
        });
        assert_eq!(tree.reveal(Tab::Volumes, &favorites, &shoot), None);
        assert_eq!(names_of(&tree, Tab::Volumes, &favorites).len(), 1);
    }

    #[test]
    fn favorites_with_the_same_name_show_their_parent() {
        let tree = Tree::new(Vec::new(), no_volumes(), Arc::new(|| {}));
        let favorites = ["/a/Été", "/b/é", "/c/e\u{301}te\u{301}"].map(PathBuf::from);
        let parents = tree.rows(Tab::Favorites, &favorites);
        let parents = parents.iter().map(|row| match row {
            Row::Folder { parent, .. } => parent.as_deref(),
            Row::Note { .. } => panic!(),
        });
        assert_eq!(Vec::from_iter(parents), [Some("a"), None, Some("c")]);
    }

    #[cfg(target_os = "macos")] // the hint names its settings
    #[test]
    fn a_folder_that_cannot_be_read_says_why() {
        let home = tempfile::tempdir().unwrap();
        let secret = home.path().join("secret");
        fs::create_dir(&secret).unwrap();
        crate::access::set_access(&secret, 0o000);
        let mut tree = Tree::new(vec![root(&secret)], no_volumes(), Arc::new(|| {}));
        tree.set_open(&secret, true);
        let rows = until(
            &mut tree,
            Tab::Places,
            &[],
            |rows| matches!(&rows[1], Row::Note { text, .. } if text != "Loading…"),
        );
        crate::access::set_access(&secret, 0o700);
        assert!(names(&rows)[1].1.contains("Privacy & Security"));
        assert!(matches!(&rows[0], Row::Folder { absence: None, .. }));
    }

    #[test]
    fn volumes_come_and_go() {
        let drive = tempfile::tempdir().unwrap();
        let shoot = drive.path().join("shoot");
        fs::create_dir(&shoot).unwrap();
        let mounted = Arc::new(Mutex::new(Vec::new()));
        let list = Arc::clone(&mounted);
        let volumes = Arc::new(move || list.lock().unwrap().clone());
        let mut tree = Tree::new(Vec::new(), volumes, Arc::new(|| {}));
        assert_eq!(names_of(&tree, Tab::Volumes, &[]), [(0, "Loading…".into())]);
        until(&mut tree, Tab::Volumes, &[], |rows| {
            names(rows) == [(0, "No volumes were found.")]
        });
        // The last folder is on a drive that is connected later.
        tree.reveal(Tab::Volumes, &[], &shoot);
        let shown = Root {
            path: drive.path().to_owned(),
            name: "My drive".into(),
        };
        *mounted.lock().unwrap() = vec![shown.clone()];
        until(&mut tree, Tab::Volumes, &[], |rows| {
            names(rows) == [(0, "My drive"), (1, "shoot")]
        });
        assert_eq!(tree.take_returned(), [drive.path()]);
        // A favorite on it says that it is gone, whether it is open or not.
        let favorites = [drive.path().to_owned(), shoot.clone()];
        let gone = |rows: &[Row]| -> Vec<bool> {
            let folders = rows.iter().filter_map(|row| match row {
                Row::Folder { absence, .. } => Some(*absence == Some(Absence::Drive)),
                Row::Note { .. } => None,
            });
            folders.collect()
        };
        assert_eq!(gone(&tree.rows(Tab::Favorites, &favorites)), [false; 3]);
        mounted.lock().unwrap().clear();
        until(&mut tree, Tab::Volumes, &[], |rows| {
            names(rows) == [(0, "No volumes were found.")]
        });
        let rows = tree.rows(Tab::Favorites, &favorites);
        assert_eq!(names(&rows), [(0, "My drive"), (0, "shoot")]);
        assert_eq!(gone(&rows), [true; 2]);
        // The path to it is the same as before.
        let parts = tree.parts(&shoot);
        assert_eq!(parts[0], shown);
        assert_eq!((parts.len(), &parts[1].path), (2, &shoot));
        // When it returns, the same folders are open, with what is in them now.
        fs::create_dir(drive.path().join("another")).unwrap();
        *mounted.lock().unwrap() = vec![shown];
        until(&mut tree, Tab::Favorites, &favorites, |rows| {
            let names = names(rows);
            names.contains(&(1, "shoot"))
                && names.contains(&(1, "another"))
                && !gone(rows).contains(&true)
        });
        assert_eq!(tree.take_returned(), [drive.path()]);
    }

    #[test]
    fn a_favorite_is_missing_only_while_that_is_certain() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("a");
        let favorites = std::slice::from_ref(&folder);
        let away = home.path().with_extension("away");
        let drive = Root {
            path: home.path().to_owned(),
            name: "Drive".into(),
        };
        // These change only when the test says so.
        let (gate, closed) = unbounded::<()>();
        let list = Arc::new(move || {
            let _ = closed.recv();
            Vec::new()
        });
        let mut tree = Tree::new(Vec::new(), list, Arc::new(|| {}));
        let wait_for = |tree: &mut Tree, absence: Option<Absence>| {
            let start = Instant::now();
            while tree.absence(&folder) != absence {
                assert!(start.elapsed() < Duration::from_secs(60));
                tree.watch(favorites.iter());
                tree.poll();
                thread::sleep(Duration::from_millis(2));
            }
        };
        tree.watch(favorites.iter());
        assert!(tree.absence(&folder).is_none(), "no volume is known yet");
        tree.change_volumes(vec![drive.clone()]);
        assert_eq!(tree.absence(&folder), None, "nobody has answered yet");
        wait_for(&mut tree, Some(Absence::Folder));
        // Its icon was asked for in vain, so it is to be asked for again.
        fs::create_dir(&folder).unwrap();
        wait_for(&mut tree, None);
        assert_eq!(tree.take_returned(), favorites);

        fs::remove_dir(&folder).unwrap();
        tree.refresh();
        wait_for(&mut tree, Some(Absence::Folder));
        fs::rename(home.path(), &away).unwrap();
        tree.change_volumes(Vec::new());
        assert_eq!(tree.absence(&folder), Some(Absence::Drive));
        fs::rename(&away, home.path()).unwrap();
        // It may take its time once it is back.
        tree.change_volumes(vec![drive]);
        tree.watch(favorites.iter());
        assert_eq!(tree.absence(&folder), None);
        wait_for(&mut tree, Some(Absence::Folder));

        // Where the favorites are not shown, a listing says more than what was
        // known of them before.
        fs::create_dir(&folder).unwrap();
        wait_for(&mut tree, None);
        tree.watch([].iter());
        fs::remove_dir(&folder).unwrap();
        tree.set_open(&folder, true);
        let start = Instant::now();
        while tree.nodes[&folder].listing.is_none() {
            assert!(start.elapsed() < Duration::from_secs(60));
            tree.poll();
        }
        assert_eq!(tree.absence(&folder), Some(Absence::Folder));
        drop(gate);
    }

    #[cfg(target_os = "macos")] // where the drives are is that of the Mac
    #[test]
    fn a_path_starts_at_its_volume() {
        let list = [("/", "Startup"), ("/Volumes/Drive", "Drive")].map(|(path, name)| Root {
            path: path.into(),
            name: name.into(),
        });
        let volumes: ListVolumes = Arc::new(move || list.to_vec());
        let mut tree = Tree::new(Vec::new(), volumes, Arc::new(|| {}));
        let parts = |tree: &Tree, path: &str| -> Vec<String> {
            let parts = tree.parts(Path::new(path));
            let last = &parts.last().unwrap().path;
            assert_eq!(last, Path::new(path));
            parts.into_iter().map(|part| part.name).collect()
        };
        // Also before the volumes are known.
        assert_eq!(parts(&tree, "/Volumes/Drive/a"), ["Drive", "a"]);
        until(&mut tree, Tab::Volumes, &[], |rows| rows.len() == 2);
        assert_eq!(parts(&tree, "/Volumes/Drive/a/Été"), ["Drive", "a", "Été"]);
        assert_eq!(parts(&tree, "/Volumes/Drive"), ["Drive"]);
        assert_eq!(parts(&tree, "/Users/me"), ["Startup", "Users", "me"]);
        assert_eq!(parts(&tree, "/"), ["Startup"]);
        // One that was never connected since the start.
        assert_eq!(parts(&tree, "/Volumes/Other/a"), ["Other", "a"]);
        let favorites = ["/Volumes/Other/a", "/Volumes/Drive/a"].map(PathBuf::from);
        let rows = tree.rows(Tab::Favorites, &favorites);
        assert!(matches!(
            &rows[0],
            Row::Folder {
                absence: Some(Absence::Drive),
                ..
            }
        ));
        assert!(matches!(&rows[1], Row::Folder { absence: None, .. }));
    }

    #[cfg(target_os = "macos")] // only its drives take both forms of an accent as one name
    #[test]
    fn dropped_folders_are_told_from_files_and_named_as_on_disk() {
        let home = tempfile::tempdir().unwrap();
        // Without links in the path.
        let home = home.path().canonicalize().unwrap();
        let folder = home.join("\u{c9}t\u{e9}");
        fs::create_dir_all(&folder).unwrap();
        fs::write(home.join("a.jpg"), "").unwrap();
        let mut tree = Tree::new(Vec::new(), no_volumes(), Arc::new(|| {}));
        let given = home.join("E\u{301}te\u{301}");
        tree.check_dropped(vec![home.join("a.jpg"), given, home.join("gone")]);
        let start = Instant::now();
        let dropped = loop {
            tree.poll();
            let dropped = tree.take_dropped();
            if !dropped.is_empty() {
                break dropped;
            }
            assert!(start.elapsed() < LIMIT);
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(dropped, [folder]);
    }
}
