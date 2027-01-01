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

/// How many rows are sharpened at a time, which takes memory for each.
const SHARPENED_ROWS: usize = 512;

/// The most pixels to read for one of the [`Whole::jobs`], and into how many parts
/// they cut the picture at most, across and down.
const MAX_JOB: u64 = 8_000_000;
const MAX_CUTS: u32 = 12;

/// Develops a photo in pieces that fit together, and have the brightness that
/// [`super::develop_raw`] gives the reduced photo.
///
/// Two things are measured on all of the photo: [`Brightness`] and [`Noise`].
/// Everything but [`Self::develop`] works without them.
pub struct Whole {
    color: CameraColor,
    tone: Tone,
    sharpening: Sharpening,
    /// The exposure, and how much brighter corners get.
    stops: f32,
    corner: f32,
    geometry: Geometry,
    /// The crop, in pixels of the sensor.
    frame: Frame,
    full_size: (u32, u32),
}

/// The brightness of areas of a photo, for its white balance and crop.
#[derive(Debug, Clone, PartialEq)]
pub struct Brightness {
    area: Area,
    /// The size in pixels of the picture that this was measured on, and how much of
    /// it is covered, which is a little more.
    measured: (u32, u32),
    covered: (f32, f32),
}

impl Brightness {
    pub(super) fn new(framed: &Framed, color: &CameraColor) -> Brightness {
        let (area, covered) = framed.area(color);
        Brightness {
            area,
            measured: (framed.width, framed.height),
            covered,
        }
    }

    /// The memory it takes.
    pub fn bytes(&self) -> usize {
        self.area.bytes()
    }

    pub(super) fn area(&self) -> &Area {
        &self.area
    }

    /// The width and height that the area covers of a picture of this size.
    pub(super) fn covered(&self, size: (u32, u32)) -> (f32, f32) {
        if size == self.measured {
            return self.covered;
        }
        (
            self.covered.0 * size.0 as f32 / self.measured.0 as f32,
            self.covered.1 * size.1 as f32 / self.measured.1 as f32,
        )
    }
}

/// One of the [`Whole::jobs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Job {
    /// The whole pieces that it is for.
    pub pieces: Place,
    /// What to develop: those and one pixel around them, as far as the picture goes.
    /// The graphics chip mixes it in at the edges of pieces.
    pub part: Place,
}

/// How much noise a photo has for its white balance, with every pixel or in
/// averages of 2 x 2.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Noise {
    by: u32,
    variance: f64,
}

/// Where to read the patches for [`Whole::noise`]: small parts all over a photo of this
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

/// `s` may be without pixels. The rest is as in [`super::develop_raw`].
pub fn whole(s: &Sensor, g: &Geometry, p: &Params, with_lens: bool) -> Option<Whole> {
    let (camera, color) = camera_color(s, p)?;
    if s.full_size.0 == 0 || s.full_size.1 == 0 {
        return None;
    }
    let stops = p.exposure.clamp(-5.0, 5.0) + camera.offset;
    Some(Whole {
        color,
        tone: Tone::new(p, stops),
        sharpening: p.sharpening,
        stops,
        corner: lens_light(s, with_lens),
        geometry: *g,
        frame: Frame::new(s.full_size, g.crop.as_ref()),
        full_size: s.full_size,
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
        match swaps_axes(self.geometry.orientation) {
            true => (height, width),
            false => (width, height),
        }
    }

    /// The white balance to read pieces for.
    pub fn multipliers(&self) -> [f32; 3] {
        self.color.balance().multipliers()
    }

    /// The brightness of areas, as [`super::develop_raw_and_brightness`] gives it
    /// with the picture. `reduced` is what that is made from for `max_edge`.
    pub fn brightness(&self, reduced: &Sensor, max_edge: u32) -> Option<Brightness> {
        if reduced.full_size != self.full_size {
            return None;
        }
        let balance = self.color.balance().after(reduced.neutral_for);
        let framed = Framed::new(reduced, &self.geometry, Some(max_edge), &balance)?;
        Some(Brightness::new(&framed, &self.color))
    }

    /// The noise, from the parts that [`noise_patches`] names, in the averages that
    /// pieces will be read in.
    pub fn noise(&self, patches: &[Sensor]) -> Option<Noise> {
        let by = patches.first()?.reduced;
        if !patches
            .iter()
            .all(|s| s.reduced == by && is_sound(&s.pixels))
        {
            return None;
        }
        let patches: Vec<(&SensorBuf, Balance)> = patches
            .iter()
            .map(|s| (&s.pixels, self.color.balance().after(s.neutral_for)))
            .collect();
        Some(Noise {
            by,
            variance: noise_of(&patches, by),
        })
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

    /// What to develop, one after the other, so that all of `shown` is there: whole
    /// pieces with this `side`, or exactly that if it is 1. They are cut so that as
    /// little as possible is read twice, and none takes much memory. Empty if there is
    /// no such part, or no way to cut it like that.
    pub fn jobs(&self, shown: Place, side: u32, by: u32) -> Vec<Job> {
        let size = self.size(by);
        if side == 0 || !shown.is_inside(size) {
            return Vec::new();
        }
        let span = |start: u32, length: u32| (start / side, (start + length).div_ceil(side));
        let columns = span(shown.left, shown.width);
        let rows = span(shown.top, shown.height);
        // Jobs of so many columns and rows.
        let cut = |across: u32, down: u32| -> Vec<Job> {
            let starts = |(start, end): (u32, u32), step: u32| (start..end).step_by(step as usize);
            starts(rows, down)
                .flat_map(|row| starts(columns, across).map(move |column| (column, row)))
                .map(|(column, row)| {
                    let (left, top) = (column * side, row * side);
                    let end = |start: u32, step: u32, last: u32, limit: u32| {
                        (start + step).min(last).saturating_mul(side).min(limit)
                    };
                    let pieces = Place {
                        left,
                        top,
                        width: end(column, across, columns.1, size.0) - left,
                        height: end(row, down, rows.1, size.1) - top,
                    };
                    Job {
                        pieces,
                        part: with_neighbors(pieces, size),
                    }
                })
                .collect()
        };
        // On the sensor, where a job for a turned picture is larger.
        let cost = |job: &Job| -> Option<u64> {
            let read = self.sensor_frame(job.part, by)?;
            let pixels = u64::from(read.width / by) * u64::from(read.height / by);
            (pixels <= MAX_JOB).then_some(pixels)
        };
        let count = |(start, end): (u32, u32)| end - start;
        let mut best: Option<(u64, Vec<Job>)> = None;
        for (across, down) in (1..=MAX_CUTS).flat_map(|a| (1..=MAX_CUTS).map(move |d| (a, d))) {
            let (across, down) = (count(columns).div_ceil(across), count(rows).div_ceil(down));
            let jobs = cut(across, down);
            if let Some(sum) = jobs.iter().map(cost).sum::<Option<u64>>()
                && best.as_ref().is_none_or(|(least, _)| sum < *least)
            {
                best = Some((sum, jobs));
            }
        }
        best.map_or_else(Vec::new, |(_, jobs)| jobs)
    }

    /// Develops a `part` of the picture from what was read for it, in averages of
    /// [`Sensor::reduced`]. `None` if that is too little, or if the noise is that
    /// of other averages.
    pub fn develop(
        &self,
        brightness: &Brightness,
        noise: &Noise,
        s: &Sensor,
        part: Place,
    ) -> Option<PixelBuf> {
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
            || noise.by != by
            || s.full_size != self.full_size
            || !read.is_inside(self.full_size)
            || !holds(read.left, read.width, needed.left, needed.width)
            || !holds(read.top, read.height, needed.top, needed.height)
        {
            return None;
        }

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
        let smooth = smooth_color_beyond(src, by, &balance, part, noise.variance);
        let corner = (needed.left / by, needed.top / by);
        let view = View {
            width: part.width as u32,
            height: part.height as u32,
            pixels: &smooth,
        };
        let pixels = self.cut(view, corner, size, around, by);
        // Each is four times as large as the result.
        drop(smooth);

        let light = Light {
            color: &self.color,
            tone: &self.tone,
            stops: self.stops,
            corner: self.corner,
            frame: &self.frame,
            full_size: self.full_size,
            area: brightness.area(),
            covered: brightness.covered(size),
            size,
        };
        let mut image = light.develop(&pixels, around);
        drop(pixels);
        let scale = Scale {
            pixel: (self.frame.long_edge() / f64::from(size.0.max(size.1))) as f32,
            averaged: by,
        };
        sharpen(&mut image, &self.sharpening, scale, SHARPENED_ROWS);
        Some(orient(cut_out(&image, inner), self.geometry.orientation))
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
        let inner = stored(part, self.size(by), self.geometry.orientation);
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

/// One pixel more on each side, as far as a picture of this size goes.
fn with_neighbors(part: Place, size: (u32, u32)) -> Place {
    let span = |start: u32, length: u32, limit: u32| {
        let low = start.saturating_sub(1);
        (low, (start + length + 1).min(limit) - low)
    };
    let (left, width) = span(part.left, part.width, size.0);
    let (top, height) = span(part.top, part.height, size.1);
    Place {
        left,
        top,
        width,
        height,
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
