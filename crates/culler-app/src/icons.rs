//! The icons that the system has for folders and drives.
//!
//! Asking for one can take seconds, if its drive is asleep, or never end, if it
//! is gone. So each drive has a thread of its own, and holds up only itself. One
//! more is for everything reached through links, which can lead to any drive.
//! Most folders have the same icon, which is on the graphics chip only once.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::thread;

use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

use crate::platform;
use crate::tree::Wake;

/// Beyond this, only the icons on screen are kept.
const MEMORY_LIMIT: usize = 64_000_000;
/// How many bytes to send to the graphics chip in one frame.
const UPLOAD_LIMIT: usize = 4_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IconSize {
    /// Of each side, in physical pixels.
    pub pixels: u32,
    /// How many of them make a point. Icons have less detail in the same number
    /// of pixels if these are smaller.
    pub scale: u32,
}

/// Gives the icon of a folder, or `None` if the folder is not there. It is
/// called from several threads and may take long.
pub type IconSource = Arc<dyn Fn(&Path, IconSize) -> Option<ColorImage> + Send + Sync>;

/// The icons that the system shows in its own windows.
pub fn system() -> IconSource {
    Arc::new(platform::icon)
}

type Hash = [u8; 32];

enum News {
    /// The answer, if there is an icon.
    Icon(Request, Option<(Hash, ColorImage)>),
    /// A request that is for the thread for links.
    Link(Request),
}

#[derive(Default)]
struct Entry {
    textures: HashMap<IconSize, Arc<TextureHandle>>,
    /// What need not be asked for again.
    asked: HashSet<IconSize>,
    round: u64,
    last_frame: u64,
}

struct Request {
    folder: PathBuf,
    size: IconSize,
    /// How often the icons of all drives had been refreshed when it was asked.
    round: u64,
}

pub struct Icons {
    source: IconSource,
    spawn: Spawn,
    wake: Wake,
    entries: HashMap<PathBuf, Entry>,
    /// All textures, by what is in them.
    known: HashMap<Hash, Weak<TextureHandle>>,
    drives: HashMap<PathBuf, Thread>,
    links: Thread,
    news: Receiver<News>,
    sender: Sender<News>,
    round: u64,
    frame: u64,
}

impl Icons {
    /// `wake` is called, from any thread, when an icon has arrived.
    pub fn new(source: IconSource, wake: Wake) -> Self {
        let (sender, news) = unbounded();
        Self {
            source,
            spawn,
            wake,
            entries: HashMap::new(),
            known: HashMap::new(),
            drives: HashMap::new(),
            links: Thread::default(),
            news,
            sender,
            round: 0,
            frame: 0,
        }
    }

    /// To be called in each frame before the first `get`.
    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        let mut sent = 0;
        while sent < UPLOAD_LIMIT {
            let Ok(news) = self.news.try_recv() else {
                break;
            };
            match news {
                News::Icon(request, icon) => sent += self.take_in(ctx, &request, icon),
                News::Link(request) => {
                    let worker = self.worker(true);
                    self.links.send(request, worker, self.spawn);
                }
            }
        }
        if !self.news.is_empty() {
            ctx.request_repaint();
        }
        if sent > 0 && self.bytes() > MEMORY_LIMIT {
            let last = self.frame - 1;
            self.entries.retain(|_, entry| entry.last_frame >= last);
        }
    }

    /// Returns how many bytes were sent to the graphics chip.
    fn take_in(
        &mut self,
        ctx: &egui::Context,
        request: &Request,
        icon: Option<(Hash, ColorImage)>,
    ) -> usize {
        let Some(entry) = self.entries.get_mut(&request.folder) else {
            return 0;
        };
        // Without an icon, the earlier one is still the best guess.
        let Some((hash, pixels)) = icon.filter(|_| request.round == entry.round) else {
            return 0;
        };
        let known = self.known.get(&hash).and_then(Weak::upgrade);
        let sent = if known.is_none() {
            size_of_val(pixels.pixels())
        } else {
            0
        };
        let texture = known.unwrap_or_else(|| {
            let texture = ctx.load_texture("icon", pixels, TextureOptions::LINEAR);
            Arc::new(texture)
        });
        self.known.retain(|_, texture| texture.strong_count() > 0);
        self.known.insert(hash, Arc::downgrade(&texture));
        entry.textures.insert(request.size, texture);
        sent
    }

    fn bytes(&self) -> usize {
        let all = self.known.values().filter_map(Weak::upgrade);
        all.map(|texture| texture.byte_size()).sum()
    }

    /// The icon of `folder`, or `None` if there is none yet. It is asked for if
    /// need be, on the thread of its `drive`. Until it is there in this size, it
    /// is one of another size.
    pub fn get(
        &mut self,
        folder: &Path,
        size: IconSize,
        drive: impl FnOnce() -> PathBuf,
    ) -> Option<Arc<TextureHandle>> {
        if !self.entries.contains_key(folder) {
            let entry = Entry {
                round: self.round,
                ..Entry::default()
            };
            self.entries.insert(folder.to_owned(), entry);
        }
        let entry = self.entries.get_mut(folder)?;
        entry.last_frame = self.frame;
        let round = entry.round;
        let is_new = entry.asked.insert(size);
        let exact = entry.textures.get(&size);
        let texture = exact.or_else(|| {
            let others = entry.textures.iter();
            let nearest = others.min_by_key(|(other, _)| other.pixels.abs_diff(size.pixels));
            nearest.map(|(_, texture)| texture)
        });
        let texture = texture.cloned();
        if is_new {
            let folder = folder.to_owned();
            let request = Request {
                folder,
                size,
                round,
            };
            self.ask(drive(), request);
        }
        texture
    }

    fn ask(&mut self, drive: PathBuf, request: Request) {
        let worker = self.worker(false);
        let thread = self.drives.entry(drive).or_default();
        thread.send(request, worker, self.spawn);
    }

    fn worker(&self, is_for_links: bool) -> Worker {
        Worker {
            source: Arc::clone(&self.source),
            news: self.sender.clone(),
            wake: Arc::clone(&self.wake),
            is_for_links,
        }
    }

    /// Asks again for the icons of `volume` and all in it, when it has returned.
    /// Until they are there, the earlier ones are shown. A link can lead to it
    /// from anywhere, so all folders without an icon are asked for as well.
    pub fn refresh(&mut self, volume: &Path) {
        self.round += 1;
        if let Some(thread) = self.drives.get_mut(volume) {
            thread.replace();
        }
        // It may wait for this drive too. What it had yet to answer has no icon,
        // or not in that size, and is asked for again.
        self.links.replace();
        for (folder, entry) in &mut self.entries {
            if folder.starts_with(volume) {
                entry.asked.clear();
                entry.round = self.round;
            } else {
                let textures = &entry.textures;
                entry.asked.retain(|size| textures.contains_key(size));
            }
        }
    }
}

/// Runs something on a new thread. False if there can be no more threads.
type Spawn = fn(Box<dyn FnOnce() + Send>) -> bool;

fn spawn(run: Box<dyn FnOnce() + Send>) -> bool {
    thread::Builder::new().spawn(run).is_ok()
}

/// The thread for one drive, or for all links, once there is one.
#[derive(Default)]
struct Thread {
    requests: Option<Sender<Request>>,
    /// Gone when the thread has ended.
    alive: Weak<()>,
    /// The same for the thread before this one.
    replaced: Weak<()>,
}

impl Thread {
    /// If no thread can be started, the request is lost, and the folder keeps
    /// the plain icon.
    fn send(&mut self, request: Request, worker: Worker, spawn: Spawn) {
        if self.requests.is_none() {
            let (sender, requests) = unbounded();
            let alive = Arc::new(());
            self.alive = Arc::downgrade(&alive);
            let run = move || {
                worker.work(&requests);
                drop(alive);
            };
            self.requests = spawn(Box::new(run)).then_some(sender);
        }
        if let Some(requests) = &self.requests {
            let _ = requests.send(request);
        }
    }

    /// Lets the next request start a new thread, as this one may still wait for
    /// the drive as it was. Not if the one before has not ended either: a drive
    /// that comes and goes must not leave more and more of them.
    fn replace(&mut self) {
        if self.replaced.strong_count() == 0 {
            self.requests = None;
            self.replaced = std::mem::take(&mut self.alive);
        }
    }
}

/// What a thread needs to answer requests.
struct Worker {
    source: IconSource,
    news: Sender<News>,
    wake: Wake,
    is_for_links: bool,
}

impl Worker {
    /// Answers `requests` until their sender is dropped.
    fn work(&self, requests: &Receiver<Request>) {
        let mut waiting = Vec::new();
        loop {
            if waiting.is_empty() {
                let Ok(request) = requests.recv() else {
                    return;
                };
                waiting.push(request);
            }
            loop {
                match requests.try_recv() {
                    Ok(request) => waiting.push(request),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            // The last one first: what was asked for before may be scrolled away.
            let Some(request) = waiting.pop() else {
                continue;
            };
            // A link can lead to a drive that does not answer.
            let news = match !self.is_for_links && has_link(&request.folder) {
                true => News::Link(request),
                false => self.answer(request),
            };
            if self.news.send(news).is_err() {
                return;
            }
            (self.wake)();
        }
    }

    fn answer(&self, request: Request) -> News {
        let icon = (self.source)(&request.folder, request.size).map(|icon| {
            let hash = blake3::hash(icon.as_raw());
            (*hash.as_bytes(), icon)
        });
        News::Icon(request, icon)
    }
}

/// Whether `folder` is a link or reached through one. It follows none.
fn has_link(folder: &Path) -> bool {
    let mut parts: Vec<_> = folder.ancestors().collect();
    parts.reverse();
    // From the top, so that it ends at the first one.
    parts.into_iter().any(Path::is_symlink)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use eframe::egui::Color32;

    use super::*;

    const SMALL: IconSize = IconSize {
        pixels: 16,
        scale: 1,
    };
    const LARGE: IconSize = IconSize {
        pixels: 64,
        scale: 1,
    };

    fn icons(
        source: impl Fn(&Path, IconSize) -> Option<ColorImage> + Send + Sync + 'static,
    ) -> Icons {
        Icons::new(Arc::new(source), Arc::new(|| {}))
    }

    fn gray(size: IconSize, light: u8) -> Option<ColorImage> {
        let side = size.pixels as usize;
        Some(ColorImage::filled([side, side], Color32::from_gray(light)))
    }

    #[track_caller]
    fn until(icons: &mut Icons, ctx: &egui::Context, mut is_done: impl FnMut(&mut Icons) -> bool) {
        let start = Instant::now();
        loop {
            icons.begin_frame(ctx);
            if is_done(icons) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(60));
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn side(icons: &mut Icons, folder: &str, size: IconSize) -> Option<usize> {
        let folder = Path::new(folder);
        // Made up, and outside of /Volumes: the threads look for links on the way.
        let drive = || match folder.starts_with("/drives") {
            true => folder.iter().take(3).collect(),
            false => "/".into(),
        };
        let texture = icons.get(folder, size, drive)?;
        Some(texture.resolution()[0])
    }

    #[test]
    fn a_drive_that_does_not_answer_holds_up_no_other() {
        let ctx = egui::Context::default();
        let (gate, closed) = unbounded::<()>();
        let mut icons = icons(move |folder, size| {
            if folder.starts_with("/drives/asleep") {
                let _ = closed.recv();
            }
            gray(size, 1)
        });
        assert_eq!(side(&mut icons, "/drives/asleep/a", SMALL), None);
        until(&mut icons, &ctx, |icons| {
            let on_disk = side(icons, "/Users", SMALL).is_some();
            side(icons, "/drives/other/a", SMALL).is_some() && on_disk
        });
        assert_eq!(side(&mut icons, "/drives/asleep/a", SMALL), None);
        // When it returns, it is asked anew, even if the old thread still waits.
        icons.refresh(Path::new("/drives/asleep"));
        drop(gate);
        until(&mut icons, &ctx, |icons| {
            side(icons, "/drives/asleep/a", SMALL).is_some()
        });
    }

    #[test]
    fn a_drive_that_comes_and_goes_leaves_few_threads() {
        let ctx = egui::Context::default();
        let (gate, closed) = unbounded::<()>();
        let (asked, was_asked) = unbounded();
        let mut icons = icons(move |_, size| {
            let _ = asked.send(());
            let _ = closed.recv();
            gray(size, 1)
        });
        for number in 0..20 {
            side(&mut icons, "/drives/asleep/a", SMALL);
            if number < 2 {
                was_asked.recv().unwrap();
            }
            icons.refresh(Path::new("/drives/asleep"));
        }
        side(&mut icons, "/drives/asleep/a", SMALL);
        let third = was_asked.recv_timeout(Duration::from_millis(100));
        assert!(third.is_err(), "a third thread has asked");
        drop(gate);
        until(&mut icons, &ctx, |icons| {
            side(icons, "/drives/asleep/a", SMALL).is_some()
        });
    }

    #[test]
    fn without_a_thread_there_is_no_icon_until_one_can_start() {
        let ctx = egui::Context::default();
        let mut icons = icons(|_, size| gray(size, 1));
        icons.spawn = |_| false;
        for name in ["/p/a", "/p/b"] {
            assert_eq!(side(&mut icons, name, SMALL), None);
        }
        icons.begin_frame(&ctx);
        icons.spawn = spawn;
        icons.refresh(Path::new("/drives/any"));
        until(&mut icons, &ctx, |icons| {
            side(icons, "/p/a", SMALL).is_some()
        });
    }

    #[cfg(unix)]
    #[test]
    fn all_links_share_one_thread() {
        let ctx = egui::Context::default();
        let temporary = tempfile::tempdir().unwrap();
        let folder = temporary.path().canonicalize().unwrap();
        let place = folder.join("place");
        std::fs::create_dir(&place).unwrap();
        // One of them is seen through another.
        std::os::unix::fs::symlink(&folder, place.join("back")).unwrap();
        let mut names = vec!["place".to_owned(), "link 0/back/link 1".to_owned()];
        for number in 0..300 {
            let name = format!("link {number}");
            std::os::unix::fs::symlink(&place, folder.join(&name)).unwrap();
            names.push(name);
        }
        let threads = Arc::new(Mutex::new(HashSet::new()));
        let seen = Arc::clone(&threads);
        let mut icons = icons(move |_, size| {
            seen.lock().unwrap().insert(thread::current().id());
            gray(size, 1)
        });
        let paths = names.iter().map(|name| folder.join(name));
        let paths: Vec<_> = paths
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        until(&mut icons, &ctx, |icons| {
            let there = |path: &String| side(icons, path, SMALL).is_some();
            paths.iter().map(there).filter(|is| *is).count() == paths.len()
        });
        assert_eq!(threads.lock().unwrap().len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn links_work_again_when_a_volume_returns() {
        let ctx = egui::Context::default();
        let temporary = tempfile::tempdir().unwrap();
        let folder = temporary.path().canonicalize().unwrap();
        let link = |name: &str| {
            let link = folder.join(name);
            std::os::unix::fs::symlink("/", &link).unwrap();
            link.to_string_lossy().into_owned()
        };
        let (stuck, other) = (link("stuck"), link("other"));
        let (gate, closed) = unbounded::<()>();
        let (asked, was_asked) = unbounded();
        let mut icons = icons(move |folder, size| {
            if folder.ends_with("stuck") {
                let _ = asked.send(());
                let _ = closed.recv();
            }
            gray(size, 1)
        });
        side(&mut icons, &stuck, SMALL);
        until(&mut icons, &ctx, |_| was_asked.try_recv().is_ok());
        icons.refresh(Path::new("/drives/any"));
        until(&mut icons, &ctx, |icons| {
            side(icons, &other, SMALL).is_some()
        });
        drop(gate);
        until(&mut icons, &ctx, |icons| {
            side(icons, &stuck, SMALL).is_some()
        });
    }

    #[test]
    fn a_folder_without_an_icon_is_asked_again_when_any_volume_returns() {
        let ctx = egui::Context::default();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let list = Arc::clone(&asked);
        let mut icons = icons(move |folder, size| {
            let mut asked = list.lock().unwrap();
            asked.push(folder.to_owned());
            // At first, one has none.
            let is_first = asked.iter().filter(|other| *other == folder).count() == 1;
            let has_none = is_first && folder.ends_with("late");
            (!has_none).then(|| gray(size, 1)).flatten()
        });
        until(&mut icons, &ctx, |icons| {
            let late = side(icons, "/p/late", SMALL);
            let other = side(icons, "/p/other", SMALL);
            other.is_some() && late.is_none() && asked.lock().unwrap().len() == 2
        });
        icons.refresh(Path::new("/drives/share"));
        until(&mut icons, &ctx, |icons| {
            side(icons, "/p/other", SMALL);
            side(icons, "/p/late", SMALL).is_some()
        });
        assert_eq!(asked.lock().unwrap().len(), 3, "the other one was not");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_leads_nowhere_holds_up_no_other_folder() {
        let ctx = egui::Context::default();
        let temporary = tempfile::tempdir().unwrap();
        let folder = temporary.path().canonicalize().unwrap();
        let link = folder.join("link");
        std::os::unix::fs::symlink("/", &link).unwrap();
        let (gate, closed) = unbounded::<()>();
        let (asked, was_asked) = unbounded();
        let slow = link.clone();
        let mut icons = icons(move |folder, size| {
            if folder.starts_with(&slow) {
                let _ = asked.send(());
                let _ = closed.recv();
            }
            gray(size, 1)
        });
        let inside = link.join("a").to_string_lossy().into_owned();
        let beside = folder.to_string_lossy().into_owned();
        assert_eq!(side(&mut icons, &inside, SMALL), None);
        until(&mut icons, &ctx, |_| was_asked.try_recv().is_ok());
        until(&mut icons, &ctx, |icons| {
            side(icons, &beside, SMALL).is_some()
        });
        drop(gate);
        until(&mut icons, &ctx, |icons| {
            side(icons, &inside, SMALL).is_some()
        });
    }

    #[test]
    fn an_icon_is_asked_for_once_and_again_when_its_volume_returns() {
        let ctx = egui::Context::default();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let list = Arc::clone(&asked);
        let mut icons = icons(move |folder, size| {
            let mut asked = list.lock().unwrap();
            asked.push(folder.to_owned());
            // The second time, there is no answer.
            (asked.len() < 3).then(|| gray(size, 1)).flatten()
        });
        let folders = ["/drives/x/a", "/drives/y/a"];
        until(&mut icons, &ctx, |icons| {
            folders.map(|folder| side(icons, folder, SMALL)) == [Some(16); 2]
        });
        assert_eq!(asked.lock().unwrap().len(), 2);
        icons.refresh(Path::new("/drives/x"));
        until(&mut icons, &ctx, |icons| {
            let shown = folders.map(|folder| side(icons, folder, SMALL));
            assert_eq!(shown, [Some(16); 2], "the earlier one stays");
            asked.lock().unwrap().len() == 3
        });
        assert_eq!(asked.lock().unwrap()[2], Path::new("/drives/x/a"));
    }

    #[test]
    fn equal_icons_are_stored_once() {
        let ctx = egui::Context::default();
        let mut icons = icons(|folder, size| gray(size, u8::from(folder.ends_with("own"))));
        let names: Vec<_> = (0..300).map(|i| format!("/p/{i}")).collect();
        until(&mut icons, &ctx, |icons| {
            let there = |name: &String| side(icons, name, LARGE).is_some();
            names.iter().map(there).filter(|is| *is).count() == names.len()
        });
        until(&mut icons, &ctx, |icons| {
            side(icons, "/p/own", LARGE).is_some()
        });
        assert_eq!(icons.bytes(), 2 * 64 * 64 * 4);
        // Another size stands in until the right one is there.
        assert_eq!(side(&mut icons, "/p/1", SMALL), Some(64));
        until(&mut icons, &ctx, |icons| {
            side(icons, "/p/1", SMALL) == Some(16)
        });
    }
}
