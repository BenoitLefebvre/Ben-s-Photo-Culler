//! Developing a photo in pieces, for being looked at with every pixel.

use super::noise::{noise_of, smooth_color_beyond};
use super::sharpen::{Scale, sharpen};
use super::tone::{Area, Tone};
use super::{Framed, Light, camera_color, extent, lens_light};
use crate::geometry::{Frame, Geometry, View, crop_and_scale, orient, swaps_axes};
use crate::params::{Params, Sharpening};
use crate::raw::camera::{Balance, CameraColor};
use crate::raw::noise::Part;
use culler_image::{Frame as Place, PixelBuf, Sensor, SensorBuf};

/// Pixels of the sensor around those shown that count for them: 27 for color
/// noise, or 26 if they are averaged by 2, and 3 of those for turning.
const AROUND: f64 = 34.0;

/// Pixels of the result that count for its neighbors when they are sharpened.
const SHARPENED: u32 = 12;

/// What developing a piece of a photo needs to know of the rest of it.
///
/// All pieces of a photo fit together, and have the brightness that
/// [`super::develop_raw`] gives the reduced photo.
pub struct Whole {
    color: CameraColor,
    tone: Tone,
    sharpening: Sharpening,
    /// The exposure, and how much brighter corners get.
    stops: f32,
    corner: f32,
    orientation: u8,
    /// The crop, in pixels of the sensor.
    frame: Frame,
    full_size: (u32, u32),
    /// The brightness of areas, and the size in pixels of the picture that this
    /// was measured on, of which it covers a little more.
    area: Area,
    measured: (u32, u32),
    covered: (f32, f32),
    /// The noise with every pixel, and in averages of 2 x 2.
    noise: [Option<f64>; 2],
}

/// Where to read `patches` for [`whole`]: small parts all over a photo of this
/// size.
pub fn noise_patches(full: (u32, u32)) -> Vec<Place> {
    const SIDE: u32 = 96;
    let (columns, rows) = (12, 8);
    let start = |i: u32, count: u32, limit: u32| {
        let room = u64::from(limit.saturating_sub(SIDE));
        (room * u64::from(2 * i + 1) / u64::from(2 * count)) as u32 & !1
    };
    let places = (0..rows).flat_map(|row| (0..columns).map(move |column| (column, row)));
    places
        .map(|(column, row)| Place {
            left: start(column, columns, full.0),
            top: start(row, rows, full.1),
            width: SIDE.min(full.0),
            height: SIDE.min(full.1),
        })
        .collect()
}

/// `reduced` is the photo as it is read for a picture of `max_edge` pixels, with
/// [`super::sensor_edge`]. `patches` are the parts that [`noise_patches`] names,
/// with every pixel, or in averages of 2 x 2, or both: pieces can be developed
/// from what there are patches of. The rest is as in [`super::develop_raw`].
pub fn whole(
    reduced: &Sensor,
    patches: &[Sensor],
    g: &Geometry,
    p: &Params,
    max_edge: u32,
    with_lens: bool,
) -> Option<Whole> {
    let (camera, color) = camera_color(reduced, p)?;
    let balance = color.balance().after(reduced.neutral_for);
    let framed = Framed::new(reduced, g, Some(max_edge), &balance)?;
    let (area, covered) = framed.area(&color);
    let noise = [1, 2].map(|by| {
        let pixels = |s: &&Sensor| s.reduced == by && is_sound(&s.pixels);
        let patches: Vec<(&SensorBuf, Balance)> = (patches.iter().filter(pixels))
            .map(|s| (&s.pixels, color.balance().after(s.neutral_for)))
            .collect();
        (!patches.is_empty()).then(|| noise_of(&patches, by))
    });
    let stops = p.exposure.clamp(-5.0, 5.0) + camera.offset;
    Some(Whole {
        color,
        tone: Tone::new(p, stops),
        sharpening: p.sharpening,
        stops,
        corner: lens_light(reduced, with_lens),
        orientation: g.orientation,
        frame: Frame::new(reduced.full_size, g.crop.as_ref()),
        full_size: reduced.full_size,
        area,
        measured: (framed.width, framed.height),
        covered,
        noise,
    })
}

fn is_sound(pixels: &SensorBuf) -> bool {
    let count = pixels.width as usize * pixels.height as usize;
    count > 0 && pixels.rgb.len() == count * 3
}

impl Whole {
    /// The size of the finished picture, upright. `by` is 1 for every pixel, or 2
    /// for half of them.
    pub fn size(&self, by: u32) -> (u32, u32) {
        let (width, height) = self.stored_size(by);
        match swaps_axes(self.orientation) {
            true => (height, width),
            false => (width, height),
        }
    }

    /// The white balance to read pieces for.
    pub fn multipliers(&self) -> [f32; 3] {
        self.color.balance().multipliers()
    }

    /// The part of the sensor to read for a `part` of the picture of that size,
    /// in averages of `by`. `None` if there is no such part.
    pub fn sensor_frame(&self, part: Place, by: u32) -> Option<Place> {
        if !(1..=2).contains(&by) || !part.is_inside(self.size(by)) {
            return None;
        }
        let (around, _) = self.sharpened(part, by);
        let size = self.stored_size(by);
        let frame = self.frame.part(size, around);
        let (columns, rows) = extent(&frame);
        let span = |(low, high): (f64, f64), full: u32| {
            // What does not fill a square of `by` is left out.
            let full = f64::from(full - full % by);
            // Outside of the photo, its last pixels go on, which are smoothed like
            // all others.
            let low = (low.clamp(0.0, full) - AROUND).clamp(0.0, full - 1.0) as u32 & !1;
            let high = (high.clamp(0.0, full) + AROUND).ceil();
            let high = high.clamp(f64::from(low) + 1.0, full) as u32;
            (low, (high - low).next_multiple_of(by))
        };
        if self.full_size.0 < by || self.full_size.1 < by {
            return None;
        }
        let (left, width) = span(columns, self.full_size.0);
        let (top, height) = span(rows, self.full_size.1);
        Some(Place {
            left,
            top,
            width,
            height,
        })
    }

    /// Develops a `part` of the picture from what was read for it, in averages of
    /// [`Sensor::reduced`]. `None` if that is too little, or if no patches were
    /// given for it.
    pub fn develop(&self, s: &Sensor, part: Place) -> Option<PixelBuf> {
        let by = s.reduced;
        let needed = self.sensor_frame(part, by)?;
        let src = &s.pixels;
        let read = Place {
            left: s.origin.0,
            top: s.origin.1,
            width: src.width.checked_mul(by)?,
            height: src.height.checked_mul(by)?,
        };
        let holds = |start: u32, length: u32, needed: u32, more: u32| {
            start.is_multiple_of(by) && start <= needed && start + length >= needed + more
        };
        if !is_sound(src)
            || s.full_size != self.full_size
            || !read.is_inside(self.full_size)
            || !holds(read.left, read.width, needed.left, needed.width)
            || !holds(read.top, read.height, needed.top, needed.height)
        {
            return None;
        }
        let noise = self.noise[by as usize - 1]?;

        // Everything has its place in the whole photo, and only then in what was
        // read, or pieces would not fit together.
        let size = self.stored_size(by);
        let (around, inner) = self.sharpened(part, by);
        let part = Part {
            left: ((needed.left - read.left) / by) as usize,
            top: ((needed.top - read.top) / by) as usize,
            width: (needed.width / by) as usize,
            height: (needed.height / by) as usize,
        };
        let balance = self.color.balance().after(s.neutral_for);
        let pixels = smooth_color_beyond(src, by, &balance, part, noise);
        let corner = (needed.left / by, needed.top / by);
        let view = View {
            width: part.width as u32,
            height: part.height as u32,
            pixels: &pixels,
        };
        let pixels = self.cut(view, corner, size, around, by);

        let light = Light {
            color: &self.color,
            tone: &self.tone,
            stops: self.stops,
            corner: self.corner,
            frame: &self.frame,
            full_size: self.full_size,
            area: &self.area,
            covered: (
                self.covered.0 * size.0 as f32 / self.measured.0 as f32,
                self.covered.1 * size.1 as f32 / self.measured.1 as f32,
            ),
            size,
        };
        let mut image = light.develop(&pixels, around);
        let scale = Scale {
            pixel: (self.frame.long_edge() / f64::from(size.0.max(size.1))) as f32,
            averaged: by,
        };
        sharpen(&mut image, &self.sharpening, scale, usize::MAX);
        Some(orient(cut_out(&image, inner), self.orientation))
    }

    /// Before it is turned upright.
    fn stored_size(&self, by: u32) -> (u32, u32) {
        let (width, height) = self.frame.reduced(by).size(None);
        if self.frame.is_turned() {
            return (width, height);
        }
        // Half a pixel at the end may have been rounded up, but is not read.
        let most = |full: u32| (full / by).max(1);
        (
            width.min(most(self.full_size.0)),
            height.min(most(self.full_size.1)),
        )
    }

    /// A part of the upright picture with what counts for sharpening it, not
    /// upright, and where it is in that.
    fn sharpened(&self, part: Place, by: u32) -> (Place, Place) {
        let size = self.stored_size(by);
        let inner = stored(part, self.size(by), self.orientation);
        let span = |start: u32, length: u32, limit: u32| {
            let low = start.saturating_sub(SHARPENED);
            (low, (start + length + SHARPENED).min(limit) - low)
        };
        let (left, width) = span(inner.left, inner.width, size.0);
        let (top, height) = span(inner.top, inner.height, size.1);
        let around = Place {
            left,
            top,
            width,
            height,
        };
        let inner = Place {
            left: inner.left - left,
            top: inner.top - top,
            ..inner
        };
        (around, inner)
    }

    /// Cuts a part of the picture of this `size` out of pixels that start at
    /// `corner` of the photo, and turns it straight. Never scales it: a crop that
    /// ends within a pixel would otherwise blur all others.
    fn cut(
        &self,
        view: View<f32>,
        corner: (u32, u32),
        size: (u32, u32),
        part: Place,
        by: u32,
    ) -> Vec<[f32; 3]> {
        let frame = self.frame.reduced(by);
        if frame.is_turned() {
            return frame.turned(view, corner, size, part);
        }
        // Whole pixels, the nearest ones.
        let start = |start: f64, length: u32, limit: u32| {
            (start.round() as u32).min((limit / by).saturating_sub(length))
        };
        let left = start(frame.left(), size.0, self.full_size.0) + part.left - corner.0;
        let top = start(frame.top(), size.1, self.full_size.1) + part.top - corner.1;
        let place = Frame::whole_pixels(left, top, (part.width, part.height));
        crop_and_scale(view, &place, (part.width, part.height))
    }
}

/// Where a part of an upright picture of this size is before it is turned.
fn stored(part: Place, (width, height): (u32, u32), orientation: u8) -> Place {
    let (left, top) = (part.left, part.top);
    let (right, bottom) = (width - left - part.width, height - top - part.height);
    let (left, top) = match orientation {
        2 => (right, top),
        3 => (right, bottom),
        4 => (left, bottom),
        5 => (top, left),
        6 => (top, right),
        7 => (bottom, right),
        8 => (bottom, left),
        _ => (left, top),
    };
    let (width, height) = match swaps_axes(orientation) {
        true => (part.height, part.width),
        false => (part.width, part.height),
    };
    Place {
        left,
        top,
        width,
        height,
    }
}

fn cut_out(image: &PixelBuf, part: Place) -> PixelBuf {
    let (start, length) = (part.left as usize * 3, part.width as usize * 3);
    let rows = image.rgb.chunks_exact(image.width as usize * 3);
    let rows = rows.skip(part.top as usize).take(part.height as usize);
    PixelBuf {
        width: part.width,
        height: part.height,
        rgb: rows
            .flat_map(|row| &row[start..start + length])
            .copied()
            .collect(),
    }
}
