//! Puts red and blue where green is. A lens draws them a little larger or smaller,
//! and averages of a mosaic have them half a pixel apart.

use crate::Frame;
use std::sync::{Mutex, OnceLock, PoisonError};

/// The most that a color is moved, in sensor pixels.
pub(crate) const MOST: f32 = 4.0;
/// The pixels around a part that count for it: as far as colors move, and what is
/// needed to read between pixels. Even, so that squares of 2 x 2 stay whole.
pub(crate) const REACH: u32 = FAR + 1;
/// How far a color can come from: [`MOST`], and between six pixels.
const FAR: u32 = MOST as u32 + 3;
/// Rows that one thread works on at a time.
const BAND: usize = 64;

/// How far from green a lens draws a color, along the line from the middle of the
/// photo: this many sensor pixels at a distance of `r`, which is 1 in the corners:
/// `r (a + b r² + c r⁴)`. From `end` on, it stays proportional to the distance.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Curve {
    /// `a`, `b` and `c`.
    pub factors: [f32; 3],
    pub end: f32,
}

/// The [`Curve`]s of red and blue in one photo. By default nothing is moved.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ColorShift {
    pub red: Curve,
    pub blue: Curve,
}

impl Curve {
    /// Shift and distance, divided.
    fn factor(&self, squared: f32) -> f32 {
        let [a, b, c] = self.factors;
        let squared = squared.min(self.end * self.end);
        a + squared * (b + squared * c)
    }

    /// The shift at a distance of `r`.
    pub fn at(&self, r: f32) -> f32 {
        r * self.factor(r * r)
    }

    /// Whether it can be used. It can come from another process.
    pub(crate) fn is_sound(&self) -> bool {
        let is_known = self.factors.iter().all(|f| f.is_finite()) && self.end.is_finite();
        is_known && (0..=100).all(|i| self.at(i as f32 / 100.0).abs() <= MOST)
    }
}

impl ColorShift {
    pub fn is_none(&self) -> bool {
        [self.red, self.blue]
            .iter()
            .all(|curve| curve.factors == [0.0; 3])
    }

    pub(crate) fn is_sound(&self) -> bool {
        self.red.is_sound() && self.blue.is_sound()
    }
}

/// What there is to read: pixels of `by` x `by` sensor pixels.
pub(crate) struct Around<'a> {
    pub rgb: &'a [u16],
    /// Where they are in the whole photo, in such pixels.
    pub frame: Frame,
    /// Of the whole photo, in such pixels.
    pub size: (u32, u32),
    /// Of the whole photo, in sensor pixels.
    pub full_size: (u32, u32),
    pub by: u32,
    /// How far right and down of its pixel's middle red was measured, and blue, in
    /// sensor pixels.
    pub offsets: [(f32, f32); 2],
}

/// Reads red and blue where green was measured in a `part` of the photo, given like
/// [`Around::frame`]. `out` has room for just that. Each pixel depends only on its
/// place in the whole photo.
pub(crate) fn align(
    from: &Around,
    part: Frame,
    shift: &ColorShift,
    threads: usize,
    out: &mut [u16],
) {
    let width = part.width as usize;
    assert_eq!(out.len(), width * part.height as usize * 3);
    let bands = Mutex::new(out.chunks_mut(width * BAND * 3).enumerate());
    let next = || bands.lock().unwrap_or_else(PoisonError::into_inner).next();
    let work = || {
        let mut work = Work::default();
        while let Some((index, out)) = next() {
            let band = Frame {
                top: part.top + (index * BAND) as u32,
                height: (out.len() / (width * 3)) as u32,
                ..part
            };
            from.align_band(band, shift, &mut work, out);
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..threads.min((part.height as usize).div_ceil(BAND)) {
            scope.spawn(work);
        }
        work();
    });
}

/// Memory to be used again.
#[derive(Default)]
struct Work {
    /// One color, and more around it than is asked for.
    plane: Vec<f32>,
    /// The same of green: what is finer than a pixel or two.
    fine: Vec<f32>,
    lines: Vec<f32>,
}

impl Around<'_> {
    /// The samples of a row from column `left` on. Both are places in the photo.
    fn row(&self, y: u32, left: u32, width: u32) -> &[[u16; 3]] {
        let start = (y - self.frame.top) * self.frame.width + left - self.frame.left;
        let samples = &self.rgb[start as usize * 3..][..width as usize * 3];
        samples.as_chunks::<3>().0
    }

    fn align_band(&self, band: Frame, shift: &ColorShift, work: &mut Work, out: &mut [u16]) {
        let Work { plane, fine, lines } = work;
        let around = |at: u32, length: u32, full: u32| {
            let start = at.saturating_sub(FAR);
            (start, (at + length + FAR).min(full) - start)
        };
        let (left, width) = around(band.left, band.width, self.size.0);
        let (top, height) = around(band.top, band.height, self.size.1);
        let area = Frame {
            left,
            top,
            width,
            height,
        };
        // In a mosaic, the missing colors were filled in with the fine detail and the
        // grain of green. Moved, those would no longer fit it, and make colored grain.
        // So they stay where they are, and only the rest is moved.
        let is_filled = self.by == 1;
        if is_filled {
            self.fine_green(area, lines, fine);
        }
        let rows = out.chunks_exact_mut(band.width as usize * 3);
        for (y, out) in (band.top..).zip(rows) {
            let from = self.row(y, band.left, band.width);
            for (out, from) in out.as_chunks_mut::<3>().0.iter_mut().zip(from) {
                out[1] = from[1];
            }
        }
        for (color, curve) in [(0, &shift.red), (2, &shift.blue)] {
            plane.clear();
            for y in top..top + height {
                let from = self.row(y, left, width).iter();
                plane.extend(from.map(|pixel| f32::from(pixel[color])));
            }
            if is_filled {
                for (value, fine) in plane.iter_mut().zip(&*fine) {
                    *value -= fine;
                }
            }
            self.shift(plane, area, band, self.offsets[color / 2], curve, lines);
            let rows = out.chunks_exact_mut(band.width as usize * 3);
            let moved = lines.chunks_exact(band.width as usize);
            for (y, (out, moved)) in rows.zip(moved).enumerate() {
                let out = out.as_chunks_mut::<3>().0;
                // What is below 0 or above the largest number becomes that.
                if is_filled {
                    let start = (y + (band.top - top) as usize) * width as usize;
                    let fine = &fine[start + (band.left - left) as usize..];
                    for ((out, moved), fine) in out.iter_mut().zip(moved).zip(fine) {
                        out[color] = (moved + fine + 0.5) as u16;
                    }
                } else {
                    for (out, moved) in out.iter_mut().zip(moved) {
                        out[color] = (moved + 0.5) as u16;
                    }
                }
            }
        }
    }

    /// What green has beyond a slightly blurred one. With less blur, grain gets softer
    /// by the shift, and with more, stronger and more colored than it was. With this
    /// much, it stays as it was in photos.
    fn fine_green(&self, area: Frame, lines: &mut Vec<f32>, fine: &mut Vec<f32>) {
        /// A Gauss curve with a width of 0.6.
        const MIDDLE: f32 = 0.667;
        const BESIDE: f32 = (1.0 - MIDDLE) / 2.0;
        let all = self.frame.width as usize;
        let skipped = (area.left - self.frame.left) as usize;
        lines.resize(all, 0.0);
        fine.clear();
        let last = self.size.1 - 1;
        for y in area.top..area.top + area.height {
            let rows = [y.saturating_sub(1), y, (y + 1).min(last)];
            let rows = rows.map(|y| self.row(y, self.frame.left, self.frame.width));
            for (x, blurred) in lines.iter_mut().enumerate() {
                let [above, own, below] = rows.map(|row| f32::from(row[x][1]));
                *blurred = own * MIDDLE + (above + below) * BESIDE;
            }
            for x in skipped..skipped + area.width as usize {
                let beside = lines[x.saturating_sub(1)] + lines[(x + 1).min(all - 1)];
                let blurred = lines[x] * MIDDLE + beside * BESIDE;
                fine.push(f32::from(rows[1][x][1]) - blurred);
            }
        }
    }

    /// Reads the `plane` of an `area` where the lens has put what belongs into each
    /// pixel of the band, which goes to `lines`. First along rows and then along
    /// columns, each time between six pixels. `right` and `down` are the offsets of
    /// the color.
    fn shift(
        &self,
        plane: &mut Vec<f32>,
        area: Frame,
        band: Frame,
        (right, down): (f32, f32),
        curve: &Curve,
        lines: &mut Vec<f32>,
    ) {
        let by = self.by as f32;
        // Every pixel of a mosaic has all colors by now.
        let (right, down) = match self.by {
            1 => (0.0, 0.0),
            _ => (right / by, down / by),
        };
        // From the middle of the photo to the middle of a pixel, in sensor pixels.
        let middle = [self.full_size.0, self.full_size.1].map(|length| length as f32 / 2.0);
        let corner = middle[0].hypot(middle[1]);
        let away = |at: u32, middle: f32| (at as f32 + 0.5) * by - middle;
        // How many pixels further out to read, for each that a pixel is away.
        let factor = |x: f32, y: f32| {
            let squared = (x * x + y * y) / (corner * corner);
            curve.factor(squared) / (corner * by)
        };
        let weights = weights();
        // The places of six pixels, the third of which is at or before `at`. Where the
        // area ends, so does the photo.
        let six = |at: i32, start: u32, length: u32| {
            let at = at - start as i32;
            [-2, -1, 0, 1, 2, 3].map(|i| (at + i).clamp(0, length as i32 - 1) as usize)
        };
        let width = band.width as usize;
        lines.resize(width * area.height as usize, 0.0);
        let rows = plane.chunks_exact(area.width as usize);
        for ((y, line), from) in (area.top..).zip(lines.chunks_exact_mut(width)).zip(rows) {
            let down = away(y, middle[1]);
            for (x, line) in (band.left..).zip(line) {
                let across = away(x, middle[0]);
                let step = across * factor(across, down) - right;
                let whole = step.floor();
                let places = six(x as i32 + whole as i32, area.left, area.width);
                *line = between(weights, places.map(|i| from[i]), step - whole);
            }
        }
        plane.clear();
        for y in band.top..band.top + band.height {
            let away_down = away(y, middle[1]);
            for (i, x) in (band.left..band.left + band.width).enumerate() {
                let step = away_down * factor(away(x, middle[0]), away_down) - down;
                let whole = step.floor();
                let places = six(y as i32 + whole as i32, area.top, area.height);
                let values = places.map(|row| lines[row * width + i]);
                plane.push(between(weights, values, step - whole));
            }
        }
        std::mem::swap(plane, lines);
    }
}

/// How finely the way from one pixel to the next is divided.
const STEPS: usize = 256;

/// What each of six pixels counts for a place between the third and the fourth, for
/// each step of the way (Lanczos). Four pixels would be quicker, but grain would get
/// softer: in averages, red and blue are always moved a quarter of a pixel or so.
fn weights() -> &'static [[f32; 6]; STEPS + 1] {
    static WEIGHTS: OnceLock<[[f32; 6]; STEPS + 1]> = OnceLock::new();
    WEIGHTS.get_or_init(|| {
        let wave = |x: f64| match x * std::f64::consts::PI {
            0.0 => 1.0,
            turn => turn.sin() / turn,
        };
        std::array::from_fn(|step| {
            let t = step as f64 / STEPS as f64;
            let all: [f64; 6] = std::array::from_fn(|i| {
                let away = i as f64 - 2.0 - t;
                wave(away) * wave(away / 3.0)
            });
            let sum: f64 = all.iter().sum();
            all.map(|weight| (weight / sum) as f32)
        })
    })
}

/// A value `t` of the way from the third to the fourth.
fn between(weights: &[[f32; 6]; STEPS + 1], values: [f32; 6], t: f32) -> f32 {
    let weights = &weights[(t * STEPS as f32 + 0.5) as usize];
    let parts = values
        .iter()
        .zip(weights)
        .map(|(value, weight)| value * weight);
    parts.sum()
}
