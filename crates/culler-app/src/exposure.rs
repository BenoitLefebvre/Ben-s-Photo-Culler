//! What there is to say about the exposure of an image: where it is pure white
//! or pure black, and how bright its pixels are.
//!
//! Every pixel is looked at, on a thread of its own. The window asks in each
//! frame for the images it draws, and draws what is known so far. So nothing
//! waits for this, neither the window nor the workers that make images.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;

use crossbeam_channel::{Receiver, Sender, unbounded};
use culler_develop::{Clip, ClipMask, Histogram, clip_mask, histogram};
use culler_image::PixelBuf;
use eframe::egui::{
    Color32, ColorImage, Context, Mesh, Painter, Rect, TextureFilter, TextureHandle,
    TextureOptions, pos2,
};
use rayon::{ThreadPoolBuilder, prelude::*};

use crate::theme;

/// How many bars the histogram has.
pub(crate) const BARS: usize = 128;
/// How many cells the marks of an image may have. A cell of a larger image
/// stands for several pixels, or the marks would take as much memory as it does.
const MOST: u64 = 12_000_000;
/// The side of a tile in cells, without the edge it shares.
const SIDE: u32 = 256;

pub(crate) struct Found {
    /// How high each bar is for red, green and blue, from 0 to 1.
    pub bars: [[f32; 3]; BARS],
    /// How much of the image is pure white and pure black, from 0 to 1.
    pub white: f32,
    pub black: f32,
    marks: Marks,
}

/// Colors for what is pure white or pure black. Where there is none of it, there
/// is no tile, which is most of nearly every photo.
struct Marks {
    /// Of the image, in pixels.
    size: (u32, u32),
    /// How many pixels a tile covers, across and down.
    covered: u32,
    tiles: Vec<Tile>,
}

struct Tile {
    column: u32,
    row: u32,
    cells: Cells,
}

enum Cells {
    /// All are alike, as in a black background.
    Same(Color32),
    /// With one more on each side, those of the neighbors.
    Each(Arc<ColorImage>),
}

fn look_at(image: &PixelBuf) -> Found {
    let mask = clip_mask(image);
    let counts = histogram(image);
    let count = |clip: Clip| {
        let found = mask.pixels.par_iter().filter(|&&pixel| pixel == clip);
        found.count() as f32 / mask.pixels.len().max(1) as f32
    };
    Found {
        bars: bars(&counts),
        white: count(Clip::Highlight),
        black: count(Clip::Shadow),
        marks: marks(&mask, MOST),
    }
}

/// The root of each count, so that little of something can be seen beside much of
/// something else. Pure white and black do not count for the scale: a black
/// background would leave nothing of the rest. The bars are smoothed, because
/// edits stretch the levels, and some are left without a pixel.
fn bars(counts: &Histogram) -> [[f32; 3]; BARS] {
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

fn marks(mask: &ClipMask, most: u64) -> Marks {
    let (width, height) = (mask.width, mask.height);
    let mut step = 1;
    while u64::from(width / step) * u64::from(height / step) > most {
        step += 1;
    }
    let covered = SIDE * step;
    let places: Vec<_> = (0..height.div_ceil(covered))
        .flat_map(|row| (0..width.div_ceil(covered)).map(move |column| (column, row)))
        .collect();
    let tile = |(column, row): (u32, u32)| {
        let cells = cells(mask, step, column, row)?;
        Some(Tile { column, row, cells })
    };
    Marks {
        size: (width, height),
        covered,
        tiles: places.into_par_iter().filter_map(tile).collect(),
    }
}

/// The colors of one tile. `None` if there is nothing to mark.
fn cells(mask: &ClipMask, step: u32, column: u32, row: u32) -> Option<Cells> {
    let (width, height) = (mask.width, mask.height);
    let covered = SIDE * step;
    let (left, top) = (column * covered, row * covered);
    let (right, bottom) = ((left + covered).min(width), (top + covered).min(height));
    let line = |y: u32, from: u32, to: u32| {
        &mask.pixels[(y * width + from) as usize..(y * width + to) as usize]
    };
    let first = mask.pixels[(top * width + left) as usize];
    let is_same = (top..bottom).all(|y| line(y, left, right).iter().all(|&clip| clip == first));
    if is_same {
        return (first != Clip::None).then(|| Cells::Same(color(first)));
    }
    let cell = |x: u32, y: u32| {
        if step == 1 {
            return color(line(y, x, x + 1)[0]);
        }
        let (x_end, y_end) = ((x + step).min(width), (y + step).min(height));
        let mut sum = [0_u32; 4];
        for y in y..y_end {
            for &clip in line(y, x, x_end) {
                for (sum, value) in sum.iter_mut().zip(color(clip).to_array()) {
                    *sum += u32::from(value);
                }
            }
        }
        let count = (x_end - x) * (y_end - y);
        let [r, g, b, a] = sum.map(|sum| (sum / count) as u8);
        Color32::from_rgba_premultiplied(r, g, b, a)
    };
    let starts = |from: u32, to: u32, length: u32| -> Vec<u32> {
        let last = (length - 1) / step * step;
        let edge = [from.saturating_sub(step)].into_iter();
        edge.chain((from..to).step_by(step as usize))
            .chain([(from + covered).min(last)])
            .collect()
    };
    let (across, down) = (starts(left, right, width), starts(top, bottom, height));
    let mut pixels = Vec::with_capacity(across.len() * down.len());
    for &y in &down {
        pixels.extend(across.iter().map(|&x| cell(x, y)));
    }
    let image = ColorImage::new([across.len(), down.len()], pixels);
    Some(Cells::Each(Arc::new(image)))
}

fn color(clip: Clip) -> Color32 {
    match clip {
        Clip::None => Color32::TRANSPARENT,
        Clip::Highlight => theme::PURE_WHITE,
        Clip::Shadow => theme::PURE_BLACK,
    }
}

struct Entry {
    source: Weak<PixelBuf>,
    found: Option<Arc<Found>>,
    /// The tiles sent to the graphics chip, by their number.
    textures: HashMap<usize, TextureHandle>,
    last_asked: u64,
    last_painted: u64,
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

type Report = (usize, Arc<Found>);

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
    pub fn get(&mut self, image: &Arc<PixelBuf>) -> Option<Arc<Found>> {
        let key = Arc::as_ptr(image) as usize;
        let entry = self.entries.entry(key).or_insert_with(|| Entry {
            source: Arc::downgrade(image),
            found: None,
            textures: HashMap::new(),
            last_asked: 0,
            last_painted: 0,
        });
        let is_first = entry.last_asked < self.frame;
        entry.last_asked = self.frame;
        if entry.found.is_none() && is_first {
            self.wanted.push(Arc::downgrade(image));
        }
        entry.found.clone()
    }

    /// Marks what is pure white and pure black in `image`, which is drawn over
    /// `rect`. Returns whether that is known already.
    pub fn paint(
        &mut self,
        ctx: &Context,
        painter: &Painter,
        image: &Arc<PixelBuf>,
        rect: Rect,
    ) -> bool {
        let Some(found) = self.get(image) else {
            return false;
        };
        let Some(entry) = self.entries.get_mut(&(Arc::as_ptr(image) as usize)) else {
            return false;
        };
        entry.last_painted = self.frame;
        let marks = &found.marks;
        let painter = painter.with_clip_rect(painter.clip_rect().intersect(rect));
        let mut plain = Mesh::default();
        for (number, tile) in marks.tiles.iter().enumerate() {
            let place = marks.place(tile, rect);
            if !place.intersects(painter.clip_rect()) {
                entry.textures.remove(&number);
                continue;
            }
            let cells = match &tile.cells {
                Cells::Same(color) => {
                    plain.add_colored_rect(place, *color);
                    continue;
                }
                Cells::Each(cells) => cells,
            };
            // As large as they are when enlarged: each mark is for one pixel.
            let options = TextureOptions {
                magnification: TextureFilter::Nearest,
                ..TextureOptions::LINEAR
            };
            let texture = entry.textures.entry(number);
            let texture =
                texture.or_insert_with(|| ctx.load_texture("exposure", Arc::clone(cells), options));
            let size = texture.resolution_vec2();
            let inside = Rect::from_min_max(
                pos2(1.0 / size.x, 1.0 / size.y),
                pos2(1.0 - 1.0 / size.x, 1.0 - 1.0 / size.y),
            );
            let mut mesh = Mesh::with_texture(texture.id());
            mesh.add_rect_with_uv(place, inside, Color32::WHITE);
            painter.add(mesh);
        }
        painter.add(plain);
        true
    }

    /// To be called after the last `get` of each frame. Forgets what it did not
    /// ask for.
    pub fn end_frame(&mut self) {
        let frame = self.frame;
        self.entries.retain(|_, entry| {
            if entry.last_painted < frame {
                entry.textures.clear();
            }
            entry.last_asked == frame && entry.source.strong_count() > 0
        });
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

impl Marks {
    /// Where a tile is if the image is drawn over `rect`.
    fn place(&self, tile: &Tile, rect: Rect) -> Rect {
        let at = |column: u32, row: u32| {
            let x = (column * self.covered).min(self.size.0) as f32 / self.size.0 as f32;
            let y = (row * self.covered).min(self.size.1) as f32 / self.size.1 as f32;
            rect.min + rect.size() * pos2(x, y).to_vec2()
        };
        Rect::from_min_max(at(tile.column, tile.row), at(tile.column + 1, tile.row + 1))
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
            Some(threads) => threads.install(|| look_at(&image)),
            None => look_at(&image),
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

    const WHITE: Clip = Clip::Highlight;
    const BLACK: Clip = Clip::Shadow;

    fn image(width: u32, height: u32, value: impl Fn(u32, u32) -> u8) -> Arc<PixelBuf> {
        let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        Arc::new(PixelBuf {
            width,
            height,
            rgb: pixels.flat_map(|(x, y)| [value(x, y); 3]).collect(),
        })
    }

    fn mask(width: u32, height: u32, clip: impl Fn(u32, u32) -> Clip) -> ClipMask {
        let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        ClipMask {
            width,
            height,
            pixels: pixels.map(|(x, y)| clip(x, y)).collect(),
        }
    }

    #[test]
    fn the_shares_and_the_bars_are_those_of_the_image() {
        // Half is black, a quarter white, the rest at 100 and a little at 200.
        let found = look_at(&image(100, 100, |x, y| match x {
            0..50 => 0,
            50..75 => 255,
            99 if y < 25 => 200,
            _ => 100,
        }));
        assert_eq!((found.white, found.black), (0.25, 0.5));
        assert_eq!(found.bars[50], [1.0; 3]);
        assert_eq!(found.bars[0], [1.0; 3], "no higher than the space");
        let [little, ..] = found.bars[100];
        assert!((0.05..0.2).contains(&little), "{little}");
        assert_eq!(found.bars[80], [0.0; 3]);
        let nothing = look_at(&PixelBuf::default());
        assert_eq!((nothing.white, nothing.black), (0.0, 0.0));
    }

    #[test]
    fn only_tiles_with_something_to_mark_are_made() {
        // One white pixel in the second tile, and the third is all black.
        let found = marks(
            &mask(SIDE * 4, 100, |x, y| match x / SIDE {
                1 if (x, y) == (SIDE + 5, 7) => WHITE,
                2 => BLACK,
                _ => Clip::None,
            }),
            MOST,
        );
        let columns: Vec<_> = found.tiles.iter().map(|tile| tile.column).collect();
        assert_eq!(columns, [1, 2]);
        let Cells::Each(cells) = &found.tiles[0].cells else {
            panic!("they are not all the same");
        };
        assert_eq!(cells.resolution(), [SIDE as usize + 2, 102]);
        let row = cells.width();
        for (at, color) in cells.pixels().iter().enumerate() {
            // The last one across is the first of the black tile.
            let expected = match (at % row, at / row) {
                (6, 8) => theme::PURE_WHITE,
                (x, _) if x == row - 1 => theme::PURE_BLACK,
                _ => Color32::TRANSPARENT,
            };
            assert_eq!(*color, expected, "{at}");
        }
        assert!(matches!(found.tiles[1].cells, Cells::Same(color) if color == theme::PURE_BLACK));
    }

    #[test]
    fn a_large_image_has_fewer_cells_and_the_same_places() {
        // An odd size, and white at the left only.
        let found = marks(
            &mask(1001, 701, |x, _| if x < 301 { WHITE } else { Clip::None }),
            80_000,
        );
        assert_eq!(found.covered, SIDE * 3);
        let rect = Rect::from_min_size(pos2(10.0, 20.0), eframe::egui::vec2(1001.0, 701.0));
        assert_eq!(found.tiles.len(), 1);
        let place = found.place(&found.tiles[0], rect);
        assert_eq!(
            (place.min, place.max),
            (rect.min, pos2(10.0 + 768.0, 20.0 + 701.0))
        );
        let Cells::Each(cells) = &found.tiles[0].cells else {
            panic!("they are not all the same");
        };
        let color = |x: usize| cells.pixels()[cells.width() + 1 + x];
        assert_eq!(color(99), theme::PURE_WHITE);
        // One of three pixels.
        assert_eq!(color(100).a(), theme::PURE_WHITE.a() / 3);
        assert_eq!(color(101), Color32::TRANSPARENT);
    }

    #[test]
    fn each_image_is_looked_at_once_and_forgotten_when_no_longer_asked_for() {
        let ctx = Context::default();
        let mut exposures = Exposures::new(|| ());
        let images = [image(50, 50, |_, _| 255), image(50, 50, |_, _| 0)];
        let start = Instant::now();
        loop {
            exposures.begin_frame();
            let found = images.each_ref().map(|image| exposures.get(image));
            exposures.end_frame();
            if let [Some(first), Some(second)] = found {
                assert_eq!((first.white, second.white), (1.0, 0.0));
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(20));
            thread::sleep(Duration::from_millis(1));
        }
        assert!(exposures.shared.lock().wanted.is_empty());
        exposures.begin_frame();
        let painter = Painter::new(
            ctx.clone(),
            eframe::egui::LayerId::background(),
            Rect::EVERYTHING,
        );
        let rect = Rect::from_min_size(pos2(0.0, 0.0), eframe::egui::vec2(9.0, 9.0));
        assert!(exposures.paint(&ctx, &painter, &images[0], rect));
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
            threads.install(|| look_at(&image));
            println!("{width} x {height}: {:?}", start.elapsed());
        }
    }
}
