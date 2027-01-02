//! Images on the graphics chip.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};

use culler_core::PhotoId;
use culler_image::PixelBuf;
use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};
use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};

use crate::library::{ImageState, Library, Look, Size};

/// How many bytes to send to the graphics chip in one frame, so that scrolling
/// stays smooth. At least one image is always sent.
pub(crate) const UPLOAD_LIMIT: usize = 6_000_000;
/// Beyond this, what was not drawn for longest is freed. Enough for a screen
/// full of small cells and a few more to scroll back to.
const MEMORY_LIMIT: usize = 400_000_000;
/// The long side of `Kind::Middle`. A screen full of them stays well within the limit.
const MIDDLE: u32 = 1280;
/// How many images of 2560 pixels to ask for at a time, so that thumbnails that are
/// scrolled to soon need not wait for all of them.
const AT_A_TIME: usize = 2;
/// The same for those developed from the RAW, which are made one by one anyway.
const DEVELOPED_AT_A_TIME: usize = 1;
/// The graphics chip mixes only four pixels, which is too few to shrink an image to
/// less than half. Up to this size on screen, half a grid image is enough.
const HALF: f32 = 256.0;

/// Which pixels a texture has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Of(Size),
    /// Half of `Size::Grid`.
    Half,
    /// Made from `Size::Large`.
    Middle,
}

impl Kind {
    /// What can stand in for this one until it is there.
    fn other(self) -> Option<Self> {
        match self {
            Self::Of(Size::Grid) => Some(Self::Half),
            Self::Half => Some(Self::Of(Size::Grid)),
            _ => None,
        }
    }
}

/// What a picture needs that is too large on screen for `Size::Grid`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fine {
    Middle,
    /// All of `Size::Large`.
    Whole,
}

impl Fine {
    fn kind(self) -> Kind {
        match self {
            Self::Middle => Kind::Middle,
            Self::Whole => Kind::Of(Size::Large),
        }
    }
}

struct Entry {
    texture: TextureHandle,
    /// The image it was made from.
    source: Weak<PixelBuf>,
    /// The state of the photo that it shows, if it was made by `refine`.
    revision: Option<u64>,
    /// Whether that was developed from the RAW. Only known if made by `refine`.
    is_developed: bool,
    last_frame: u64,
}

/// The textures of the photos drawn lately.
#[derive(Default)]
pub struct Textures {
    entries: HashMap<(PhotoId, Kind, Look), Entry>,
    frame: u64,
    uploaded: usize,
    /// Whether half the size is enough in the grid.
    halves_grid: bool,
    /// Images that `refine` has asked for and nobody else had.
    asked: HashSet<PhotoId>,
    /// Of this frame: how many of those are still to come, and whether a texture was
    /// made from one.
    awaited: usize,
    developing: usize,
    has_refined: bool,
    memory_limit: Option<usize>,
}

impl Textures {
    /// To be called before the first `get` of each frame. `grid_pixels` is the
    /// long side of a thumbnail on screen, in physical pixels.
    pub fn begin_frame(&mut self, grid_pixels: f32) {
        self.frame += 1;
        self.uploaded = 0;
        self.awaited = 0;
        self.developing = 0;
        self.has_refined = false;
        self.halves_grid = grid_pixels <= HALF;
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
        let kind = match size {
            Size::Grid if self.halves_grid => Kind::Half,
            _ => Kind::Of(size),
        };
        self.get_kind(ctx, library, id, size, kind, look)
    }

    /// The thumbnail of a photo that is `pixels` long on screen, whatever the others
    /// in the grid are. Else like `get`.
    pub fn thumbnail(
        &mut self,
        ctx: &egui::Context,
        library: &mut Library,
        id: PhotoId,
        look: Look,
        pixels: f32,
    ) -> Option<TextureHandle> {
        let kind = match pixels <= HALF {
            true => Kind::Half,
            false => Kind::Of(Size::Grid),
        };
        self.get_kind(ctx, library, id, Size::Grid, kind, look)
    }

    /// What `refine` has made of this photo as it is now. Asks for nothing.
    pub fn refined(
        &mut self,
        library: &Library,
        id: PhotoId,
        look: Look,
        fine: Fine,
    ) -> Option<TextureHandle> {
        let now = library.image_revision(id)?;
        let entry = self.entries.get_mut(&(id, fine.kind(), look))?;
        if entry.revision != Some(now) {
            return None;
        }
        entry.last_frame = self.frame;
        Some(entry.texture.clone())
    }

    /// Makes what `refined` gives, from an image that is asked for here. Only a few are
    /// asked for at a time, and one texture is made in a frame, so this is to be called
    /// in every frame, for what matters most first.
    pub fn refine(
        &mut self,
        ctx: &egui::Context,
        library: &mut Library,
        id: PhotoId,
        look: Look,
        fine: Fine,
    ) {
        let now = library.image_revision(id);
        let made = self.entries.get(&(id, fine.kind(), look));
        let made = made.filter(|entry| entry.revision.is_some() && entry.revision == now);
        let (is_made, is_final) = made.map_or((false, false), |it| (true, it.is_developed));
        if is_final {
            return;
        }
        let is_developed = library.is_shown_developed(id, Size::Large, look);
        // A quick one would take the developed thumbnail's place with other colors.
        let is_late = is_made || library.is_shown_developed(id, Size::Grid, look);
        if is_late && !is_developed {
            if look != Look::Original && library.is_put_off(id) {
                return;
            }
            let has_room = self.developing < DEVELOPED_AT_A_TIME;
            let is_better_coming = look != Look::Original
                && library.awaits_developed(id, Size::Large)
                && (!has_room || library.develop_large(id));
            if is_better_coming && has_room {
                self.developing += 1;
                self.asked.insert(id);
            }
            if is_made || is_better_coming {
                return;
            }
        }
        if self.awaited >= AT_A_TIME {
            return;
        }
        let Some(image) = library.current_image(id, Size::Large, look) else {
            // While the new one is made, this is the one from before a change. It is so as
            // well if there will be no new one, and then nothing is awaited.
            let state = library.image(id, Size::Large, look);
            if matches!(state, ImageState::Loading | ImageState::Ready(_))
                && !library.has_failed(id, Size::Large, look)
            {
                self.asked.insert(id);
                self.awaited += 1;
            }
            return;
        };
        if self.has_refined || self.uploaded >= UPLOAD_LIMIT {
            ctx.request_repaint();
            return;
        }
        self.has_refined = true;
        let mut pixels = match fine {
            Fine::Middle => middle(&image),
            Fine::Whole => color_image(&image, false),
        };
        crate::platform::for_display(&mut pixels);
        self.uploaded += size_of_val(pixels.pixels());
        let entry = Entry {
            texture: ctx.load_texture("photo", pixels, TextureOptions::LINEAR),
            source: Arc::downgrade(&image),
            revision: library.image_revision(id),
            is_developed,
            last_frame: self.frame,
        };
        self.entries.insert((id, fine.kind(), look), entry);
        // Twenty times as large as a thumbnail, and it would take the place of those.
        if self.asked.remove(&id) {
            library.let_go(id, Size::Large, look);
        }
        ctx.request_repaint();
    }

    /// How many bytes the textures have, and how many of them are of the middle size.
    /// For tests.
    #[doc(hidden)]
    pub fn held(&self) -> (usize, usize) {
        let bytes = self.entries.values().map(|entry| entry.texture.byte_size());
        let middle = self.entries.keys().filter(|key| key.1 == Kind::Middle);
        (bytes.sum(), middle.count())
    }

    /// For tests.
    #[doc(hidden)]
    pub fn told(&self) -> Vec<String> {
        let told = |(key, entry): (&(PhotoId, Kind, Look), &Entry)| {
            format!("{key:?} {:?} {}", entry.revision, entry.is_developed)
        };
        let mut all: Vec<_> = self.entries.iter().map(told).collect();
        all.sort();
        all
    }

    fn get_kind(
        &mut self,
        ctx: &egui::Context,
        library: &mut Library,
        id: PhotoId,
        size: Size,
        kind: Kind,
        look: Look,
    ) -> Option<TextureHandle> {
        let key = (id, kind, look);
        let other = kind.other().map(|other| (id, other, look));
        let image = match library.image(id, size, look) {
            ImageState::Ready(image) => Some(image),
            // What was drawn before is still right as far as we know.
            ImageState::Loading | ImageState::Missing => None,
            ImageState::Failed(_) => {
                if library.folder_fault().is_none() {
                    self.entries.remove(&key);
                    other.map(|other| self.entries.remove(&other));
                }
                None
            }
        };
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_frame = self.frame;
            let is_current =
                |image: &Arc<PixelBuf>| std::ptr::eq(entry.source.as_ptr(), Arc::as_ptr(image));
            if image.as_ref().is_none_or(is_current) {
                return Some(entry.texture.clone());
            }
        }
        let keys = [Some(key), other];
        let mut earlier = keys
            .iter()
            .flatten()
            .filter_map(|key| self.entries.get(key));
        let earlier = earlier.next().map(|entry| entry.texture.clone());
        let Some(image) = image else {
            return earlier;
        };
        if self.uploaded >= UPLOAD_LIMIT {
            ctx.request_repaint();
            return earlier;
        }
        let mut pixels = color_image(&image, kind == Kind::Half);
        crate::platform::for_display(&mut pixels);
        self.uploaded += size_of_val(pixels.pixels());
        let texture = ctx.load_texture("photo", pixels, TextureOptions::LINEAR);
        let entry = Entry {
            texture: texture.clone(),
            source: Arc::downgrade(&image),
            revision: None,
            is_developed: false,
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
        self.asked.clear();
    }
}

/// The pixels of `Kind::Middle`.
fn middle(image: &PixelBuf) -> ColorImage {
    // Most of them have just twice as many.
    match image.width.max(image.height) == 2 * MIDDLE {
        true => color_image(image, true),
        false => color_image(&shrunk(image, MIDDLE), false),
    }
}

/// The image with a long side of `most` pixels, or as it is if it has no more.
fn shrunk(image: &PixelBuf, most: u32) -> PixelBuf {
    let long = image.width.max(image.height);
    let to = |side: u32| ((side * most + long / 2) / long).max(1);
    let (width, height) = (to(image.width), to(image.height));
    let source = ImageRef::new(image.width, image.height, &image.rgb, PixelType::U8x3);
    let Some(source) = source.ok().filter(|_| long > most) else {
        return image.clone();
    };
    let mut out = Image::new(width, height, PixelType::U8x3);
    // The mean of the pixels is what is seen of them anyway.
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Box));
    Resizer::new()
        .resize(&source, &mut out, &options)
        .expect("both have pixels of the same type");
    PixelBuf {
        width,
        height,
        rgb: out.into_vec(),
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
pub(crate) mod tests {
    use super::*;

    /// A folder whose photos are all listed and none of them can be decoded.
    pub(crate) fn without_decoder(folder: &std::path::Path, count: usize) -> Library {
        for n in 0..count {
            std::fs::write(folder.join(format!("p{n}.cr3")), "").unwrap();
        }
        let config = crate::app::tests::config_in(folder).library;
        let mut library = Library::new(config, Arc::new(|| {}));
        library.open(folder.to_owned(), false);
        let start = std::time::Instant::now();
        while library.photos().len() < count {
            assert!(start.elapsed().as_secs() < 20, "no photos");
            library.poll();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        library
    }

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
    fn a_large_image_is_shrunk_to_the_middle_and_a_small_one_is_not() {
        let stripes = |width, height| image(width, height, |x, _| (x % 2 * 200) as u8);
        let half = shrunk(&stripes(2560, 100), MIDDLE);
        assert_eq!((half.width, half.height), (1280, 50));
        assert!(half.rgb.iter().all(|&value| value.abs_diff(100) <= 1));
        let upright = shrunk(&stripes(30, 2000), MIDDLE);
        assert_eq!((upright.width, upright.height), (19, 1280));
        assert_eq!(middle(&stripes(2560, 1440)).resolution(), [1280, 720]);
        assert_eq!(middle(&stripes(2000, 1000)).resolution(), [1280, 640]);
        let small = stripes(1280, 10);
        assert_eq!(shrunk(&small, MIDDLE), small);
    }

    /// It is done by the window's thread, one in a frame.
    #[test]
    #[ignore = "measures, for a release build"]
    fn a_middle_texture_is_made_within_a_frame() {
        for width in [2560, 2500] {
            let source = image(width, 1707, |x, y| (x * y) as u8);
            let mut all: Vec<_> = (0..20)
                .map(|_| {
                    let start = std::time::Instant::now();
                    std::hint::black_box(middle(&source));
                    start.elapsed()
                })
                .collect();
            all.sort();
            println!("{width}: {:?}, {:?}, {:?}", all[0], all[10], all[19]);
            assert!(all[10] < std::time::Duration::from_millis(8));
        }
    }

    #[test]
    fn a_large_image_that_will_not_come_keeps_no_other_waiting() {
        let folder = tempfile::tempdir().unwrap();
        let mut library = without_decoder(folder.path(), 3);
        let ids: Vec<_> = library.photos().iter().map(|photo| photo.id).collect();
        for &id in &ids {
            library.pretend_image(id, Size::Large, image(30, 20, |_, _| 0), id == ids[2]);
        }
        let ctx = egui::Context::default();
        let mut textures = Textures::default();
        let mut refine = |library: &mut Library| {
            textures.begin_frame(0.0);
            for &id in &ids {
                textures.refine(&ctx, library, id, Look::Edited, Fine::Middle);
            }
            let made = textures.refined(library, ids[2], Look::Edited, Fine::Middle);
            (textures.awaited, made.is_some())
        };
        // The new ones of the first two are on their way.
        assert_eq!(refine(&mut library), (2, false));
        let start = std::time::Instant::now();
        while refine(&mut library) != (0, true) {
            assert!(start.elapsed().as_secs() < 20, "the last one waits");
            library.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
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
                revision: None,
                is_developed: false,
                last_frame: u64::from(id),
            };
            textures
                .entries
                .insert((PhotoId(id), Kind::Of(Size::Grid), Look::Edited), entry);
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
        let texture = textures.entries[&(PhotoId(3), Kind::Of(Size::Grid), Look::Edited)]
            .texture
            .clone();
        let entry = Entry {
            texture,
            source: Weak::new(),
            revision: None,
            is_developed: false,
            last_frame: 2,
        };
        textures
            .entries
            .insert((PhotoId(2), Kind::Of(Size::Grid), Look::Edited), entry);
        // What is on screen stays, even if it is too much.
        textures.memory_limit = Some(1);
        textures.end_frame(0);
        assert_eq!(left(&textures), [3]);
    }
}
