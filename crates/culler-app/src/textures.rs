//! Images on the graphics chip.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use culler_core::PhotoId;
use culler_image::PixelBuf;
use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};

use crate::library::{ImageState, Library, Look, Size};

/// How many bytes to send to the graphics chip in one frame, so that scrolling
/// stays smooth. At least one image is always sent.
pub(crate) const UPLOAD_LIMIT: usize = 6_000_000;
/// Beyond this, what was not drawn for longest is freed. Enough for a screen
/// full of small cells and a few more to scroll back to.
const MEMORY_LIMIT: usize = 400_000_000;

struct Entry {
    texture: TextureHandle,
    /// The image it was made from.
    source: Weak<PixelBuf>,
    is_halved: bool,
    last_frame: u64,
}

/// The textures of the photos drawn lately.
#[derive(Default)]
pub struct Textures {
    entries: HashMap<(PhotoId, Size, Look), Entry>,
    frame: u64,
    uploaded: usize,
    /// Whether half the size is enough in the grid.
    halves_grid: bool,
    memory_limit: Option<usize>,
}

impl Textures {
    /// To be called before the first `get` of each frame. `grid_pixels` is the
    /// long side of a thumbnail on screen, in physical pixels.
    pub fn begin_frame(&mut self, grid_pixels: f32) {
        self.frame += 1;
        self.uploaded = 0;
        // The graphics chip mixes only four pixels, which is too few to shrink
        // an image to less than half.
        self.halves_grid = grid_pixels <= 256.0;
    }

    /// The image of a photo as a texture, or `None` if there is none yet. Asks
    /// `library` for it. If this frame has sent enough already, it is the
    /// earlier texture, or none, and another frame is requested.
    pub fn get(
        &mut self,
        ctx: &egui::Context,
        library: &mut Library,
        id: PhotoId,
        size: Size,
        look: Look,
    ) -> Option<TextureHandle> {
        let key = (id, size, look);
        let image = match library.image(id, size, look) {
            ImageState::Ready(image) => Some(image),
            // What was drawn before is still right as far as we know.
            ImageState::Loading | ImageState::Missing => None,
            ImageState::Failed(_) => {
                if library.folder_fault().is_none() {
                    self.entries.remove(&key);
                }
                None
            }
        };
        let is_halved = size == Size::Grid && self.halves_grid;
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_frame = self.frame;
            let is_current = |image: &Arc<PixelBuf>| {
                std::ptr::eq(entry.source.as_ptr(), Arc::as_ptr(image))
                    && entry.is_halved == is_halved
            };
            if image.as_ref().is_none_or(is_current) {
                return Some(entry.texture.clone());
            }
        }
        let image = image?;
        if self.uploaded >= UPLOAD_LIMIT {
            ctx.request_repaint();
            return self.entries.get(&key).map(|entry| entry.texture.clone());
        }
        let pixels = color_image(&image, is_halved);
        self.uploaded += size_of_val(pixels.pixels());
        let texture = ctx.load_texture("photo", pixels, TextureOptions::LINEAR);
        let entry = Entry {
            texture: texture.clone(),
            source: Arc::downgrade(&image),
            is_halved,
            last_frame: self.frame,
        };
        self.entries.insert(key, entry);
        Some(texture)
    }

    /// To be called after the last `get` of each frame. Frees what has not been
    /// drawn for longest, if there is too much together with `others` bytes of
    /// textures that are held elsewhere.
    pub fn end_frame(&mut self, others: usize) {
        let limit = self.memory_limit.unwrap_or(MEMORY_LIMIT);
        let bytes = |entry: &Entry| entry.texture.byte_size();
        let mut total = others + self.entries.values().map(bytes).sum::<usize>();
        if total <= limit {
            return;
        }
        let mut old: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.last_frame < self.frame)
            .map(|(key, entry)| (entry.last_frame, *key, bytes(entry)))
            .collect();
        old.sort_unstable_by_key(|(frame, ..)| *frame);
        for (_, key, bytes) in old {
            if total <= limit {
                break;
            }
            self.entries.remove(&key);
            total -= bytes;
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

fn color_image(image: &PixelBuf, is_halved: bool) -> ColorImage {
    let (width, height) = (image.width as usize, image.height as usize);
    if !is_halved || width < 2 || height < 2 {
        return ColorImage::from_rgb([width, height], &image.rgb);
    }
    let size = [width / 2, height / 2];
    let mut pixels = Vec::with_capacity(size[0] * size[1]);
    for y in 0..size[1] {
        let row = |y: usize| &image.rgb[y * width * 3..][..width * 3];
        let (upper, lower) = (row(2 * y), row(2 * y + 1));
        let (upper, lower) = (upper.as_chunks::<6>().0, lower.as_chunks::<6>().0);
        for (a, b) in upper.iter().zip(lower) {
            let mean = |i: usize| {
                let sum = [a[i], a[i + 3], b[i], b[i + 3]].map(u16::from);
                ((sum.iter().sum::<u16>() + 2) / 4) as u8
            };
            pixels.push(Color32::from_rgb(mean(0), mean(1), mean(2)));
        }
    }
    ColorImage::new(size, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32, value: impl Fn(u32, u32) -> u8) -> PixelBuf {
        let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        PixelBuf {
            width,
            height,
            rgb: pixels.flat_map(|(x, y)| [value(x, y); 3]).collect(),
        }
    }

    #[test]
    fn halving_mixes_four_pixels_and_drops_an_odd_edge() {
        let source = image(5, 3, |x, y| (x * 10 + y * 20) as u8);
        let half = color_image(&source, true);
        assert_eq!(half.resolution(), [2, 1]);
        assert_eq!(half.pixels()[0], Color32::from_gray(15));
        assert_eq!(half.pixels()[1], Color32::from_gray(35));
        assert_eq!(color_image(&source, false).resolution(), [5, 3]);
        assert_eq!(
            color_image(&image(9, 1, |_, _| 7), true).resolution(),
            [9, 1]
        );
    }

    #[test]
    fn what_was_drawn_longest_ago_is_freed_first() {
        let ctx = egui::Context::default();
        let mut textures = Textures {
            // Two images of 10 x 10 pixels.
            memory_limit: Some(800),
            ..Textures::default()
        };
        let pixels = image(10, 10, |_, _| 0);
        for id in 0..4 {
            let texture = ctx.load_texture("", color_image(&pixels, false), TextureOptions::LINEAR);
            let entry = Entry {
                texture,
                source: Weak::new(),
                is_halved: false,
                last_frame: u64::from(id),
            };
            textures
                .entries
                .insert((PhotoId(id), Size::Grid, Look::Edited), entry);
        }
        let left = |textures: &Textures| {
            let mut ids: Vec<_> = textures.entries.keys().map(|(id, ..)| id.0).collect();
            ids.sort_unstable();
            ids
        };
        textures.frame = 3;
        textures.end_frame(0);
        assert_eq!(left(&textures), [2, 3]);
        textures.end_frame(100);
        assert_eq!(left(&textures), [3], "together with other textures");
        let texture = textures.entries[&(PhotoId(3), Size::Grid, Look::Edited)]
            .texture
            .clone();
        let entry = Entry {
            texture,
            source: Weak::new(),
            is_halved: false,
            last_frame: 2,
        };
        textures
            .entries
            .insert((PhotoId(2), Size::Grid, Look::Edited), entry);
        // What is on screen stays, even if it is too much.
        textures.memory_limit = Some(1);
        textures.end_frame(0);
        assert_eq!(left(&textures), [3]);
    }
}
