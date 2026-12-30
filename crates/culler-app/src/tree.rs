//! The folders on the left: what is open, and what is in them.
//!
//! Every folder is listed on a thread of its own, because an external drive
//! that is asleep takes seconds to answer, and must not hold up the others.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use culler_core::subfolders;

/// How often to look for volumes that came or went.
const VOLUMES_INTERVAL: Duration = Duration::from_secs(2);

const GONE: &str = "This folder is not available.";

pub const PRIVACY_HINT: &str = "macOS may be blocking access. You can allow it in \
    System Settings > Privacy & Security > Files and Folders.";

/// A folder at the top of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub path: PathBuf,
    pub name: String,
}

impl Root {
    fn holds(&self, path: &Path) -> bool {
        // Other volumes are inside a folder of the startup disk, but not on it.
        let is_other_volume = self.path == Path::new("/") && path.starts_with("/Volumes");
        path.starts_with(&self.path) && !is_other_volume
    }
}

/// Gives the mounted volumes. It may take long.
pub type ListVolumes = Arc<dyn Fn() -> Vec<Root> + Send + Sync>;
type Wake = Arc<dyn Fn() + Send + Sync>;

enum News {
    /// The number is that of the request.
    Folder(PathBuf, u64, Result<Vec<PathBuf>, String>),
    Volumes(Vec<Root>),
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
    volumes: Vec<Root>,
    nodes: HashMap<PathBuf, Node>,
    /// How many requests to list a folder were made.
    requests: u64,
    /// The folder that is to become visible, until its volume is there.
    revealing: Option<PathBuf>,
    news: Receiver<News>,
    sender: Sender<News>,
    wake: Wake,
    /// Ends the thread that looks for volumes, when dropped.
    _stop: Sender<()>,
}

/// One line of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Section(&'static str),
    Folder {
        path: PathBuf,
        name: String,
        depth: usize,
        is_open: bool,
        /// False once it is known to have no subfolders.
        can_open: bool,
    },
    /// Why a folder cannot be listed, or that it is still being listed.
    Note {
        text: String,
        depth: usize,
    },
}

impl Tree {
    /// `places` are the folders that are always there. `wake` is called, from
    /// any thread, when there is something to `poll`.
    pub fn new(places: Vec<Root>, volumes: ListVolumes, wake: Wake) -> Self {
        let (sender, news) = unbounded();
        let (stop, stopped) = unbounded::<()>();
        let (to, wake_window) = (sender.clone(), Arc::clone(&wake));
        thread::spawn(move || {
            let mut known = Vec::new();
            loop {
                let now = volumes();
                if now != known {
                    known.clone_from(&now);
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
            volumes: Vec::new(),
            nodes: HashMap::new(),
            requests: 0,
            revealing: None,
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
                        node.listing = Some(listing);
                    }
                }
                News::Volumes(volumes) => {
                    // Which folders are open is remembered, for when it returns.
                    let mut returned = Vec::new();
                    for (path, node) in &mut self.nodes {
                        let is_on = |volumes: &[Root]| volumes.iter().any(|root| root.holds(path));
                        match (is_on(&self.volumes), is_on(&volumes)) {
                            (true, false) => {
                                node.awaited = None;
                                node.listing = Some(Err(GONE.into()));
                            }
                            (false, true) if node.is_open => returned.push(path.clone()),
                            _ => {}
                        }
                    }
                    self.volumes = volumes;
                    for path in returned {
                        self.list(&path);
                    }
                    if let Some(path) = self.revealing.take() {
                        self.reveal(&path);
                    }
                }
            }
        }
    }

    /// Opens the folders above `path`, so that it can be seen.
    pub fn reveal(&mut self, path: &Path) {
        let roots = self.places.iter().chain(&self.volumes);
        let above = roots.filter(|root| root.holds(path));
        let Some(root) = above.max_by_key(|root| root.path.as_os_str().len()) else {
            self.revealing = Some(path.to_owned());
            return;
        };
        let root = root.path.clone();
        for folder in path.ancestors().skip(1) {
            if !folder.starts_with(&root) {
                break;
            }
            self.set_open(folder, true);
        }
    }

    pub fn set_open(&mut self, path: &Path, is_open: bool) {
        let node = self.nodes.entry(path.to_owned()).or_default();
        node.is_open = is_open;
        if is_open {
            self.list(path);
        }
    }

    /// Lists the open folders again, as they may have changed.
    pub fn refresh(&mut self) {
        let open = self.nodes.iter().filter(|(_, node)| node.is_open);
        for path in open.map(|(path, _)| path.clone()).collect::<Vec<_>>() {
            self.list(&path);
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
            let listing = subfolders(&path).map_err(|error| explain(&error));
            let _ = sender.send(News::Folder(path, request, listing));
            wake();
        });
    }

    /// The lines to show, with `favorites` first.
    pub fn rows(&self, favorites: &[PathBuf]) -> Vec<Row> {
        let mut rows = Vec::new();
        let pinned: Vec<_> = favorites
            .iter()
            .map(|path| Root {
                path: path.clone(),
                name: name(path),
            })
            .collect();
        for (title, roots) in [
            ("Favorites", &pinned),
            ("Places", &self.places),
            ("Volumes", &self.volumes),
        ] {
            if !roots.is_empty() {
                rows.push(Row::Section(title));
            }
            for root in roots {
                self.add_rows(&mut rows, &root.path, root.name.clone(), 0);
            }
        }
        rows
    }

    fn add_rows(&self, rows: &mut Vec<Row>, path: &Path, name_shown: String, depth: usize) {
        let node = self.nodes.get(path);
        let listing = node.and_then(|node| node.listing.as_ref());
        let is_open = node.is_some_and(|node| node.is_open);
        rows.push(Row::Folder {
            path: path.to_owned(),
            name: name_shown,
            depth,
            is_open,
            can_open: !matches!(listing, Some(Ok(folders)) if folders.is_empty()),
        });
        if !is_open {
            return;
        }
        let depth = depth + 1;
        match listing {
            Some(Ok(folders)) => {
                for folder in folders {
                    self.add_rows(rows, folder, name(folder), depth);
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

pub fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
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
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;
    use std::time::Instant;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(60);

    fn root(path: &Path) -> Root {
        Root {
            path: path.to_owned(),
            name: name(path),
        }
    }

    fn no_volumes() -> ListVolumes {
        Arc::new(Vec::new)
    }

    #[track_caller]
    fn until(tree: &mut Tree, favorites: &[PathBuf], is_done: impl Fn(&[Row]) -> bool) -> Vec<Row> {
        let start = Instant::now();
        loop {
            tree.poll();
            let rows = tree.rows(favorites);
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
                Row::Section(title) => (0, title),
                Row::Folder { name, depth, .. } => (*depth, name),
                Row::Note { text, depth } => (*depth, text),
            }
        }
        rows.iter().map(line).collect()
    }

    #[test]
    fn folders_are_listed_when_opened() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("B/inside")).unwrap();
        fs::create_dir_all(home.path().join("a")).unwrap();
        fs::create_dir_all(home.path().join(".hidden")).unwrap();
        let mut tree = Tree::new(vec![root(home.path())], no_volumes(), Arc::new(|| {}));
        assert_eq!(tree.rows(&[]).len(), 2);
        assert!(tree.nodes.is_empty(), "nothing is read before it is needed");

        tree.set_open(home.path(), true);
        let rows = tree.rows(&[]);
        assert_eq!(names(&rows)[2], (1, "Loading…"));
        let rows = until(&mut tree, &[], |rows| rows.len() == 4);
        assert_eq!(names(&rows)[2..], [(1, "a"), (1, "B")]);

        // A folder without subfolders loses its arrow once that is known.
        tree.set_open(&home.path().join("a"), true);
        until(&mut tree, &[], |rows| {
            matches!(
                &rows[2],
                Row::Folder {
                    can_open: false,
                    ..
                }
            )
        });
        // What was created since is found by a refresh.
        fs::create_dir(home.path().join("c")).unwrap();
        tree.refresh();
        until(&mut tree, &[], |rows| rows.len() == 5);
        tree.set_open(home.path(), false);
        assert_eq!(tree.rows(&[]).len(), 2);
    }

    #[test]
    fn the_last_folder_and_favorites_can_be_seen() {
        let home = tempfile::tempdir().unwrap();
        let shoot = home.path().join("2026/Été d'or");
        fs::create_dir_all(&shoot).unwrap();
        let mut tree = Tree::new(vec![root(home.path())], no_volumes(), Arc::new(|| {}));
        tree.reveal(&shoot);
        let favorites = [shoot];
        let rows = until(&mut tree, &favorites, |rows| rows.len() == 6);
        let title = name(home.path());
        assert_eq!(
            names(&rows),
            [
                (0, "Favorites"),
                (0, "Été d'or"),
                (0, "Places"),
                (0, title.as_str()),
                (1, "2026"),
                (2, "Été d'or"),
            ]
        );
    }

    #[test]
    fn a_folder_that_cannot_be_read_says_why() {
        let home = tempfile::tempdir().unwrap();
        let secret = home.path().join("secret");
        fs::create_dir(&secret).unwrap();
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
        let mut tree = Tree::new(vec![root(&secret)], no_volumes(), Arc::new(|| {}));
        tree.set_open(&secret, true);
        let rows = until(
            &mut tree,
            &[],
            |rows| matches!(&rows[2], Row::Note { text, .. } if text != "Loading…"),
        );
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(names(&rows)[2].1.contains("Privacy & Security"));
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
        // The last folder is on a drive that is connected later.
        tree.reveal(&shoot);
        assert_eq!(tree.rows(&[]), []);
        *mounted.lock().unwrap() = vec![root(drive.path())];
        until(&mut tree, &[], |rows| names(rows).contains(&(1, "shoot")));
        // A favorite on it says that it is gone.
        let favorites = [drive.path().to_owned()];
        mounted.lock().unwrap().clear();
        until(&mut tree, &[], <[Row]>::is_empty);
        let rows = tree.rows(&favorites);
        assert_eq!(names(&rows)[2], (1, "This folder is not available."));
        // When it returns, the same folders are open, with what is in them now.
        fs::create_dir(drive.path().join("another")).unwrap();
        *mounted.lock().unwrap() = vec![root(drive.path())];
        until(&mut tree, &[], |rows| {
            let names = names(rows);
            names.contains(&(1, "shoot")) && names.contains(&(1, "another"))
        });
    }
}
