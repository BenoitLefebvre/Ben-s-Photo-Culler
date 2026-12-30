//! The icons that the system has for folders and drives.
//!
//! Asking for one can take seconds, if its drive is asleep, or never end, if it
//! is gone. So each drive has a thread of its own, and holds up only itself.
//! Most folders have the same icon, which is on the graphics chip only once.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::thread;

use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};

use crate::platform;
use crate::tree::{Wake, drive_of};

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

struct News {
    folder: PathBuf,
    size: IconSize,
    /// How often the icons of all drives had been refreshed when it was asked.
    round: u64,
    icon: Option<(Hash, ColorImage)>,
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
    round: u64,
}

pub struct Icons {
    source: IconSource,
    wake: Wake,
    entries: HashMap<PathBuf, Entry>,
    /// All textures, by what is in them.
    known: HashMap<Hash, Weak<TextureHandle>>,
    drives: HashMap<PathBuf, Sender<Request>>,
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
            wake,
            entries: HashMap::new(),
            known: HashMap::new(),
            drives: HashMap::new(),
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
            sent += self.take_in(ctx, news);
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
    fn take_in(&mut self, ctx: &egui::Context, news: News) -> usize {
        let Some(entry) = self.entries.get_mut(&news.folder) else {
            return 0;
        };
        // Without an icon, the earlier one is still the best guess.
        let Some((hash, pixels)) = news.icon.filter(|_| news.round == entry.round) else {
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
        entry.textures.insert(news.size, texture);
        sent
    }

    fn bytes(&self) -> usize {
        let all = self.known.values().filter_map(Weak::upgrade);
        all.map(|texture| texture.byte_size()).sum()
    }

    /// The icon of `folder`, or `None` if there is none yet. It is asked for if
    /// need be. Until it is there in this size, it is one of another size.
    pub fn get(&mut self, folder: &Path, size: IconSize) -> Option<Arc<TextureHandle>> {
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
            self.ask(folder, size, round);
        }
        texture
    }

    fn ask(&mut self, folder: &Path, size: IconSize, round: u64) {
        let drive = drive_of(folder).to_owned();
        let requests = self.drives.entry(drive).or_insert_with(|| {
            let (sender, requests) = unbounded();
            let (source, news) = (Arc::clone(&self.source), self.sender.clone());
            let wake = Arc::clone(&self.wake);
            thread::spawn(move || work(&requests, &source, &news, &wake));
            sender
        });
        let folder = folder.to_owned();
        let _ = requests.send(Request {
            folder,
            size,
            round,
        });
    }

    /// Asks again for the icons of `volume` and all in it, when it has returned.
    /// Until they are there, the earlier ones are shown.
    pub fn refresh(&mut self, volume: &Path) {
        self.round += 1;
        // The thread may still wait for the drive as it was.
        let drive = drive_of(volume);
        self.drives.remove(drive);
        for (folder, entry) in &mut self.entries {
            if folder.starts_with(volume) {
                entry.asked.clear();
                entry.round = self.round;
            } else if drive_of(folder) == drive {
                // What that thread has not answered yet is lost.
                let textures = &entry.textures;
                entry.asked.retain(|size| textures.contains_key(size));
            }
        }
    }
}

fn work(requests: &Receiver<Request>, source: &IconSource, news: &Sender<News>, wake: &Wake) {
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
        let Some(Request {
            folder,
            size,
            round,
        }) = waiting.pop()
        else {
            continue;
        };
        let icon = source(&folder, size).map(|icon| {
            let hash = blake3::hash(icon.as_raw());
            (*hash.as_bytes(), icon)
        });
        let answer = News {
            folder,
            size,
            round,
            icon,
        };
        if news.send(answer).is_err() {
            return;
        }
        wake();
    }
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
        let texture = icons.get(Path::new(folder), size)?;
        Some(texture.resolution()[0])
    }

    #[test]
    fn a_drive_that_does_not_answer_holds_up_no_other() {
        let ctx = egui::Context::default();
        let (gate, closed) = unbounded::<()>();
        let mut icons = icons(move |folder, size| {
            if folder.starts_with("/Volumes/asleep") {
                let _ = closed.recv();
            }
            gray(size, 1)
        });
        assert_eq!(side(&mut icons, "/Volumes/asleep/a", SMALL), None);
        until(&mut icons, &ctx, |icons| {
            let on_disk = side(icons, "/Users", SMALL).is_some();
            side(icons, "/Volumes/other/a", SMALL).is_some() && on_disk
        });
        assert_eq!(side(&mut icons, "/Volumes/asleep/a", SMALL), None);
        // When it returns, it is asked anew, even if the old thread still waits.
        let count = icons.drives.len();
        icons.refresh(Path::new("/Volumes/asleep"));
        assert_eq!(icons.drives.len(), count - 1);
        drop(gate);
        until(&mut icons, &ctx, |icons| {
            side(icons, "/Volumes/asleep/a", SMALL).is_some()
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
        let folders = ["/Volumes/x/a", "/Volumes/y/a"];
        until(&mut icons, &ctx, |icons| {
            folders.map(|folder| side(icons, folder, SMALL)) == [Some(16); 2]
        });
        assert_eq!(asked.lock().unwrap().len(), 2);
        icons.refresh(Path::new("/Volumes/x"));
        until(&mut icons, &ctx, |icons| {
            let shown = folders.map(|folder| side(icons, folder, SMALL));
            assert_eq!(shown, [Some(16); 2], "the earlier one stays");
            asked.lock().unwrap().len() == 3
        });
        assert_eq!(asked.lock().unwrap()[2], Path::new("/Volumes/x/a"));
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
