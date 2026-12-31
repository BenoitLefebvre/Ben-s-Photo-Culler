//! Whether a photo is sharp where the camera focused, from the width of the
//! edges there. No model is involved: an edge that is soft already changes less
//! when it is blurred a little more.
//!
//! The limits come from a trial with real photos. Strong blur is mostly found,
//! slight blur is not.

use crate::decode::{Budget, Stop, gray::gray};
use crate::{FocusArea, meta};
use std::path::Path;

/// Tightly packed brightness, 8 bits for each pixel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GrayPicture {
    pub width: u32,
    pub height: u32,
    pub gray: Vec<u8>,
}

/// What can be said of a photo at its focus point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sharpness {
    Sharp,
    Blurred,
    /// In between, nothing there to go by, or no focus point is known.
    NotSure,
}

/// Runs in the helper process.
pub(crate) fn of_photo(path: &Path, budget: &Budget) -> Result<Sharpness, Stop> {
    let metadata = meta::metadata(path)?;
    if metadata.focus.is_empty() {
        return Ok(Sharpness::NotSure);
    }
    let picture = gray(path, budget)?;
    Ok(picture.map_or(Sharpness::NotSure, |picture| {
        of_picture(&picture, metadata.dimensions, &metadata.focus)
    }))
}

/// `dimensions` are those of the photo. In a picture of another shape, which has
/// black bars or is a crop, the focus point would be elsewhere.
fn of_picture(picture: &GrayPicture, dimensions: (u32, u32), points: &[FocusArea]) -> Sharpness {
    let shape = |(width, height): (u32, u32)| f64::from(width) / f64::from(height);
    let ratio = shape((picture.width, picture.height)) / shape(dimensions);
    if (0.98..1.02).contains(&ratio) {
        sharpness(picture, points)
    } else {
        Sharpness::NotSure
    }
}

/// All widths are given for a picture as wide as this.
const REFERENCE: f32 = 4096.0;
/// Up to this width, a picture is one of the small ones that cameras add.
const SMALL: u32 = 2048;
/// The limits were found with pictures up to `SMALL` and from about this width
/// on. Between them, both have to agree that a photo is blurred.
const LARGE: u32 = 3000;
/// In a smaller picture even a sharp photo looks blurred.
pub(crate) const SMALLEST: u32 = 1600;
/// The side of a tile in a large picture, in pixels.
const TILE: usize = 64;
/// How many tiles are looked at in each direction, with the focus point in the
/// middle one, and how far from it they count.
const TILES: usize = 13;
const REACH: f32 = 5.0;
/// With fewer tiles than this there is no answer.
const MIN_TILES: usize = 5;
/// Which of the widths counts, from the sharpest: a photo is as sharp as the
/// best parts of what the camera focused on.
const SHARP_PART: f32 = 0.3;

/// `points` are the focus areas, in parts of the picture as stored. Without any,
/// it is not sure.
pub fn sharpness(picture: &GrayPicture, points: &[FocusArea]) -> Sharpness {
    let long_edge = picture.width.max(picture.height);
    let sharp = if long_edge <= SMALL { 1.9 } else { 1.3 };
    let blurred = if long_edge <= LARGE { 2.65 } else { 1.9 };
    let Some(widths) = edge_width(picture, points) else {
        return Sharpness::NotSure;
    };
    // Without a direction, the trial went by half the width, which let a blurred
    // photo pass for sharp. Now both have to agree.
    let (at_most, at_least) = match widths.widest {
        Some(widest) => [(widths.all + widest) / 2.0; 2].into(),
        None => (widths.all, widths.all / 2.0),
    };
    if at_most <= sharp {
        Sharpness::Sharp
    } else if at_least > blurred {
        Sharpness::Blurred
    } else {
        Sharpness::NotSure
    }
}

/// How wide the edges at the focus point are.
#[derive(Debug, Clone, Copy)]
struct Widths {
    /// Of all directions together.
    all: f32,
    /// In the direction where they are widest, which counts as much as all of
    /// them, since motion blurs only the edges across it. `None` if there are too
    /// few in each.
    widest: Option<f32>,
}

/// How wide the edges at the focus point are, in pixels of a picture that is
/// 4,096 wide. `None` if there are too few.
fn edge_width(picture: &GrayPicture, points: &[FocusArea]) -> Option<Widths> {
    let long_edge = picture.width.max(picture.height);
    if long_edge < SMALLEST {
        return None;
    }
    let scale = REFERENCE / long_edge as f32;
    let is_small = long_edge <= SMALL;
    let look = if is_small {
        Look {
            tile: (TILE as f32 / scale).round() as usize,
            scale,
            min_gradient: 5.0,
            min_edges: 24.0 / scale,
        }
    } else {
        Look {
            tile: TILE,
            scale,
            min_gradient: 6.0,
            min_edges: 24.0,
        }
    };
    let (mut part, focus) = Part::around(picture, focus_point(picture, points)?, look.tile);
    let mut found = look.edge_width(&part, focus);
    if is_small {
        return found;
    }
    // Wide edges have weak gradients, which count once the picture is smaller.
    for halvings in 1..=2 {
        if found.is_some() {
            break;
        }
        part = part.halved();
        let look = Look {
            tile: TILE >> halvings,
            scale: scale * (1 << halvings) as f32,
            min_gradient: 5.0,
            min_edges: look.min_edges / (1 << halvings) as f32,
        };
        found = look.edge_width(&part, focus);
    }
    found
}

/// The area nearest to the middle of all, and not that itself: between two groups
/// of areas there may be nothing in focus. `None` without any area.
fn focus_point(picture: &GrayPicture, points: &[FocusArea]) -> Option<(f32, f32)> {
    if points.is_empty() {
        return None;
    }
    let middle = |of: fn(&FocusArea) -> f32| {
        let mut places: Vec<_> = points.iter().map(of).collect();
        percentile(&mut places, 0.5)
    };
    let (x, y) = (middle(|area| area.x), middle(|area| area.y));
    let from_middle = |area: &&FocusArea| {
        let across = (area.x - x) * picture.width as f32;
        length((across, (area.y - y) * picture.height as f32))
    };
    let nearest = points
        .iter()
        .min_by(|a, b| from_middle(a).total_cmp(&from_middle(b)))?;
    Some((nearest.x.clamp(0.0, 1.0), nearest.y.clamp(0.0, 1.0)))
}

/// Sorts `values`, of which there must be one, and gives the one at this part of
/// them.
fn percentile(values: &mut [f32], part: f32) -> f32 {
    values.sort_unstable_by(f32::total_cmp);
    let place = part * (values.len() - 1) as f32;
    let before = place as usize;
    let after = (before + 1).min(values.len() - 1);
    values[before] + (values[after] - values[before]) * (place - before as f32)
}

/// A part of a picture, or what was made from it.
struct Part {
    width: usize,
    height: usize,
    light: Vec<f32>,
}

impl Part {
    /// The tiles around `point`, and where that is in them, in tiles.
    fn around(picture: &GrayPicture, point: (f32, f32), tile: usize) -> (Self, (f32, f32)) {
        let cut = |point: f32, length: u32| {
            let focus = point * length as f32 / tile as f32;
            let first = (focus - (TILES / 2) as f32).max(0.0) as usize;
            let end = ((first + TILES) * tile).min(length as usize);
            (first * tile..end, focus - first as f32)
        };
        let (columns, x) = cut(point.0, picture.width);
        let (rows, y) = cut(point.1, picture.height);
        let part = Self {
            width: columns.len(),
            height: rows.len(),
            light: rows
                .flat_map(|row| {
                    let start = row * picture.width as usize;
                    &picture.gray[start + columns.start..start + columns.end]
                })
                .map(|&light| f32::from(light))
                .collect(),
        };
        (part, (x, y))
    }

    /// Blurred with a Gaussian. What is outside counts as the pixel at the edge.
    fn blurred(&self, sigma: f32) -> Self {
        let reach = (sigma * 4.0).round() as isize;
        let weight = |x: isize| (-(x * x) as f32 / (2.0 * sigma * sigma)).exp();
        let mut weights: Vec<_> = (-reach..=reach).map(weight).collect();
        let total: f32 = weights.iter().sum();
        weights.iter_mut().for_each(|weight| *weight /= total);

        let width = self.width;
        let mut across = vec![0.0; self.light.len()];
        let mut both = vec![0.0; self.light.len()];
        if width == 0 {
            return self.with(both);
        }
        let mut padded = Vec::new();
        let rows = self.light.chunks_exact(width);
        for (from, to) in rows.zip(across.chunks_exact_mut(width)) {
            padded.clear();
            padded.extend(std::iter::repeat_n(from[0], reach as usize));
            padded.extend(from);
            padded.extend(std::iter::repeat_n(from[width - 1], reach as usize));
            for (weight, from) in weights.iter().zip(padded.windows(width)) {
                add(to, from, *weight);
            }
        }
        for (y, to) in (0..).zip(both.chunks_exact_mut(width)) {
            for (offset, weight) in (-reach..).zip(&weights) {
                let row = (y + offset).clamp(0, self.height as isize - 1) as usize * width;
                add(to, &across[row..row + width], *weight);
            }
        }
        self.with(both)
    }

    fn with(&self, light: Vec<f32>) -> Self {
        Self { light, ..*self }
    }

    /// Each pixel is the mean of four.
    fn halved(&self) -> Self {
        let (width, height) = (self.width / 2, self.height / 2);
        let mut light = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let at = 2 * y * self.width + 2 * x;
                let below = at + self.width;
                let sum = self.light[at..at + 2]
                    .iter()
                    .chain(&self.light[below..below + 2]);
                light.push(sum.sum::<f32>() / 4.0);
            }
        }
        Self {
            width,
            height,
            light,
        }
    }

    /// How fast the light changes to the right and down. Not for pixels at the
    /// edge.
    fn gradient(&self, at: usize) -> (f32, f32) {
        let half = |after: usize, before: usize| (self.light[after] - self.light[before]) / 2.0;
        (half(at + 1, at - 1), half(at + self.width, at - self.width))
    }

    fn steepness(&self, at: usize) -> f32 {
        length(self.gradient(at))
    }
}

fn add(to: &mut [f32], from: &[f32], weight: f32) {
    for (to, from) in to.iter_mut().zip(from) {
        *to += weight * from;
    }
}

fn length((x, y): (f32, f32)) -> f32 {
    (x * x + y * y).sqrt()
}

/// The edges in one tile: their widths, by the direction across them.
#[derive(Default)]
struct Tile {
    widths: [Vec<f32>; 4],
}

/// How a picture is looked at.
#[derive(Clone, Copy)]
struct Look {
    /// The side of a tile in pixels.
    tile: usize,
    /// How many pixels of the reference one pixel is.
    scale: f32,
    /// In gray levels for each pixel. Below it may be noise. Very strong noise is
    /// above it and counts as sharp edges, so that a blurred photo at a very high
    /// ISO can pass for sharp.
    min_gradient: f32,
    /// How many edge pixels a tile needs, and half as many for one direction.
    min_edges: f32,
}

impl Look {
    fn edge_width(&self, part: &Part, focus: (f32, f32)) -> Option<Widths> {
        let columns = part.width.div_ceil(self.tile);
        let tiles = self.tiles(part, columns);
        let (mut all, mut directions) = (Vec::new(), [const { Vec::new() }; 4]);
        for (place, tile) in tiles.into_iter().enumerate() {
            let center = |place: usize| place as f32 + 0.5;
            let from_focus = (
                center(place % columns) - focus.0,
                center(place / columns) - focus.1,
            );
            if length(from_focus) > REACH {
                continue;
            }
            let mut in_all = tile.widths.concat();
            if in_all.len() as f32 >= self.min_edges.max(6.0) {
                all.push(median(&mut in_all));
            }
            for (mut widths, medians) in tile.widths.into_iter().zip(&mut directions) {
                if widths.len() as f32 >= (self.min_edges / 2.0).max(4.0) {
                    medians.push(median(&mut widths));
                }
            }
        }
        if all.len() < MIN_TILES {
            return None;
        }
        let directions = directions.iter_mut();
        let known = directions.filter(|medians| medians.len() >= MIN_TILES);
        let widest = known.map(|medians| percentile(medians, SHARP_PART));
        Some(Widths {
            all: percentile(&mut all, SHARP_PART),
            widest: widest.max_by(f32::total_cmp),
        })
    }

    /// Finds the edges and how wide each is, from how much less steep it gets
    /// when the picture is blurred more: a sharp one half as steep, a wide one
    /// hardly less.
    fn tiles(&self, part: &Part, columns: usize) -> Vec<Tile> {
        /// So far from the border, what is outside does not count much.
        const BORDER: usize = 3;
        /// The tangent of an eighth of a half turn.
        const DIAGONAL: f32 = 0.4142;
        let (less, more) = (part.blurred(1.0), part.blurred(2.0));
        let width = part.width;
        let mut tiles = Vec::new();
        tiles.resize_with(columns * part.height.div_ceil(self.tile), Tile::default);
        for y in BORDER..part.height.saturating_sub(BORDER) {
            for x in BORDER..width.saturating_sub(BORDER) {
                let at = y * width + x;
                let gradient = less.gradient(at);
                let steepness = length(gradient);
                if steepness <= self.min_gradient {
                    continue;
                }
                let (across, down) = (gradient.0.abs(), gradient.1.abs());
                let (direction, after, before) = if down < across * DIAGONAL {
                    (0, at + 1, at - 1)
                } else if across < down * DIAGONAL {
                    (2, at + width, at - width)
                } else if gradient.0 * gradient.1 > 0.0 {
                    (1, at + width + 1, at - width - 1)
                } else {
                    (3, at - width + 1, at + width - 1)
                };
                // Only the steepest pixel across an edge.
                if steepness < less.steepness(after) || steepness <= less.steepness(before) {
                    continue;
                }
                let ratio = steepness / more.steepness(at).max(1e-3);
                let ratio = (ratio * ratio).clamp(1.0005, 4.8);
                let edge = ((4.0 - ratio) / (ratio - 1.0)).max(0.0).sqrt();
                let tile = &mut tiles[y / self.tile * columns + x / self.tile];
                tile.widths[direction].push(edge * self.scale);
            }
        }
        tiles
    }
}

/// The upper one of two in the middle.
fn median(values: &mut [f32]) -> f32 {
    let middle = values.len() / 2;
    *values.select_nth_unstable_by(middle, f32::total_cmp).1
}

#[cfg(test)]
mod tests;
