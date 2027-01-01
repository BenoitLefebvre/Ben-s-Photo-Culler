//! Marks on what is pure white and pure black in a photo.
//!
//! The worker that makes an image finds them, in the picture that it is about to
//! edit: cropped and turned like the image, but with the light that the camera
//! recorded. They stay with the image, so nothing is decoded for them.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use culler_develop::{Clip, ClipMask, clip_mask};
use culler_image::PixelBuf;
use eframe::egui::{
    Color32, ColorImage, Context, Mesh, Painter, Rect, TextureFilter, TextureHandle,
    TextureOptions, pos2,
};
use rayon::prelude::*;

use crate::textures::UPLOAD_LIMIT;
use crate::theme;

/// The side of a tile in pixels, without the edge it shares.
const SIDE: u32 = 256;

/// Colors for what is pure white or pure black. Where there is none of it, there
/// is no tile, which is most of nearly every photo.
#[derive(Debug, PartialEq)]
pub(crate) struct Marks {
    /// How much of the picture is pure white and pure black, from 0 to 1.
    pub white: f32,
    pub black: f32,
    tiles: Tiles<Arc<ColorImage>>,
}

#[derive(Debug, PartialEq)]
struct Tiles<T> {
    /// Of the picture, in pixels.
    size: (u32, u32),
    tiles: Vec<Tile<T>>,
}

#[derive(Debug, PartialEq)]
struct Tile<T> {
    column: u32,
    row: u32,
    cells: Cells<T>,
}

#[derive(Debug, PartialEq)]
enum Cells<T> {
    /// All are alike, as in a black background.
    Same(Color32),
    /// One for each pixel, with one more on each side, those of the neighbors.
    Each(T),
}

/// Four pixels in each byte.
struct Quarters {
    size: [usize; 2],
    bytes: Vec<u8>,
}

/// [`Marks`] in little memory.
pub(crate) struct Packed {
    white: f32,
    black: f32,
    tiles: Tiles<Quarters>,
}

impl Marks {
    pub fn of(picture: &PixelBuf) -> Self {
        let mask = clip_mask(picture);
        let share = |clip: Clip| {
            let found = mask.pixels.par_iter().filter(|&&pixel| pixel == clip);
            found.count() as f32 / mask.pixels.len().max(1) as f32
        };
        Self {
            white: share(Clip::Highlight),
            black: share(Clip::Shadow),
            tiles: tiles(&mask),
        }
    }

    /// How much memory they take.
    pub fn bytes(&self) -> usize {
        self.tiles.bytes(|cells| size_of_val(cells.pixels()))
    }

    pub fn pack(&self) -> Packed {
        Packed {
            white: self.white,
            black: self.black,
            tiles: self.tiles.map(|cells| Quarters::new(cells)),
        }
    }
}

impl Packed {
    pub fn bytes(&self) -> usize {
        self.tiles.bytes(|cells| cells.bytes.len())
    }

    pub fn unpack(&self) -> Marks {
        Marks {
            white: self.white,
            black: self.black,
            tiles: self.tiles.map(|cells| Arc::new(cells.image())),
        }
    }
}

impl<T: Sync> Tiles<T> {
    fn map<U: Send>(&self, change: impl Fn(&T) -> U + Sync) -> Tiles<U> {
        let tiles = self.tiles.par_iter().map(|tile| Tile {
            column: tile.column,
            row: tile.row,
            cells: match &tile.cells {
                Cells::Same(color) => Cells::Same(*color),
                Cells::Each(cells) => Cells::Each(change(cells)),
            },
        });
        Tiles {
            size: self.size,
            tiles: tiles.collect(),
        }
    }

    fn bytes(&self, of: impl Fn(&T) -> usize) -> usize {
        let of_tile = |tile: &Tile<T>| match &tile.cells {
            Cells::Same(_) => 0,
            Cells::Each(cells) => of(cells),
        };
        size_of_val(self.tiles.as_slice()) + self.tiles.iter().map(of_tile).sum::<usize>()
    }

    /// Where a tile is if the picture is drawn over `rect`.
    fn place(&self, tile: &Tile<T>, rect: Rect) -> Rect {
        let at = |column: u32, row: u32| {
            let x = (column * SIDE).min(self.size.0) as f32 / self.size.0 as f32;
            let y = (row * SIDE).min(self.size.1) as f32 / self.size.1 as f32;
            rect.min + rect.size() * pos2(x, y).to_vec2()
        };
        Rect::from_min_max(at(tile.column, tile.row), at(tile.column + 1, tile.row + 1))
    }
}

const COLORS: [Color32; 3] = [Color32::TRANSPARENT, theme::PURE_WHITE, theme::PURE_BLACK];

impl Quarters {
    fn new(cells: &ColorImage) -> Self {
        let number = |color: &Color32| COLORS.iter().position(|c| c == color).unwrap_or(0) as u8;
        let four = |four: &[Color32]| {
            let numbers = four.iter().map(number).enumerate();
            numbers.fold(0, |byte, (at, number)| byte | number << (at * 2))
        };
        Self {
            size: cells.resolution(),
            bytes: cells.pixels().chunks(4).map(four).collect(),
        }
    }

    fn image(&self) -> ColorImage {
        let color = |at: usize| {
            let number = self.bytes[at / 4] >> (at % 4 * 2) & 3;
            COLORS[usize::from(number)]
        };
        let count = self.size[0] * self.size[1];
        ColorImage::new(self.size, (0..count).map(color).collect())
    }
}

fn tiles(mask: &ClipMask) -> Tiles<Arc<ColorImage>> {
    let (width, height) = (mask.width, mask.height);
    let places: Vec<_> = (0..height.div_ceil(SIDE))
        .flat_map(|row| (0..width.div_ceil(SIDE)).map(move |column| (column, row)))
        .collect();
    let tile = |(column, row): (u32, u32)| {
        let cells = cells(mask, column, row)?;
        Some(Tile { column, row, cells })
    };
    Tiles {
        size: (width, height),
        tiles: places.into_par_iter().filter_map(tile).collect(),
    }
}

/// The colors of one tile. `None` if there is nothing to mark.
fn cells(mask: &ClipMask, column: u32, row: u32) -> Option<Cells<Arc<ColorImage>>> {
    let (width, height) = (mask.width, mask.height);
    let (left, top) = (column * SIDE, row * SIDE);
    let (right, bottom) = ((left + SIDE).min(width), (top + SIDE).min(height));
    let line = |y: u32| &mask.pixels[(y * width) as usize..][..width as usize];
    let first = line(top)[left as usize];
    let part = left as usize..right as usize;
    let is_same = (top..bottom).all(|y| line(y)[part.clone()].iter().all(|&clip| clip == first));
    if is_same {
        return (first != Clip::None).then(|| Cells::Same(color(first)));
    }
    // At the edge of the picture, its last pixels are repeated.
    let with_neighbors = |from: u32, to: u32, length: u32| {
        [from.saturating_sub(1)]
            .into_iter()
            .chain(from..to)
            .chain([to.min(length - 1)])
    };
    let mut pixels = Vec::with_capacity(((right - left + 2) * (bottom - top + 2)) as usize);
    for y in with_neighbors(top, bottom, height) {
        let line = line(y);
        pixels.extend(with_neighbors(left, right, width).map(|x| color(line[x as usize])));
    }
    let size = [(right - left + 2) as usize, (bottom - top + 2) as usize];
    Some(Cells::Each(Arc::new(ColorImage::new(size, pixels))))
}

fn color(clip: Clip) -> Color32 {
    match clip {
        Clip::None => COLORS[0],
        Clip::Highlight => COLORS[1],
        Clip::Shadow => COLORS[2],
    }
}

/// The marks on the graphics chip.
#[derive(Default)]
pub(crate) struct MarkTextures {
    /// By where the marks are in memory. That is not used again as long as there
    /// is a `Weak` to them.
    entries: HashMap<usize, Entry>,
    frame: u64,
    uploaded: usize,
}

struct Entry {
    _source: Weak<Marks>,
    /// By the number of the tile.
    textures: HashMap<usize, TextureHandle>,
    last_frame: u64,
}

impl MarkTextures {
    /// To be called before the first `paint` of each frame.
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        self.uploaded = 0;
    }

    /// Draws the marks for a photo that is drawn over `rect`. If this frame has
    /// sent enough to the graphics chip, the rest follows in the next.
    pub fn paint(&mut self, ctx: &Context, painter: &Painter, marks: &Arc<Marks>, rect: Rect) {
        let key = Arc::as_ptr(marks) as usize;
        let entry = self.entries.entry(key).or_insert_with(|| Entry {
            _source: Arc::downgrade(marks),
            textures: HashMap::new(),
            last_frame: 0,
        });
        entry.last_frame = self.frame;
        let painter = painter.with_clip_rect(painter.clip_rect().intersect(rect));
        let mut plain = Mesh::default();
        for (number, tile) in marks.tiles.tiles.iter().enumerate() {
            let place = marks.tiles.place(tile, rect);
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
            let is_sent = entry.textures.contains_key(&number);
            if !is_sent {
                if self.uploaded >= UPLOAD_LIMIT {
                    ctx.request_repaint();
                    continue;
                }
                self.uploaded += size_of_val(cells.pixels());
                // As large as they are when enlarged: each mark is for one pixel.
                let options = TextureOptions {
                    magnification: TextureFilter::Nearest,
                    ..TextureOptions::LINEAR
                };
                let texture = ctx.load_texture("marks", Arc::clone(cells), options);
                entry.textures.insert(number, texture);
            }
            let texture = &entry.textures[&number];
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
    }

    /// The memory of its textures.
    pub fn bytes(&self) -> usize {
        let entries = self.entries.values();
        let textures = entries.flat_map(|entry| entry.textures.values());
        textures.map(TextureHandle::byte_size).sum()
    }

    /// To be called after the last `paint` of each frame. Frees what it did not
    /// draw.
    pub fn end_frame(&mut self) {
        let frame = self.frame;
        self.entries.retain(|_, entry| entry.last_frame == frame);
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{LayerId, vec2};

    use super::*;

    fn picture(width: u32, height: u32, value: impl Fn(u32, u32) -> u8) -> PixelBuf {
        let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        PixelBuf {
            width,
            height,
            rgb: pixels.flat_map(|(x, y)| [value(x, y); 3]).collect(),
        }
    }

    /// One white pixel in the second tile, and the third is all black.
    fn example() -> Marks {
        Marks::of(&picture(SIDE * 4, 100, |x, y| match x / SIDE {
            1 if (x, y) == (SIDE + 5, 7) => 255,
            2 => 0,
            _ => 100,
        }))
    }

    fn check(marks: &Marks) {
        assert_eq!((marks.white, marks.black), (1.0 / 102_400.0, 0.25));
        let [first, second] = marks.tiles.tiles.as_slice() else {
            panic!("only where there is something to mark");
        };
        assert_eq!((first.column, second.column), (1, 2));
        assert!(matches!(second.cells, Cells::Same(color) if color == theme::PURE_BLACK));
        let Cells::Each(cells) = &first.cells else {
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
    }

    #[test]
    fn only_tiles_with_something_to_mark_are_made() {
        check(&example());
        let nothing = Marks::of(&PixelBuf::default());
        assert_eq!((nothing.white, nothing.black), (0.0, 0.0));
        assert_eq!(nothing.bytes(), 0);
    }

    #[test]
    fn they_come_out_as_they_were_packed() {
        let marks = example();
        let packed = marks.pack();
        assert!(packed.bytes() * 10 < marks.bytes());
        check(&packed.unpack());
        // Not a multiple of four.
        let odd = Marks::of(&picture(5, 3, |x, _| if x == 4 { 0 } else { 254 }));
        let again = odd.pack().unpack();
        let cells = [&odd, &again].map(|marks| match &marks.tiles.tiles[0].cells {
            Cells::Each(cells) => cells.pixels().to_vec(),
            Cells::Same(_) => panic!("they are not all the same"),
        });
        assert_eq!(cells[0], cells[1]);
        assert_eq!(cells[0][33], theme::PURE_BLACK);
    }

    #[test]
    fn tiles_are_where_their_pixels_are() {
        let marks = Marks::of(&picture(1001, 701, |x, _| if x > 900 { 255 } else { 9 }));
        let rect = Rect::from_min_size(pos2(10.0, 20.0), vec2(1001.0, 701.0));
        let last = marks.tiles.tiles.last().unwrap();
        let place = marks.tiles.place(last, rect);
        assert_eq!((place.min, place.max), (pos2(778.0, 532.0), rect.max));
    }

    #[test]
    fn a_frame_sends_no_more_than_the_limit() {
        // Every tile has some, so all of them have to be sent.
        let marks = Arc::new(Marks::of(&picture(2560, 1700, |x, y| {
            if (x + y) % 9 == 0 { 0 } else { 100 }
        })));
        let ctx = Context::default();
        let painter = Painter::new(ctx.clone(), LayerId::background(), Rect::EVERYTHING);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(2560.0, 1700.0));
        let mut textures = MarkTextures::default();
        let mut sent = 0;
        let mut frames = 0;
        while sent < marks.tiles.tiles.len() {
            textures.begin_frame();
            textures.paint(&ctx, &painter, &marks, rect);
            textures.end_frame();
            let now = textures.entries.values().next().unwrap().textures.len();
            let bytes = textures.uploaded;
            assert!(
                now > sent && bytes < UPLOAD_LIMIT + 258 * 258 * 4,
                "{bytes}"
            );
            (sent, frames) = (now, frames + 1);
        }
        assert!(frames > 1);
        textures.begin_frame();
        textures.end_frame();
        assert!(textures.entries.is_empty());
    }

    #[test]
    #[ignore = "measures: what the marks add to the making of an image"]
    fn how_long_the_marks_take() {
        // Some white in most of the tiles.
        let picture = picture(2560, 1707, |x, y| ((x / 9) ^ (y / 7)) as u8);
        for _ in 0..3 {
            let start = std::time::Instant::now();
            let marks = Marks::of(&picture);
            let found = start.elapsed();
            let packed = marks.pack();
            let packed_after = start.elapsed();
            println!(
                "found in {found:?}, packed after {packed_after:?}, {} and {} bytes",
                marks.bytes(),
                packed.bytes()
            );
        }
    }
}
