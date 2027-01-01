//! RAW files, read through LibRaw.

use crate::fill::{Levels, MARGIN, fill};
use crate::fringes;
use crate::sensor::check_part;
use crate::shift::{Around, REACH, align};
use crate::{
    ColorShift, Frame, ImageError, LinearBuf, NEARLY_FULL, PixelBuf, RawInfo, SensorBuf, ThumbInfo,
    clipped_level, color,
};
use std::ffi::{CStr, c_char, c_int};
use std::path::Path;
use std::ptr::NonNull;

/// The C interface declared in `shim/libraw_shim.h`.
mod ffi {
    use super::{c_char, c_int};

    pub const MAX_THUMBS: usize = 8;

    // LibRaw error codes that get their own `ImageError`.
    pub const FILE_UNSUPPORTED: c_int = -2;
    pub const NO_THUMBNAIL: c_int = -5;
    pub const UNSUPPORTED_THUMBNAIL: c_int = -6;
    pub const NOT_IMPLEMENTED: c_int = -8;
    pub const NONEXISTENT_THUMBNAIL: c_int = -9;
    pub const OUT_OF_MEMORY: c_int = -100007;
    pub const IO_ERROR: c_int = -100009;
    pub const TOO_BIG: c_int = -100012;

    #[repr(C)]
    pub struct Raw {
        _opaque: [u8; 0],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct Thumb {
        pub width: u32,
        pub height: u32,
        pub is_jpeg: i32,
    }

    #[repr(C)]
    pub struct Info {
        pub width: u32,
        pub height: u32,
        pub flip: i32,
        pub thumb_count: i32,
        pub thumbs: [Thumb; MAX_THUMBS],
        pub make: [c_char; 64],
        pub model: [c_char; 64],
        pub lens: [c_char; 128],
        pub iso: f32,
        pub shutter: f32,
        pub aperture: f32,
        pub focal: f32,
        pub captured_unix: i64,
        pub as_shot_mul: [f32; 4],
        pub cam_xyz: [[f32; 3]; 3],
        pub adobe_rgb: i32,
        pub frame_left: u32,
        pub frame_top: u32,
        pub frame_width: u32,
        pub frame_height: u32,
        pub monochrome: i32,
        pub raw_width: u32,
        pub raw_height: u32,
    }

    unsafe extern "C" {
        pub fn shim_open(
            path: *const super::PathChar,
            out: *mut *mut Raw,
            info: *mut Info,
        ) -> c_int;
        pub fn shim_close(raw: *mut Raw);
        pub fn shim_xmp(raw: *mut Raw, data: *mut *const u8, len: *mut usize) -> c_int;
        pub fn shim_thumb_jpeg(
            raw: *mut Raw,
            index: c_int,
            data: *mut *const u8,
            len: *mut usize,
        ) -> c_int;
        pub fn shim_decode(
            raw: *mut Raw,
            half: c_int,
            width: *mut u32,
            height: *mut u32,
            channels: *mut u32,
        ) -> c_int;
        pub fn shim_decode_copy(raw: *mut Raw, dst: *mut u16, row_bytes: usize) -> c_int;
        pub fn shim_decode_rows(raw: *mut Raw, top: u32, rows: u32, dst: *mut u16) -> c_int;
        pub fn shim_decode_free(raw: *mut Raw);
        pub fn shim_keep(raw: *mut Raw) -> c_int;
        pub fn shim_sensor(
            raw: *mut Raw,
            by: c_int,
            left: u32,
            top: u32,
            width: *mut u32,
            height: *mut u32,
        ) -> c_int;
        pub fn shim_sensor_copy(
            raw: *mut Raw,
            multipliers: *const f32,
            limit: f32,
            nearly_full: f32,
            dst: *mut u16,
        ) -> c_int;
        pub fn shim_levels(
            raw: *mut Raw,
            multipliers: *const f32,
            left: i32,
            top: i32,
            width: u32,
            height: u32,
            dst: *mut f32,
            colors: *mut u8,
        ) -> c_int;
        pub fn shim_every_pixel(
            raw: *mut Raw,
            quality: c_int,
            multipliers: *const f32,
            width: *mut u32,
            height: *mut u32,
        ) -> c_int;
        pub fn shim_every_pixel_copy(
            raw: *mut Raw,
            multipliers: *const f32,
            dst: *mut u16,
        ) -> c_int;
        #[cfg(test)]
        pub fn shim_layout(out: *mut usize) -> usize;
        pub fn shim_error_text(code: c_int) -> *const c_char;
    }
}

fn check_multipliers(multipliers: [f32; 3]) -> Result<(), ImageError> {
    if multipliers.iter().all(|m| m.is_finite() && *m > 0.0) {
        return Ok(());
    }
    Err(ImageError::Unsupported("unusable white balance".into()))
}

/// As much of a photo as there is.
const ALL: Frame = Frame {
    left: 0,
    top: 0,
    width: u32::MAX,
    height: u32::MAX,
};

/// An open RAW file.
pub struct RawFile {
    path: PathForC,
    handle: NonNull<ffi::Raw>,
    info: RawInfo,
    /// LibRaw closes the file when it fails on part of it, although other
    /// parts may be fine. It is then opened again for the next call.
    has_failed: bool,
    /// The file is closed, and only sensor data is there.
    is_kept: bool,
}

impl RawFile {
    pub fn open(path: &Path) -> Result<RawFile, ImageError> {
        // LibRaw does not say why a file cannot be opened; the system does.
        std::fs::File::open(path)?;
        let path = path_for_c(path)?;

        let (handle, info) = open_handle(&path)?;
        Ok(RawFile {
            path,
            handle,
            info,
            has_failed: false,
            is_kept: false,
        })
    }

    pub fn info(&self) -> &RawInfo {
        &self.info
    }

    /// The XMP packet that the camera put in the file.
    pub fn xmp(&mut self) -> Result<Option<Vec<u8>>, ImageError> {
        self.attempt(|raw| raw.read_xmp())
    }

    fn read_xmp(&mut self) -> Result<Option<Vec<u8>>, ImageError> {
        let mut data = std::ptr::null();
        let mut len = 0;
        // SAFETY: the handle is open and both outputs are writable.
        check(unsafe { ffi::shim_xmp(self.handle.as_ptr(), &mut data, &mut len) })?;
        if len == 0 {
            return Ok(None);
        }
        // SAFETY: LibRaw owns `len` bytes at `data` until the next call on
        // this handle.
        Ok(Some(
            unsafe { std::slice::from_raw_parts(data, len) }.to_vec(),
        ))
    }

    /// The JPEG bytes of the preview with this [`ThumbInfo::index`]. Gives
    /// `NoPreview` if there is no such preview or it is not a JPEG.
    pub fn thumb(&mut self, index: i32) -> Result<Vec<u8>, ImageError> {
        if !self.info.thumbs.iter().any(|t| t.index == index) {
            return Err(ImageError::NoPreview);
        }
        self.attempt(|raw| raw.read_thumb(index))
    }

    /// Develops the image, unrotated, with the camera's white balance.
    /// `half` halves both dimensions and is much faster.
    pub fn decode(&mut self, half: bool) -> Result<LinearBuf, ImageError> {
        self.attempt(|raw| raw.develop(half))
    }

    /// The same, but ready for display. `frame` tells which part of an image of
    /// the given size to take. The image is never there twice, which would take
    /// hundreds of megabytes more.
    pub(crate) fn decode_p3(
        &mut self,
        half: bool,
        frame: impl Fn((u32, u32)) -> Frame,
    ) -> Result<PixelBuf, ImageError> {
        self.attempt(|raw| {
            let (width, height, channels) = raw.start_develop(half)?;
            let image = match channels {
                1 | 3 => raw.finish_p3(width, frame((width, height))),
                n => Err(ImageError::Unsupported(format!("{n} color channels"))),
            };
            // SAFETY: the handle is open.
            unsafe { ffi::shim_decode_free(raw.handle.as_ptr()) };
            image
        })
    }

    fn finish_p3(&mut self, width: u32, frame: Frame) -> Result<PixelBuf, ImageError> {
        /// Enough for every core to have something to do.
        const ROWS: u32 = 1024;
        let mut rgb = Vec::with_capacity(frame.width as usize * frame.height as usize * 3);
        let mut strip = LinearBuf {
            width,
            height: ROWS.min(frame.height),
            rgb: Vec::new(),
        };
        strip.rgb = vec![0; width as usize * strip.height as usize * 3];
        for done in (0..frame.height).step_by(ROWS as usize) {
            let rows = ROWS.min(frame.height - done);
            let samples = strip.rgb.as_mut_ptr();
            // SAFETY: `strip` has room for at least `rows` rows of 3 samples for
            // each pixel. The shim refuses rows that the image does not have.
            check(unsafe {
                ffi::shim_decode_rows(self.handle.as_ptr(), frame.top + done, rows, samples)
            })?;
            let part = Frame {
                top: 0,
                height: rows,
                ..frame
            };
            rgb.extend(color::linear_to_p3(&strip, part).rgb);
        }
        Ok(PixelBuf {
            width: frame.width,
            height: frame.height,
            rgb,
        })
    }

    /// What the sensor measured inside [`RawInfo::frame`], unrotated, averaged
    /// over squares of `by` pixels, which must be even. `Unsupported` for
    /// sensors without the usual mosaic of 2 x 2 colors.
    pub fn sensor(&mut self, by: u32) -> Result<SensorBuf, ImageError> {
        self.attempt(|raw| raw.read_sensor(by, ALL, None))
    }

    /// The same, but clipped highlights are made neutral before they are
    /// averaged with their surroundings. `multipliers` are the white balance
    /// that red, green and blue will get.
    pub fn sensor_for(&mut self, by: u32, multipliers: [f32; 3]) -> Result<SensorBuf, ImageError> {
        check_multipliers(multipliers)?;
        self.attempt(|raw| raw.read_sensor(by, ALL, Some(multipliers)))
    }

    /// The same for a part of the photo, given in sensor pixels. All its numbers
    /// must be multiples of `by`.
    pub fn sensor_for_part(
        &mut self,
        by: u32,
        part: Frame,
        multipliers: [f32; 3],
    ) -> Result<SensorBuf, ImageError> {
        let frame = self.info.frame;
        let fits = |number: u32| by != 0 && number.is_multiple_of(by);
        if !part.is_inside((frame.width, frame.height))
            || ![part.left, part.top, part.width, part.height]
                .into_iter()
                .all(fits)
        {
            return Err(ImageError::Unsupported("not a part of the photo".into()));
        }
        check_multipliers(multipliers)?;
        self.attempt(|raw| raw.read_sensor(by, part, Some(multipliers)))
    }

    /// Reads the sensor data and closes the file. From then on, sensor data can be
    /// had as often as wanted, whatever happens to the file, but nothing else.
    pub fn keep(&mut self) -> Result<(), ImageError> {
        // SAFETY: the handle is open.
        self.attempt(|raw| check(unsafe { ffi::shim_keep(raw.handle.as_ptr()) }))?;
        self.is_kept = true;
        Ok(())
    }

    /// What the sensor measured in a part of [`RawInfo::frame`], with a pixel
    /// for each of its own. The two colors that each lacks are filled in along
    /// edges, so that fine lines stay whole. `multipliers` are the white balance
    /// of red, green and blue, and clipped highlights are neutral for it. The part
    /// must start on even numbers, and has exactly the pixels that the whole would
    /// have there. Up to `threads` work on it.
    pub fn piece(
        &mut self,
        part: Frame,
        multipliers: [f32; 3],
        threads: usize,
    ) -> Result<SensorBuf, ImageError> {
        let frame = self.info.frame;
        check_part(part, (frame.width, frame.height))?;
        check_multipliers(multipliers)?;
        let mut rgb = vec![0; part.width as usize * part.height as usize * 3];
        let mut rest = &mut rgb[..];
        // One for all strips.
        let mut values = Vec::new();
        for strip in strips(part) {
            let (out, after) = rest.split_at_mut(strip.width as usize * strip.height as usize * 3);
            rest = after;
            let mut levels = self.attempt(|raw| raw.read_levels(strip, multipliers, values))?;
            fill(&mut levels, multipliers, threads, out);
            values = levels.values;
        }
        Ok(SensorBuf {
            width: part.width,
            height: part.height,
            rgb,
        })
    }

    /// A part as [`Self::piece`] gives it if `by` is 1, else as
    /// [`Self::sensor_for_part`] does, but with red and blue where green is: without
    /// this `shift`, and without the half pixel between the colors of an average.
    /// Green is not touched. A pixel is the same in every part that shows it.
    pub fn aligned(
        &mut self,
        by: u32,
        part: Frame,
        multipliers: [f32; 3],
        shift: &ColorShift,
        threads: usize,
    ) -> Result<SensorBuf, ImageError> {
        if by == 0 || !shift.is_sound() {
            return Err(ImageError::Unsupported("not a part of the photo".into()));
        }
        if by == 1 && shift.is_none() {
            return self.piece(part, multipliers, threads);
        }
        let full_size = (self.info.frame.width, self.info.frame.height);
        let size = (full_size.0 / by, full_size.1 / by);
        let fits = |number: u32| number.is_multiple_of(by);
        let corner = [part.left, part.top];
        if !part.is_inside(full_size)
            || !corner
                .iter()
                .chain(&[part.width, part.height])
                .all(|&n| fits(n))
            || corner.iter().any(|n| !n.is_multiple_of(2))
        {
            return Err(ImageError::Unsupported("not a part of the photo".into()));
        }
        let offsets = self.color_offsets()?;
        let mut rgb = vec![0; (part.width / by) as usize * (part.height / by) as usize * 3];
        let mut rest = &mut rgb[..];
        for strip in strips_of(part, by) {
            // In pixels of the result, as far as the photo goes.
            let place = Frame {
                left: strip.left / by,
                top: strip.top / by,
                width: strip.width / by,
                height: strip.height / by,
            };
            let around = |at: u32, length: u32, full: u32| {
                let start = at.saturating_sub(REACH);
                (start, (at + length + REACH).min(full) - start)
            };
            let (left, width) = around(place.left, place.width, size.0);
            let (top, height) = around(place.top, place.height, size.1);
            let read = Frame {
                left: left * by,
                top: top * by,
                width: width * by,
                height: height * by,
            };
            let found = match by {
                1 => self.piece(read, multipliers, threads)?,
                _ => self.sensor_for_part(by, read, multipliers)?,
            };
            let from = Around {
                rgb: &found.rgb,
                frame: Frame {
                    left,
                    top,
                    width,
                    height,
                },
                size,
                full_size,
                by,
                offsets,
            };
            let count = place.width as usize * place.height as usize * 3;
            let (out, after) = rest.split_at_mut(count);
            rest = after;
            align(&from, place, shift, threads, out);
        }
        Ok(SensorBuf {
            width: part.width / by,
            height: part.height / by,
            rgb,
        })
    }

    /// How far the lens draws red and blue from green, measured in the photo. Nothing
    /// if that is not certain, or too little to be seen. Reads the whole mosaic, and
    /// is the same however many `threads` there are.
    pub fn color_shift(&mut self, threads: usize) -> Result<ColorShift, ImageError> {
        self.color_tiles(threads)
            .map(|tiles| fringes::curves(&tiles))
    }

    /// What that is found from. Only for measuring.
    #[doc(hidden)]
    pub fn color_tiles(&mut self, threads: usize) -> Result<Vec<fringes::Tile>, ImageError> {
        let offsets = self.color_offsets()?;
        let corner = Frame {
            left: 0,
            top: 0,
            width: 2,
            height: 2,
        };
        self.attempt(|raw| {
            let levels = raw.read_levels(corner, [1.0; 3], Vec::new())?;
            let mosaic = fringes::Mosaic {
                levels: &OpenLevels(raw),
                size: (raw.info.frame.width, raw.info.frame.height),
                colors: levels.colors,
                offsets,
            };
            mosaic.tiles(threads)
        })
    }

    /// How far right and down of the middle of a square of 2 x 2 red is, and blue,
    /// in sensor pixels.
    pub(crate) fn color_offsets(&mut self) -> Result<[(f32, f32); 2], ImageError> {
        let corner = Frame {
            left: 0,
            top: 0,
            width: 2,
            height: 2,
        };
        let levels = self.attempt(|raw| raw.read_levels(corner, [1.0; 3], Vec::new()))?;
        // The margins are even.
        let place = |color: u8| levels.colors.iter().position(|&c| c == color).unwrap_or(0);
        Ok([0, 2].map(|color| {
            let at = place(color);
            ((at % 2) as f32 - 0.5, (at / 2) as f32 - 0.5)
        }))
    }

    /// Every pixel of [`RawInfo::frame`] on the levels of [`Self::sensor`], with
    /// the missing colors filled in by LibRaw: `quality` 0 is quick, 3 its usual
    /// one. Colors are balanced with `multipliers` only for that. An edge can lose
    /// a few pixels. `is_developed` is called before the
    /// result is copied. Only for measuring.
    #[doc(hidden)]
    pub fn every_pixel(
        &mut self,
        quality: i32,
        multipliers: [f32; 3],
        is_developed: impl FnOnce(),
    ) -> Result<SensorBuf, ImageError> {
        check_multipliers(multipliers)?;
        self.attempt(|raw| {
            let (mut width, mut height) = (0, 0);
            let balance = multipliers.as_ptr();
            // SAFETY: the handle is open, both outputs are writable, and `balance`
            // are three numbers.
            check(unsafe {
                let raw = raw.handle.as_ptr();
                ffi::shim_every_pixel(raw, quality, balance, &mut width, &mut height)
            })?;
            is_developed();
            let mut rgb = vec![0u16; width as usize * height as usize * 3];
            // SAFETY: `rgb` holds three samples for each pixel of the size that
            // shim_every_pixel just gave.
            check(unsafe {
                ffi::shim_every_pixel_copy(raw.handle.as_ptr(), balance, rgb.as_mut_ptr())
            })?;
            Ok(SensorBuf { width, height, rgb })
        })
    }

    fn attempt<T>(
        &mut self,
        call: impl FnOnce(&mut Self) -> Result<T, ImageError>,
    ) -> Result<T, ImageError> {
        if self.has_failed {
            let (handle, _) = open_handle(&self.path)?;
            // SAFETY: the old handle is replaced, so it is closed only once.
            unsafe { ffi::shim_close(self.handle.as_ptr()) }
            self.handle = handle;
        }
        let result = call(self);
        // Opening it again could give another photo.
        self.has_failed = result.is_err() && !self.is_kept;
        result
    }

    fn read_thumb(&mut self, index: i32) -> Result<Vec<u8>, ImageError> {
        let mut data = std::ptr::null();
        let mut len = 0;
        // SAFETY: the handle is open and both outputs are writable.
        check(unsafe { ffi::shim_thumb_jpeg(self.handle.as_ptr(), index, &mut data, &mut len) })?;
        // SAFETY: on success `data` is non-null and holds `len` bytes, valid
        // until the next call on this handle.
        Ok(unsafe { std::slice::from_raw_parts(data, len) }.to_vec())
    }

    fn read_sensor(
        &mut self,
        by: u32,
        part: Frame,
        multipliers: Option<[f32; 3]>,
    ) -> Result<SensorBuf, ImageError> {
        let raw = self.handle.as_ptr();
        let (mut width, mut height) = (part.width / by.max(1), part.height / by.max(1));
        let by = c_int::try_from(by).unwrap_or(c_int::MAX);
        // SAFETY: the handle is open and both outputs are writable.
        check(unsafe { ffi::shim_sensor(raw, by, part.left, part.top, &mut width, &mut height) })?;
        let mut rgb = vec![0u16; width as usize * height as usize * 3];
        // SAFETY: `rgb` holds three samples for each pixel of the size that
        // shim_sensor just gave, and the multipliers are three numbers or null.
        check(unsafe {
            ffi::shim_sensor_copy(
                self.handle.as_ptr(),
                multipliers
                    .as_ref()
                    .map_or(std::ptr::null(), |m| m.as_ptr()),
                multipliers.map_or(1.0, clipped_level),
                NEARLY_FULL,
                rgb.as_mut_ptr(),
            )
        })?;
        Ok(SensorBuf { width, height, rgb })
    }

    /// The balanced levels of a part and [`MARGIN`] pixels around it.
    /// Uses the memory of `values`.
    fn read_levels(
        &mut self,
        part: Frame,
        multipliers: [f32; 3],
        mut values: Vec<f32>,
    ) -> Result<Levels, ImageError> {
        const AROUND: u32 = 2 * MARGIN as u32;
        let (width, height) = (part.width + AROUND, part.height + AROUND);
        let corner = |at: u32| at as i32 - MARGIN as i32;
        let corner = (corner(part.left), corner(part.top));
        let colors = self.levels_at(corner, (width, height), multipliers, &mut values)?;
        Ok(Levels {
            width: width as usize,
            values,
            colors,
        })
    }

    /// The balanced levels from `left` and `top` on, and the colors of the first
    /// square. Reads the file if that is not done yet, and changes nothing else.
    fn levels_at(
        &self,
        (left, top): (i32, i32),
        (width, height): (u32, u32),
        multipliers: [f32; 3],
        values: &mut Vec<f32>,
    ) -> Result<[u8; 4], ImageError> {
        values.resize(width as usize * height as usize, 0.0);
        let mut colors = [0; 4];
        // SAFETY: the handle is open, `multipliers` are three numbers, and there
        // is room for one number for each pixel and for four colors.
        check(unsafe {
            ffi::shim_levels(
                self.handle.as_ptr(),
                multipliers.as_ptr(),
                left,
                top,
                width,
                height,
                values.as_mut_ptr(),
                colors.as_mut_ptr(),
            )
        })?;
        Ok(colors)
    }

    /// Gives the width, height and number of channels.
    fn start_develop(&mut self, half: bool) -> Result<(u32, u32, u32), ImageError> {
        let (mut width, mut height, mut channels) = (0, 0, 0);
        // SAFETY: the handle is open and all outputs are writable.
        check(unsafe {
            ffi::shim_decode(
                self.handle.as_ptr(),
                half.into(),
                &mut width,
                &mut height,
                &mut channels,
            )
        })?;
        Ok((width, height, channels))
    }

    fn develop(&mut self, half: bool) -> Result<LinearBuf, ImageError> {
        let (width, height, channels) = self.start_develop(half)?;
        let row = width as usize * channels as usize;
        let mut samples = vec![0u16; row * height as usize];
        // SAFETY: `samples` holds `height` rows of `row` 16-bit samples, the
        // size LibRaw just reported for this image.
        check(unsafe {
            ffi::shim_decode_copy(self.handle.as_ptr(), samples.as_mut_ptr(), row * 2)
        })?;
        let rgb = match channels {
            3 => samples,
            // Monochrome cameras.
            1 => samples.iter().flat_map(|&v| [v; 3]).collect(),
            n => return Err(ImageError::Unsupported(format!("{n} color channels"))),
        };
        Ok(LinearBuf { width, height, rgb })
    }
}

impl Drop for RawFile {
    fn drop(&mut self) {
        // SAFETY: the handle came from shim_open and is closed only here.
        unsafe { ffi::shim_close(self.handle.as_ptr()) }
    }
}

/// A mosaic that has been read, for several threads.
struct OpenLevels<'a>(&'a RawFile);

// SAFETY: once the file is read, shim_levels only looks at what is in memory. Nothing
// else can use the handle meanwhile, since the file is borrowed.
unsafe impl Sync for OpenLevels<'_> {}

impl fringes::Levels for OpenLevels<'_> {
    fn read(
        &self,
        corner: (i32, i32),
        size: (u32, u32),
        into: &mut Vec<f32>,
    ) -> Result<(), ImageError> {
        self.0.levels_at(corner, size, [1.0; 3], into).map(|_| ())
    }
}

/// The most pixels that are filled in at a time, which takes their levels
/// beside the result.
const STRIP: u32 = 4_000_000;

/// What filling in the colors of a part takes at most, with the result.
pub(crate) fn part_bytes(part: Frame) -> u64 {
    /// What all threads work on at a time, which takes 24 bytes for each.
    const AT_WORK: u64 = 3_300_000;
    let pixels = u64::from(part.width) * u64::from(part.height);
    6 * pixels + 4 * pixels.min(u64::from(STRIP)) + 24 * pixels.min(AT_WORK)
}

/// What is read to align colors, beside what reading takes.
pub(crate) fn aligned_bytes(part: Frame, by: u32) -> u64 {
    /// What all threads work on, in pixels of 4 bytes.
    const AT_WORK: u64 = 12_000_000;
    let pixels = u64::from(part.width / by) * u64::from(part.height / by);
    6 * pixels.min(u64::from(STRIP)) + AT_WORK
}

/// A part from top to bottom, each strip with an even number of rows.
fn strips(part: Frame) -> impl Iterator<Item = Frame> {
    strips_of(part, 1)
}

/// The same for averages of `by`, with as many of those in each.
fn strips_of(part: Frame, by: u32) -> impl Iterator<Item = Frame> {
    let rows = ((STRIP / (part.width / by).max(1)) & !1).max(2) * by;
    (0..part.height)
        .step_by(rows as usize)
        .map(move |done| Frame {
            top: part.top + done,
            height: rows.min(part.height - done),
            ..part
        })
}

/// A path as the system's own functions take it, with a zero at its end.
#[cfg(unix)]
type PathForC = std::ffi::CString;
#[cfg(unix)]
type PathChar = c_char;
#[cfg(windows)]
type PathForC = Vec<u16>;
#[cfg(windows)]
type PathChar = u16;

#[cfg(unix)]
fn path_for_c(path: &Path) -> std::io::Result<PathForC> {
    use std::os::unix::ffi::OsStrExt;
    Ok(PathForC::new(path.as_os_str().as_bytes())?)
}

#[cfg(windows)]
use crate::windows::wide_path as path_for_c;

fn open_handle(path: &PathForC) -> Result<(NonNull<ffi::Raw>, RawInfo), ImageError> {
    let mut handle = std::ptr::null_mut();
    let mut info = std::mem::MaybeUninit::<ffi::Info>::uninit();
    // SAFETY: the path is NUL-terminated and both outputs are writable.
    check(unsafe { ffi::shim_open(path.as_ptr(), &mut handle, info.as_mut_ptr()) })?;
    let handle = NonNull::new(handle).expect("shim_open succeeded without a handle");
    // SAFETY: shim_open fills the whole struct when it succeeds.
    let info = convert_info(unsafe { info.assume_init_ref() });
    Ok((handle, info))
}

fn check(code: c_int) -> Result<(), ImageError> {
    if code == 0 {
        return Ok(());
    }
    // LibRaw passes on system error numbers as they are; its own are negative.
    #[cfg(windows)]
    if code > 0 {
        // The C library's number, which is not the system's there.
        return Err(std::io::Error::other(format!("error {code}")).into());
    }
    if code > 0 {
        return Err(std::io::Error::from_raw_os_error(code).into());
    }
    // SAFETY: the shim returns a static string for every code.
    let text = unsafe { CStr::from_ptr(ffi::shim_error_text(code)) }
        .to_string_lossy()
        .into_owned();
    Err(match code {
        ffi::FILE_UNSUPPORTED | ffi::NOT_IMPLEMENTED | ffi::TOO_BIG => {
            ImageError::Unsupported(text)
        }
        ffi::NO_THUMBNAIL | ffi::UNSUPPORTED_THUMBNAIL | ffi::NONEXISTENT_THUMBNAIL => {
            ImageError::NoPreview
        }
        ffi::IO_ERROR => ImageError::Io(std::io::Error::other(text)),
        ffi::OUT_OF_MEMORY => ImageError::Io(std::io::ErrorKind::OutOfMemory.into()),
        _ => ImageError::Corrupt(text),
    })
}

fn convert_info(info: &ffi::Info) -> RawInfo {
    let thumbs = info.thumbs[..info.thumb_count as usize]
        .iter()
        .zip(0..)
        .map(|(t, index)| ThumbInfo {
            index,
            width: t.width,
            height: t.height,
            is_jpeg: t.is_jpeg != 0,
        })
        .collect();
    let white_balance = color::white_balance(info.as_shot_mul, info.cam_xyz);
    RawInfo {
        width: info.width,
        height: info.height,
        orientation: exif_orientation(info.flip),
        thumbs,
        make: text(&info.make),
        model: text(&info.model),
        lens: text(&info.lens),
        iso: info.iso,
        shutter: info.shutter,
        aperture: info.aperture,
        focal: info.focal,
        captured_unix: info.captured_unix,
        as_shot_mul: info.as_shot_mul,
        as_shot_kelvin: white_balance.map(|(kelvin, _)| kelvin),
        as_shot_tint: white_balance.map(|(_, tint)| tint),
        cam_xyz: info.cam_xyz,
        adobe_rgb: info.adobe_rgb != 0,
        frame: Frame {
            left: info.frame_left,
            top: info.frame_top,
            width: info.frame_width,
            height: info.frame_height,
        },
        is_monochrome: info.monochrome != 0,
        raw_width: info.raw_width,
        raw_height: info.raw_height,
    }
}

fn text(chars: &[c_char]) -> String {
    let bytes: Vec<u8> = chars
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

/// LibRaw's flip code has one bit each for mirroring columns (1), mirroring
/// rows (2) and swapping the axes (4). A few cameras give degrees instead.
fn exif_orientation(flip: i32) -> u8 {
    match flip {
        1 => 2,
        2 => 4,
        3 | 180 => 3,
        4 => 5,
        5 | 270 => 8,
        6 | 90 => 6,
        7 => 7,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::{STRIP, part_bytes, strips};
    use super::{check, exif_orientation, ffi};
    use crate::Frame;
    use crate::ImageError;
    use std::mem::{offset_of, size_of};

    #[test]
    fn flip_codes_become_exif_orientations() {
        let converted: Vec<u8> = (0..8).map(exif_orientation).collect();
        assert_eq!(converted, [1, 2, 4, 3, 5, 8, 6, 7]);
        assert_eq!([90, 180, 270].map(exif_orientation), [6, 3, 8]);
    }

    #[test]
    fn error_codes_become_the_right_kind() {
        assert!(check(0).is_ok());
        for code in [-2, -8, -100012] {
            let err = check(code).unwrap_err();
            assert!(matches!(err, ImageError::Unsupported(_)), "{code}: {err:?}");
        }
        for code in [-100007, -100009, 5] {
            let err = check(code).unwrap_err();
            assert!(matches!(err, ImageError::Io(_)), "{code}: {err:?}");
        }
        for code in [-1, -100008, -424242] {
            let err = check(code).unwrap_err();
            assert!(matches!(err, ImageError::Corrupt(_)), "{code}: {err:?}");
        }
        for code in [-5, -6, -9] {
            let err = check(code).unwrap_err();
            assert!(matches!(err, ImageError::NoPreview), "{code}: {err:?}");
        }
    }

    #[test]
    fn shim_structs_have_the_same_layout_on_both_sides() {
        let rust = [
            size_of::<ffi::Thumb>(),
            offset_of!(ffi::Thumb, height),
            offset_of!(ffi::Thumb, is_jpeg),
            size_of::<ffi::Info>(),
            offset_of!(ffi::Info, height),
            offset_of!(ffi::Info, flip),
            offset_of!(ffi::Info, thumb_count),
            offset_of!(ffi::Info, thumbs),
            offset_of!(ffi::Info, make),
            offset_of!(ffi::Info, model),
            offset_of!(ffi::Info, lens),
            offset_of!(ffi::Info, iso),
            offset_of!(ffi::Info, shutter),
            offset_of!(ffi::Info, aperture),
            offset_of!(ffi::Info, focal),
            offset_of!(ffi::Info, captured_unix),
            offset_of!(ffi::Info, as_shot_mul),
            offset_of!(ffi::Info, cam_xyz),
            offset_of!(ffi::Info, adobe_rgb),
            offset_of!(ffi::Info, frame_left),
            offset_of!(ffi::Info, frame_top),
            offset_of!(ffi::Info, frame_width),
            offset_of!(ffi::Info, frame_height),
            offset_of!(ffi::Info, monochrome),
            offset_of!(ffi::Info, raw_width),
            offset_of!(ffi::Info, raw_height),
        ];
        let mut cpp = [0; 26];
        // SAFETY: the shim writes as many values as it returns, and has 26.
        assert_eq!(unsafe { ffi::shim_layout(cpp.as_mut_ptr()) }, cpp.len());
        assert_eq!(rust, cpp);
    }

    #[test]
    fn strips_make_up_the_part() {
        for (top, width, height) in [(6, 5200, 5384), (0, 1, 1), (2, 12_000, 2300), (0, 9000, 3)] {
            let part = Frame {
                left: 4,
                top,
                width,
                height,
            };
            let mut next = top;
            for strip in strips(part) {
                assert_eq!((strip.left, strip.width, strip.top), (4, width, next));
                assert!(strip.top.is_multiple_of(2) && strip.height > 0);
                assert!(strip.width * strip.height <= STRIP);
                next += strip.height;
            }
            assert_eq!(next, top + height);
        }
        let part = |width, height| Frame {
            left: 0,
            top: 0,
            width,
            height,
        };
        assert_eq!(part_bytes(part(1000, 1000)), 34_000_000);
        assert_eq!(
            part_bytes(part(5000, 5000)),
            150_000_000 + 16_000_000 + 79_200_000
        );
    }
}
