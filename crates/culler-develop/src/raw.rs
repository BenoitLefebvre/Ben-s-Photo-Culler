//! Developing a RAW photo from what its sensor measured.
//!
//! The values and formulas come from comparing RAW photos with their exports
//! from Lightroom. They hold only for the cameras listed in [`camera`].

mod camera;
mod noise;
mod sharpen;
mod tone;
mod whole;

pub use camera::{Camera, LensLight, camera, corner_light, is_developed};
pub use whole::{Brightness, Job, Noise, Whole, noise_patches, whole};

use crate::cpu::{TABLE_SIZE, encode_table};
use crate::geometry::{Frame, Geometry, View, crop_and_scale, orient};
use crate::params::Params;
use camera::{Balance, CameraColor};
use culler_image::{MAX_SENSOR_PART, PixelBuf, Sensor};
use culler_xmp::Develop;
use noise::{Part, smooth_color};
use rayon::prelude::*;
use sharpen::{Scale, sharpen};
use tone::{Area, PROPHOTO_TO_P3, Tone, log_brightness, times};

/// Develops the sensor data of a RAW photo, cropped and turned upright.
/// `max_edge` limits the longer side of the result, which is never enlarged.
/// `with_lens` makes up for the light that the lens loses in the corners.
///
/// `None` if there are no values for the camera, or if the data makes no sense.
pub fn develop_raw(
    s: &Sensor,
    g: &Geometry,
    p: &Params,
    max_edge: Option<u32>,
    with_lens: bool,
) -> Option<PixelBuf> {
    develop_raw_and_brightness(s, g, p, max_edge, with_lens).map(|(image, _)| image)
}

/// The same, and what pieces of the photo need to be as bright as this picture.
pub fn develop_raw_and_brightness(
    s: &Sensor,
    g: &Geometry,
    p: &Params,
    max_edge: Option<u32>,
    with_lens: bool,
) -> Option<(PixelBuf, Brightness)> {
    develop_steps(s, g, p, max_edge, with_lens, usize::MAX, &mut |_| {})
}

/// The same, sharpening so many rows at a time, and naming each step once it is
/// done. Only for measuring.
#[doc(hidden)]
pub fn develop_raw_in_steps(
    s: &Sensor,
    g: &Geometry,
    p: &Params,
    max_edge: Option<u32>,
    with_lens: bool,
    sharpened_rows: usize,
    is_done: &mut dyn FnMut(&'static str),
) -> Option<PixelBuf> {
    let made = develop_steps(s, g, p, max_edge, with_lens, sharpened_rows, is_done);
    made.map(|(image, _)| image)
}

fn develop_steps(
    s: &Sensor,
    g: &Geometry,
    p: &Params,
    max_edge: Option<u32>,
    with_lens: bool,
    sharpened_rows: usize,
    is_done: &mut dyn FnMut(&'static str),
) -> Option<(PixelBuf, Brightness)> {
    let (camera, color) = camera_color(s, p)?;
    let balance = color.balance().after(s.neutral_for);
    let framed = Framed::new(s, g, max_edge, &balance)?;
    is_done("color noise and frame");
    let stops = p.exposure.clamp(-5.0, 5.0) + camera.offset;
    let corner = lens_light(s, with_lens);
    let brightness = Brightness::new(&framed, &color);
    let mut image = framed.develop(&color, &Tone::new(p, stops), stops, corner, &brightness);
    is_done("color and tone");
    let scale = Scale {
        pixel: (framed.frame.long_edge() / f64::from(image.width.max(image.height))) as f32,
        averaged: s.reduced,
    };
    sharpen(&mut image, &p.sharpening, scale, sharpened_rows);
    is_done("sharpening");
    let image = orient(image, g.orientation);
    is_done("turning upright");
    Some((image, brightness))
}

/// How much brighter the lens makes it necessary to have the corners.
fn lens_light(s: &Sensor, with_lens: bool) -> f32 {
    match with_lens {
        true => corner_light(&s.model, &s.lens),
        false => 0.0,
    }
}

/// The white balance set by hand, on Adobe's scale. If only one half of it is
/// set, the other is as shot.
fn chosen_white(p: &Params, camera: &Camera, as_shot: Option<(f32, f32)>) -> Option<(f32, f32)> {
    let (kelvin, tint) = as_shot?;
    if p.temperature.is_none() && p.tint.is_none() {
        return None;
    }
    let kelvin = 1e6 / (1e6 / kelvin + camera.mired);
    Some((
        p.temperature.unwrap_or(kelvin),
        p.tint.unwrap_or(tint + camera.tint),
    ))
}

fn camera_color(s: &Sensor, p: &Params) -> Option<(&'static Camera, CameraColor)> {
    let camera = camera(&s.model)?;
    let white = chosen_white(p, camera, s.as_shot);
    let color = CameraColor::new(camera, s.multipliers, s.cam_xyz, white, s.as_shot)?;
    Some((camera, color))
}

/// The white balance that a photo will get, to be given to the reader. `s` may
/// be without pixels. `None` if [`develop_raw`] would not develop it.
pub fn white_balance(s: &Sensor, p: &Params) -> Option<[f32; 3]> {
    camera_color(s, p).map(|(_, color)| color.balance().multipliers())
}

/// The part of a photo to show, in balanced camera color, not yet upright.
struct Framed {
    width: u32,
    height: u32,
    pixels: Vec<[f32; 3]>,
    /// Where it is in the whole photo.
    frame: Frame,
    full_size: (u32, u32),
}

impl Framed {
    /// Smooths color noise, then cuts, turns and scales. `None` if the sizes
    /// make no sense.
    fn new(s: &Sensor, g: &Geometry, max_edge: Option<u32>, balance: &Balance) -> Option<Framed> {
        let src = &s.pixels;
        let size = (src.width, src.height);
        let count = src.width as usize * src.height as usize;
        if count == 0 || src.rgb.len() != count * 3 {
            return None;
        }
        let whole = Frame::new(s.full_size, g.crop.as_ref());
        let is_reduced = |full: u32, pixels: u32| full.checked_div(s.reduced) == Some(pixels);
        let fits = if s.reduced == 1 {
            covers(s, &whole)
        } else {
            s.origin == (0, 0)
                && is_reduced(s.full_size.0, size.0)
                && is_reduced(s.full_size.1, size.1)
        };
        if !fits {
            return None;
        }
        let longest = ((whole.long_edge() / f64::from(s.reduced)).round() as u32).max(1);
        let (width, height) = whole.size(Some(max_edge.unwrap_or(longest).min(longest)));

        // What the reader left out at the right and bottom is missing here.
        let frame = whole.moved(s.origin.0, s.origin.1);
        let frame = frame.reduced(s.reduced).inside(size);
        let part = part_around(&frame, (width, height), size);
        let mut pixels = smooth_color(src, s.reduced, balance, part);
        if frame.is_turned() || (part.width, part.height) != (width as usize, height as usize) {
            let view = View {
                width: part.width as u32,
                height: part.height as u32,
                pixels: &pixels,
            };
            let frame = frame.moved(part.left as u32, part.top as u32);
            pixels = crop_and_scale(view, &frame, (width, height));
        }
        Some(Framed {
            width,
            height,
            pixels,
            frame: whole,
            full_size: s.full_size,
        })
    }

    /// `stops` is the exposure, and `corner` how much brighter corners get.
    fn develop(
        &self,
        color: &CameraColor,
        tone: &Tone,
        stops: f32,
        corner: f32,
        brightness: &Brightness,
    ) -> PixelBuf {
        let size = (self.width, self.height);
        let light = Light {
            color,
            tone,
            stops,
            corner,
            frame: &self.frame,
            full_size: self.full_size,
            area: brightness.area(),
            covered: brightness.covered(size),
            size,
        };
        let all = culler_image::Frame {
            left: 0,
            top: 0,
            width: size.0,
            height: size.1,
        };
        light.develop(&self.pixels, all)
    }

    /// The brightness of areas, from a few samples of each square of pixels,
    /// and the width and height in pixels that those squares cover.
    fn area(&self, color: &CameraColor) -> (Area, (f32, f32)) {
        const CELLS: usize = 512;
        let (width, height) = (self.width as usize, self.height as usize);
        let cell = width.max(height).div_ceil(CELLS);
        let (columns, rows) = (width.div_ceil(cell), height.div_ceil(cell));
        let step = cell.div_ceil(3);
        let small: Vec<f32> = (0..rows * columns)
            .into_par_iter()
            .map(|i| {
                let (left, top) = (i % columns * cell, i / columns * cell);
                let (mut sum, mut count) = (0.0, 0.0);
                for y in (top..(top + cell).min(height)).step_by(step) {
                    for x in (left..(left + cell).min(width)).step_by(step) {
                        sum += log_brightness(color.brightness(self.pixels[y * width + x]));
                        count += 1.0;
                    }
                }
                (sum / count).exp2()
            })
            .collect();
        let covered = ((columns * cell) as f32, (rows * cell) as f32);
        (Area::new(&small, columns), covered)
    }
}

/// What gives a picture its light and colors.
struct Light<'a> {
    color: &'a CameraColor,
    tone: &'a Tone,
    stops: f32,
    corner: f32,
    /// Where the picture is in the whole photo.
    frame: &'a Frame,
    full_size: (u32, u32),
    area: &'a Area,
    /// The width and height in pixels of the picture that `area` covers.
    covered: (f32, f32),
    /// Of the picture.
    size: (u32, u32),
}

impl Light<'_> {
    /// Develops the pixels of a `part` of the picture.
    fn develop(&self, pixels: &[[f32; 3]], part: culler_image::Frame) -> PixelBuf {
        let (width, height) = (part.width as usize, part.height as usize);
        let encode = encode_table();
        let mut rgb = vec![0; width * height * 3];
        rgb.par_chunks_exact_mut(width * 3)
            .zip(pixels.par_chunks_exact(width))
            .zip(part.top..part.top + part.height)
            .for_each(|((out, row), y)| {
                let v = (y as f32 + 0.5) / self.covered.1;
                for ((out, &pixel), x) in
                    (out.as_chunks_mut::<3>().0.iter_mut().zip(row)).zip(part.left..)
                {
                    let u = (x as f32 + 0.5) / self.covered.0;
                    let around = self.area.at(u, v, self.color.brightness(pixel));
                    let mut gain = (self.stops + self.tone.area_gain(around)).exp2();
                    if self.corner != 0.0 {
                        gain *= 1.0 + self.corner * self.distance(x, y);
                    }
                    let c = self.color.apply(pixel).map(|v| v * gain);
                    *out = times(&PROPHOTO_TO_P3, self.tone.finish(c)).map(|v| {
                        let root = v.clamp(0.0, 1.0).sqrt();
                        encode[(root * TABLE_SIZE as f32 + 0.5) as usize]
                    });
                }
            });
        PixelBuf {
            width: part.width,
            height: part.height,
            rgb,
        }
    }

    /// From the center of the whole photo, squared: 1 in its corners.
    fn distance(&self, x: u32, y: u32) -> f32 {
        let (x, y) = self.frame.point(
            (f64::from(x) + 0.5) / f64::from(self.size.0),
            (f64::from(y) + 0.5) / f64::from(self.size.1),
        );
        let (cx, cy) = (
            f64::from(self.full_size.0) / 2.0,
            f64::from(self.full_size.1) / 2.0,
        );
        (((x - cx).powi(2) + (y - cy).powi(2)) / (cx * cx + cy * cy)) as f32
    }
}

/// Whether every sensor pixel that a frame shows is there.
fn covers(s: &Sensor, frame: &Frame) -> bool {
    let has = |(low, high): (f64, f64), start: u32, length: u32, full: u32| {
        let full = f64::from(full);
        let (from, to) = (f64::from(start), f64::from(start) + f64::from(length));
        // Less than a pixel may be missing at the edge.
        to <= full && from < low.clamp(0.0, full) + 1.0 && to > high.clamp(0.0, full) - 1.0
    };
    let (across, down) = extent(frame);
    has(across, s.origin.0, s.pixels.width, s.full_size.0)
        && has(down, s.origin.1, s.pixels.height, s.full_size.1)
}

/// From where to where a frame reaches, across and down.
fn extent(frame: &Frame) -> ((f64, f64), (f64, f64)) {
    let corners = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)].map(|(u, v)| frame.point(u, v));
    let range = |values: [f64; 4]| {
        (
            values.into_iter().fold(f64::INFINITY, f64::min),
            values.into_iter().fold(f64::NEG_INFINITY, f64::max),
        )
    };
    (range(corners.map(|c| c.0)), range(corners.map(|c| c.1)))
}

/// The pixels of a picture of this `size` that a frame needs when it is scaled
/// to `target`.
fn part_around(frame: &Frame, target: (u32, u32), size: (u32, u32)) -> Part {
    if !frame.is_turned() && target == size {
        return Part {
            left: 0,
            top: 0,
            width: size.0 as usize,
            height: size.1 as usize,
        };
    }
    let (columns, rows) = extent(frame);
    let (across, down) = frame.steps(target);
    let span = |(low, high): (f64, f64), limit: u32| {
        // Enough for the filters that turn and scale.
        let margin = 6.0 * across.max(down).max(1.0) + 2.0;
        let limit = f64::from(limit);
        let low = (low - margin).floor().clamp(0.0, limit - 1.0);
        (
            low as usize,
            ((high + margin).ceil().clamp(low + 1.0, limit) - low) as usize,
        )
    };
    let (left, width) = span(columns, size.0);
    let (top, height) = span(rows, size.1);
    Part {
        left,
        top,
        width,
        height,
    }
}

/// Whether Lightroom corrects the lens of this photo.
pub fn uses_lens_profile(d: &Develop) -> bool {
    d.number("LensProfileEnable") == Some(1.0)
}

/// Whether Lightroom takes away the colored edges that the lens makes by drawing red
/// and blue larger or smaller than green.
pub fn aligns_colors(d: &Develop) -> bool {
    d.number("AutoLateralCA") == Some(1.0)
}

/// What to ask the reader for as its `min_edge`, which is for the whole photo
/// of size `full`, so that the crop is `edge` pixels long.
pub fn sensor_edge(full: (u32, u32), g: &Geometry, edge: u32) -> u32 {
    let long = full.0.max(full.1);
    if long == 0 {
        return edge;
    }
    let part = Frame::new(full, g.crop.as_ref()).long_edge() / f64::from(long);
    // Not one more because of rounding.
    ((f64::from(edge) / part - 1e-3).ceil() as u32).min(long)
}

/// The part of a photo of size `full` to read with every sensor pixel, because
/// half of them would leave its crop shorter than `edge`. `None` if half is
/// enough, or if it is too much to read: then ask for [`sensor_edge`].
pub fn sensor_part(full: (u32, u32), g: &Geometry, edge: u32) -> Option<culler_image::Frame> {
    /// What the filters for noise, turning and scaling reach beyond the crop.
    const MARGIN: f64 = 40.0;
    let frame = Frame::new(full, g.crop.as_ref());
    if full.0 == 0 || full.1 == 0 || frame.long_edge() / 2.0 >= f64::from(edge) {
        return None;
    }
    let span = |(low, high): (f64, f64), limit: u32| {
        let limit = f64::from(limit);
        let low = (low - MARGIN).clamp(0.0, limit - 1.0) as u32 & !1;
        let high = (high + MARGIN).ceil().clamp(f64::from(low) + 1.0, limit) as u32;
        (low, high - low)
    };
    let (columns, rows) = extent(&frame);
    let (left, width) = span(columns, full.0);
    let (top, height) = span(rows, full.1);
    (u64::from(width) * u64::from(height) <= MAX_SENSOR_PART).then_some(culler_image::Frame {
        left,
        top,
        width,
        height,
    })
}
