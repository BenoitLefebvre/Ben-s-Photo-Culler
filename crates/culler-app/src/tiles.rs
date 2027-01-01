//! Large images on the graphics chip, in squares of which only those on screen
//! are sent.
//!
//! The chip refuses textures above a certain size, and a whole photo takes
//! hundreds of megabytes. It also mixes only four pixels, which is too few to
//! shrink an image to less than half. So there are levels, each with half the
//! size of the one before.

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use culler_image::PixelBuf;
use eframe::egui::{
    Color32, ColorImage, Context, Mesh, Painter, Rect, TextureHandle, TextureOptions, pos2,
};

/// The side of a tile in its own pixels, without the edge it shares.
const SIDE: u32 = 1024;
/// How long to prepare tiles in one frame, if there are several. The window
/// must not stop for them.
const TIME: Duration = Duration::from_millis(5);
const DEEPEST: u32 = 5;

/// The level for an image drawn at `factor` physical pixels for each of its own.
fn level_for(factor: f32) -> u32 {
    let halvings = (1.0 / factor).log2().floor();
    halvings.clamp(0.0, DEEPEST as f32) as u32
}

struct Set {
    source: Weak<PixelBuf>,
    level: u32,
    tiles: HashMap<(u32, u32), TextureHandle>,
    /// Everything on screen was there once. Before that, nothing of it is drawn,
    /// so that the photo becomes sharp all at once.
    is_shown: bool,
}

/// The tiles of one image.
pub struct Tiles {
    side: u32,
    current: Option<Set>,
    /// Of another level, until the current one is there.
    earlier: Option<Set>,
}

impl Default for Tiles {
    fn default() -> Self {
        Self {
            side: SIDE,
            current: None,
            earlier: None,
        }
    }
}

impl Tiles {
    /// Sends the tiles of `image` that are in `visible`, given as fractions of
    /// the image, and frees the others. `all_at_once` sends all in this frame,
    /// else another one is requested. Returns whether all are there.
    pub fn update(
        &mut self,
        ctx: &Context,
        image: &Arc<PixelBuf>,
        factor: f32,
        visible: Rect,
        all_at_once: bool,
    ) -> bool {
        let level = level_for(factor);
        let is_same = |set: &Set| std::ptr::eq(set.source.as_ptr(), Arc::as_ptr(image));
        if !matches!(&self.current, Some(set) if is_same(set) && set.level == level) {
            let new = Set {
                source: Arc::downgrade(image),
                level,
                tiles: HashMap::new(),
                is_shown: false,
            };
            let old = self.current.replace(new);
            if let Some(old) = old.filter(|old| old.is_shown) {
                self.earlier = Some(old);
            }
        }
        self.earlier.take_if(|set| !is_same(set));
        let set = self.current.as_mut().expect("it was just set");

        let side = self.side;
        let covered = side << level;
        let last = |length: u32| (length.max(1) - 1) / covered;
        let place = |fraction: f32, length: u32| {
            ((fraction * length as f32 / covered as f32).max(0.0) as u32).min(last(length))
        };
        let columns = place(visible.left(), image.width)..=place(visible.right(), image.width);
        let rows = place(visible.top(), image.height)..=place(visible.bottom(), image.height);
        // One more on each side, for going back and forth.
        set.tiles.retain(|(column, row), _| {
            let near = |at: u32, range: &std::ops::RangeInclusive<u32>| {
                at + 1 >= *range.start() && at <= range.end() + 1
            };
            near(*column, &columns) && near(*row, &rows)
        });
        let start = Instant::now();
        let mut sent = 0;
        for row in rows {
            for column in columns.clone() {
                if set.tiles.contains_key(&(column, row)) {
                    continue;
                }
                if sent > 0 && !all_at_once && start.elapsed() > TIME {
                    ctx.request_repaint();
                    return false;
                }
                let mut pixels = tile(image, side, level, column, row);
                crate::platform::for_display(&mut pixels);
                let texture = ctx.load_texture("part of a photo", pixels, TextureOptions::LINEAR);
                set.tiles.insert((column, row), texture);
                sent += 1;
            }
        }
        set.is_shown = true;
        self.earlier = None;
        true
    }

    /// Draws what is there of `image` over `rect`, the place of all of it.
    pub fn paint(&self, painter: &Painter, image: &Arc<PixelBuf>, rect: Rect) {
        let painter = painter.with_clip_rect(painter.clip_rect().intersect(rect));
        for set in self.earlier.iter().chain(&self.current) {
            if !set.is_shown {
                continue;
            }
            for (&(column, row), texture) in &set.tiles {
                let [width, height] = texture.resolution().map(|side| side as u32 - 2);
                let corner = |column: u32, row: u32, x: u32, y: u32| {
                    let at = |tile: u32, more: u32| ((tile * self.side + more) << set.level) as f32;
                    let x = at(column, x) / image.width as f32;
                    let y = at(row, y) / image.height as f32;
                    rect.min + rect.size() * pos2(x, y).to_vec2()
                };
                let place = Rect::from_min_max(
                    corner(column, row, 0, 0),
                    corner(column, row, width, height),
                );
                let size = texture.resolution_vec2();
                let inside = Rect::from_min_max(
                    pos2(1.0 / size.x, 1.0 / size.y),
                    pos2(1.0 - 1.0 / size.x, 1.0 - 1.0 / size.y),
                );
                // Not `Painter::image`, whose soft edges would show between
                // tiles.
                let mut mesh = Mesh::with_texture(texture.id());
                mesh.add_rect_with_uv(place, inside, Color32::WHITE);
                painter.add(mesh);
            }
        }
    }

    pub fn clear(&mut self) {
        self.current = None;
        self.earlier = None;
    }

    /// The memory of its textures.
    pub fn bytes(&self) -> usize {
        let sets = self.current.iter().chain(&self.earlier);
        let textures = sets.flat_map(|set| set.tiles.values());
        textures.map(TextureHandle::byte_size).sum()
    }

    /// Whether something of it is drawn.
    pub fn is_shown(&self) -> bool {
        let mut sets = self.current.iter().chain(&self.earlier);
        sets.any(|set| set.is_shown)
    }

    /// How many textures it holds.
    pub fn count(&self) -> usize {
        let sets = self.current.iter().chain(&self.earlier);
        sets.map(|set| set.tiles.len()).sum()
    }
}

/// One tile of `side`, with one more pixel of its neighbors on each side, so
/// that no seam shows where the chip mixes pixels. At the edge of the image, the
/// last ones are repeated.
fn tile(image: &PixelBuf, side: u32, level: u32, column: u32, row: u32) -> ColorImage {
    let step = 1_usize << level;
    let (width, height) = (image.width as usize, image.height as usize);
    let side = side as usize;
    // Where the source pixels of each pixel of the tile begin.
    let starts = |tile: u32, length: usize| -> Vec<usize> {
        let (start, all) = (tile as usize * side, length.div_ceil(step));
        let end = (start + side).min(all);
        let edge = [start.saturating_sub(1)].into_iter().chain(start..end);
        edge.chain([end.min(all - 1)]).map(|at| at * step).collect()
    };
    let (across, down) = (starts(column, width), starts(row, height));
    let mut pixels = Vec::with_capacity(across.len() * down.len());
    if step == 1 {
        for &y in &down {
            let line = image.rgb[y * width * 3..][..width * 3].as_chunks::<3>().0;
            pixels.extend(across.iter().map(|&x| {
                let [r, g, b] = line[x];
                Color32::from_rgb(r, g, b)
            }));
        }
        return ColorImage::new([across.len(), down.len()], pixels);
    }
    let count = (step * step) as u32;
    let mut sums = vec![[0_u32; 3]; across.len()];
    for &y in &down {
        sums.fill([0; 3]);
        for y in y..y + step {
            let line = &image.rgb[y.min(height - 1) * width * 3..][..width * 3];
            let line = line.as_chunks::<3>().0;
            for (sum, &x) in sums.iter_mut().zip(&across) {
                for x in x..x + step {
                    let pixel = line[x.min(width - 1)];
                    for (sum, value) in sum.iter_mut().zip(pixel) {
                        *sum += u32::from(value);
                    }
                }
            }
        }
        pixels.extend(sums.iter().map(|sum| {
            let [r, g, b] = sum.map(|sum| ((sum + count / 2) / count) as u8);
            Color32::from_rgb(r, g, b)
        }));
    }
    ColorImage::new([across.len(), down.len()], pixels)
}

#[cfg(test)]
mod tests {
    use eframe::egui::Pos2;

    use super::*;

    const ALL: Rect = Rect {
        min: Pos2::ZERO,
        max: pos2(1.0, 1.0),
    };

    fn image(width: u32, height: u32) -> Arc<PixelBuf> {
        let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        Arc::new(PixelBuf {
            width,
            height,
            rgb: pixels
                .flat_map(|(x, y)| [(x % 251) as u8, (y % 241) as u8, (x / 251) as u8])
                .collect(),
        })
    }

    fn small() -> Tiles {
        Tiles {
            side: 100,
            ..Tiles::default()
        }
    }

    #[test]
    fn the_level_leaves_at_least_the_pixels_on_screen() {
        for (factor, level) in [
            (8.0, 0),
            (1.0, 0),
            (0.51, 0),
            (0.5, 1),
            (0.26, 1),
            (0.25, 2),
            (0.0001, DEEPEST),
        ] {
            assert_eq!(level_for(factor), level, "{factor}");
        }
    }

    #[test]
    fn a_tile_has_its_pixels_and_an_edge_of_its_neighbors() {
        let image = image(1500, 1100);
        let color = |x: u32, y: u32| {
            let at = (y * 1500 + x) as usize * 3;
            Color32::from_rgb(image.rgb[at], image.rgb[at + 1], image.rgb[at + 2])
        };
        let second = tile(&image, 1024, 0, 1, 1);
        assert_eq!(second.resolution(), [1500 - 1024 + 2, 1100 - 1024 + 2]);
        let row = second.width();
        assert_eq!(second.pixels()[0], color(1023, 1023));
        assert_eq!(second.pixels()[row + 1], color(1024, 1024));
        assert_eq!(second.pixels()[row + row - 1], color(1499, 1024));
        let first = tile(&image, 1024, 0, 0, 0);
        assert_eq!(first.resolution(), [1026, 1026]);
        assert_eq!(first.pixels()[0], color(0, 0));
        assert_eq!(first.pixels()[1026 * 1026 - 1], color(1024, 1024));
    }

    #[test]
    fn a_deeper_level_mixes_pixels_up_to_an_odd_edge() {
        let source = PixelBuf {
            width: 3,
            height: 2,
            rgb: [10, 20, 60, 30, 40, 80]
                .iter()
                .flat_map(|&v| [v; 3])
                .collect(),
        };
        let half = tile(&source, 1024, 1, 0, 0);
        assert_eq!(half.resolution(), [4, 3]);
        assert_eq!(half.pixels()[4 + 1], Color32::from_gray(25));
        assert_eq!(half.pixels()[4 + 2], Color32::from_gray(70));
    }

    #[test]
    fn only_what_is_on_screen_is_held() {
        let ctx = Context::default();
        let image = image(800, 300);
        let mut tiles = small();
        let part = Rect::from_min_max(pos2(0.0, 0.0), pos2(0.2, 0.2));
        assert!(tiles.update(&ctx, &image, 1.0, part, true));
        assert_eq!(tiles.count(), 2);
        // Four bytes for each pixel.
        let sets = tiles.current.iter();
        let sizes = sets.flat_map(|set| set.tiles.values().map(TextureHandle::resolution));
        let pixels: usize = sizes.map(|[width, height]| width * height).sum();
        assert_eq!(tiles.bytes(), pixels * 4);
        // Far away, the first ones are freed.
        let part = Rect::from_min_max(pos2(0.8, 0.8), pos2(1.0, 1.0));
        assert!(tiles.update(&ctx, &image, 1.0, part, true));
        assert_eq!(tiles.count(), 2);
        assert!(tiles.update(&ctx, &image, 0.2, ALL, true));
        assert_eq!(tiles.count(), 2, "a quarter of the size");
        tiles.clear();
        assert_eq!(tiles.count(), 0);
    }

    #[test]
    fn a_level_stays_until_the_next_one_is_there() {
        let ctx = Context::default();
        let image = image(500, 300);
        let mut tiles = small();
        tiles.update(&ctx, &image, 0.3, ALL, true);
        // At least one tile in each frame, and here surely not all of them.
        let mut frames = 1;
        while !tiles.update(&ctx, &image, 1.0, ALL, false) {
            assert!(tiles.earlier.is_some());
            assert!(!tiles.current.as_ref().unwrap().is_shown);
            frames += 1;
            assert!(frames <= 15);
        }
        assert!(tiles.earlier.is_none());
        assert_eq!(tiles.count(), 15);
        // Another image has nothing to do with this one.
        let other = super::tests::image(500, 300);
        tiles.update(&ctx, &other, 0.3, ALL, false);
        assert!(tiles.earlier.is_none());
    }
}
