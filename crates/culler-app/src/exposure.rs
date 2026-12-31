//! How bright the pixels of an image are.
//!
//! Every pixel is looked at, on a thread of its own. The window asks in each
//! frame for the images it describes, and draws what is known so far. So nothing
//! waits for this, neither the window nor the workers that make images.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;

use crossbeam_channel::{Receiver, Sender, unbounded};
use culler_develop::{Histogram, histogram};
use culler_image::PixelBuf;
use rayon::ThreadPoolBuilder;

/// How many bars the histogram has.
pub(crate) const BARS: usize = 128;

/// How high each bar is for red, green and blue, from 0 to 1.
pub(crate) type Bars = [[f32; 3]; BARS];

/// The root of each count, so that little of something can be seen beside much of
/// something else. Pure white and black do not count for the scale: a black
/// background would leave nothing of the rest. The bars are smoothed, because
/// edits stretch the levels, and some are left without a pixel.
fn bars(counts: &Histogram) -> Bars {
    let channels = [&counts.red, &counts.green, &counts.blue];
    let pairs = channels.map(|channel| {
        let level = |level: usize| match level {
            0 | 255 => 0.0,
            level => channel[level] as f32,
        };
        let pair = |bar: usize| level(bar * 2) + level(bar * 2 + 1);
        let last = BARS - 1;
        let smooth = |bar: usize| {
            let (before, after) = (bar.saturating_sub(1), (bar + 1).min(last));
            (pair(before) + 2.0 * pair(bar) + pair(after)) / 4.0
        };
        std::array::from_fn::<f32, BARS, _>(smooth)
    });
    let greatest = pairs.iter().flatten().copied().fold(1.0, f32::max);
    std::array::from_fn(|bar| {
        std::array::from_fn(|channel| {
            let pure = match bar {
                0 => channels[channel][0],
                _ if bar == BARS - 1 => channels[channel][255],
                _ => 0,
            };
            let count = pairs[channel][bar].max(pure as f32);
            (count / greatest).sqrt().min(1.0)
        })
    })
}

struct Entry {
    source: Weak<PixelBuf>,
    found: Option<Arc<Bars>>,
    last_asked: u64,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    /// What the last frame wanted, the most important first.
    wanted: Vec<Weak<PixelBuf>>,
    /// The image being looked at.
    current: Option<usize>,
    is_closed: bool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

type Report = (usize, Arc<Bars>);

/// What is known of the images drawn lately.
pub(crate) struct Exposures {
    /// By where the image is in memory. That is not used again as long as there is
    /// a `Weak` to it.
    entries: HashMap<usize, Entry>,
    /// What this frame asked for and does not know yet.
    wanted: Vec<Weak<PixelBuf>>,
    shared: Arc<Shared>,
    reports: Receiver<Report>,
    frame: u64,
}

impl Exposures {
    /// `wake` is called, from another thread, when there is something new.
    pub fn new(wake: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            changed: Condvar::new(),
        });
        let (sender, reports) = unbounded();
        let work_for = Arc::clone(&shared);
        thread::spawn(move || work(&work_for, &sender, wake));
        Self {
            entries: HashMap::new(),
            wanted: Vec::new(),
            shared,
            reports,
            frame: 0,
        }
    }

    /// To be called before the first `get` of each frame.
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        self.take_reports();
    }

    fn take_reports(&mut self) {
        for (key, found) in self.reports.try_iter() {
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.found = Some(found);
            }
        }
    }

    /// What is known of `image`. If that is nothing yet, it will be, as long as
    /// each frame asks. What is asked for first is done first.
    pub fn get(&mut self, image: &Arc<PixelBuf>) -> Option<Arc<Bars>> {
        let key = Arc::as_ptr(image) as usize;
        let entry = self.entries.entry(key).or_insert_with(|| Entry {
            source: Arc::downgrade(image),
            found: None,
            last_asked: 0,
        });
        let is_first = entry.last_asked < self.frame;
        entry.last_asked = self.frame;
        if entry.found.is_none() && is_first {
            self.wanted.push(Arc::downgrade(image));
        }
        entry.found.clone()
    }

    /// To be called after the last `get` of each frame. Forgets what it did not
    /// ask for.
    pub fn end_frame(&mut self) {
        let frame = self.frame;
        self.entries
            .retain(|_, entry| entry.last_asked == frame && entry.source.strong_count() > 0);
        let shared = Arc::clone(&self.shared);
        let mut state = shared.lock();
        // While this holds the lock, the thread cannot say that it is done with an
        // image. Before it says so, it reports, so none is done twice.
        self.take_reports();
        let entries = &self.entries;
        state.wanted = std::mem::take(&mut self.wanted);
        let current = state.current;
        state.wanted.retain(|image| {
            let key = image.as_ptr() as usize;
            let is_known = entries.get(&key).is_none_or(|entry| entry.found.is_some());
            !is_known && current != Some(key)
        });
        if !state.wanted.is_empty() {
            self.shared.changed.notify_one();
        }
    }
}

impl Drop for Exposures {
    fn drop(&mut self) {
        self.shared.lock().is_closed = true;
        self.shared.changed.notify_one();
    }
}

fn work(shared: &Shared, reports: &Sender<Report>, wake: impl Fn()) {
    // Few of its own, so that this takes none from those that make images. Without
    // them it still works, on those that all share.
    let threads = ThreadPoolBuilder::new().num_threads(2).build().ok();
    let mut state = shared.lock();
    loop {
        if state.is_closed {
            return;
        }
        if state.wanted.is_empty() {
            let waited = shared.changed.wait(state);
            state = waited.unwrap_or_else(PoisonError::into_inner);
            continue;
        }
        let next = state.wanted.remove(0);
        // Else it is no longer in memory.
        let Some(image) = next.upgrade() else {
            continue;
        };
        let key = next.as_ptr() as usize;
        state.current = Some(key);
        drop(state);
        let found = Arc::new(match &threads {
            Some(threads) => threads.install(|| bars(&histogram(&image))),
            None => bars(&histogram(&image)),
        });
        // Before the window hears of it: it may be the last to hold the image.
        drop(image);
        let is_heard = reports.send((key, found)).is_ok();
        state = shared.lock();
        state.current = None;
        if is_heard {
            wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn image(width: u32, height: u32, value: impl Fn(u32, u32) -> u8) -> Arc<PixelBuf> {
        let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        Arc::new(PixelBuf {
            width,
            height,
            rgb: pixels.flat_map(|(x, y)| [value(x, y); 3]).collect(),
        })
    }

    #[test]
    fn the_bars_are_those_of_the_image() {
        // Half is black, a quarter white, the rest at 100 and a little at 200.
        let found = bars(&histogram(&image(100, 100, |x, y| match x {
            0..50 => 0,
            50..75 => 255,
            99 if y < 25 => 200,
            _ => 100,
        })));
        assert_eq!(found[50], [1.0; 3]);
        assert_eq!(found[0], [1.0; 3], "no higher than the space");
        let [little, ..] = found[100];
        assert!((0.05..0.2).contains(&little), "{little}");
        assert_eq!(found[80], [0.0; 3]);
        assert_eq!(bars(&histogram(&PixelBuf::default())), [[0.0; 3]; BARS]);
    }

    #[test]
    fn each_image_is_looked_at_once_and_forgotten_when_no_longer_asked_for() {
        let mut exposures = Exposures::new(|| ());
        let images = [image(50, 50, |_, _| 255), image(50, 50, |_, _| 0)];
        let start = Instant::now();
        loop {
            exposures.begin_frame();
            let found = images.each_ref().map(|image| exposures.get(image));
            exposures.end_frame();
            if let [Some(first), Some(second)] = found {
                assert_eq!((first[0], first[BARS - 1]), ([0.0; 3], [1.0; 3]));
                assert_eq!((second[0], second[BARS - 1]), ([1.0; 3], [0.0; 3]));
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(20));
            thread::sleep(Duration::from_millis(1));
        }
        assert!(exposures.shared.lock().wanted.is_empty());
        exposures.begin_frame();
        exposures.get(&images[0]);
        exposures.end_frame();
        assert_eq!(exposures.entries.len(), 1);
        exposures.begin_frame();
        exposures.end_frame();
        assert!(exposures.entries.is_empty());
        assert_eq!(Arc::strong_count(&images[0]), 1);
    }

    #[test]
    #[ignore = "measures: how long an image takes on the two threads"]
    fn how_long_an_image_takes() {
        let threads = ThreadPoolBuilder::new().num_threads(2).build().unwrap();
        for (width, height) in [(2560, 1707), (8192, 5464), (11648, 8736)] {
            let image = image(width, height, |x, y| ((x / 9) ^ (y / 7)) as u8);
            let start = Instant::now();
            threads.install(|| bars(&histogram(&image)));
            println!("{width} x {height}: {:?}", start.elapsed());
        }
    }
}
