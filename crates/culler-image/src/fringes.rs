//! Finds how far a lens draws red and blue from green, in the photo itself.
//!
//! Small tiles with strong edges, all over the photo, tell for themselves where red
//! and blue fit green best: where their correlation is highest. Through all of them
//! goes one curve over the distance from the middle.

use crate::ImageError;
use crate::shift::{ColorShift, Curve};
use std::sync::{Mutex, PoisonError};

/// The side of a tile, in squares of 2 x 2 sensor pixels.
const TILE: usize = 128;
/// From one tile to the next. They overlap by half.
const STEP: usize = TILE / 2;
/// The most tiles that are measured.
const MOST_TILES: usize = 1500;
/// A tile counts only if its colors fit this well.
const FIT: f32 = 0.9;
/// From here on, a pixel may be clipped.
const CLIPPED: f32 = 0.93;
/// Squares around a tile that count for it: to smooth it a little, and to take away
/// what changes slowly.
const SMOOTH: usize = 2;
const SLOW: usize = 8;
const AROUND: usize = SMOOTH + SLOW;
/// How many squares further to look for the best fit.
const LAG: usize = 4;
const LAGS: usize = 2 * LAG + 1;
/// The photo is divided into rings by distance, and each into quarters.
const RINGS: usize = 10;
/// The fewest tiles that a curve rests on.
const FEWEST: usize = 100;
/// Nearer to the middle than this, there is little to gain.
const INNER: f32 = 0.3;

/// Reads levels of a mosaic that is in memory: one number for each pixel, 0 for black
/// and 1 for a full sensor.
pub(crate) trait Levels: Sync {
    /// Gives the width and height of a part that starts at `left` and `top`, which
    /// are even and may lie outside.
    fn read(
        &self,
        corner: (i32, i32),
        size: (u32, u32),
        into: &mut Vec<f32>,
    ) -> Result<(), ImageError>;
}

/// What one tile says.
#[derive(Debug, Clone, Copy, PartialEq)]
#[doc(hidden)]
pub struct Tile {
    /// Distance from the middle, 1 in the corners.
    pub distance: f32,
    /// 0 to 3.
    pub quarter: usize,
    /// Outwards, in sensor pixels, and how uncertain that is, squared. For red and
    /// blue.
    pub shifts: [Option<(f32, f32)>; 2],
}

/// A mosaic to be measured.
pub(crate) struct Mosaic<'a, L> {
    pub levels: &'a L,
    pub size: (u32, u32),
    /// The colors of the first square.
    pub colors: [u8; 4],
    /// As [`crate::shift::Around::offsets`].
    pub offsets: [(f32, f32); 2],
}

impl<L: Levels> Mosaic<'_, L> {
    pub fn tiles(&self, threads: usize) -> Result<Vec<Tile>, ImageError> {
        let places = self.choose(threads)?;
        let found = in_parallel(places.len(), threads, Work::default, |work, i| {
            self.measure(places[i], work)
        })?;
        Ok(found.into_iter().flatten().collect())
    }

    /// From the middle of the photo to that of a tile: where to, in pixels, and how
    /// far, of the way to a corner.
    fn place(&self, (left, top): (usize, usize)) -> ([f32; 2], f32) {
        let middle = [self.size.0, self.size.1].map(|length| length as f32 / 2.0);
        let away = [left, top].map(|at| (at + TILE) as f32);
        let away = [away[0] - middle[0], away[1] - middle[1]];
        let corner = middle[0].hypot(middle[1]);
        (away, away[0].hypot(away[1]) / corner)
    }

    /// The tiles with the strongest edges, all over the photo. Each is named by its
    /// corner, in sensor pixels.
    fn choose(&self, threads: usize) -> Result<Vec<(usize, usize)>, ImageError> {
        let (width, height) = (self.size.0 as usize / 2, self.size.1 as usize / 2);
        let (columns, rows) = (width / STEP, height / STEP);
        if columns < 2 || rows < 2 {
            return Ok(Vec::new());
        }
        // How much there is to see in each square of `STEP`; `None` if it is clipped.
        let edges = in_parallel(rows, threads, Vec::new, |values, row| {
            self.edges(row, columns, values)
        })?;
        let mut all = Vec::new();
        for row in 0..rows - 1 {
            for column in 0..columns - 1 {
                let four = [(0, 0), (0, 1), (1, 0), (1, 1)];
                let four = four.map(|(down, across)| edges[row + down][column + across]);
                let sum: Option<f32> = four.into_iter().sum();
                let corner = (column * STEP * 2, row * STEP * 2);
                let (away, distance) = self.place(corner);
                if let Some(sum) = sum {
                    let group = ring(distance) * 4 + quarter(away);
                    all.push((sum, group, corner));
                }
            }
        }
        all.sort_by(|a, b| b.0.total_cmp(&a.0));
        // First as many for each part of the photo, then the best of the others.
        let mut counts = [0; RINGS * 4];
        let (first, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|(_, group, _)| {
            counts[*group] += 1;
            counts[*group] <= MOST_TILES / (RINGS * 4)
        });
        let places = first.into_iter().chain(rest).map(|(.., corner)| corner);
        Ok(places.take(MOST_TILES).collect())
    }

    /// How steep green is towards the middle of the photo, squared, in a row of
    /// squares, from a few samples of each.
    fn edges(
        &self,
        row: usize,
        columns: usize,
        values: &mut Vec<f32>,
    ) -> Result<Vec<Option<f32>>, ImageError> {
        const EVERY: usize = 8;
        let width = columns * STEP * 2;
        let green = usize::from(self.colors[1] != 1);
        let mut edges = vec![Some(0.0_f32); columns];
        for line in (0..STEP).step_by(EVERY) {
            let top = (row * STEP + line) * 2;
            self.levels
                .read((0, top as i32), (width as u32, 5), values)?;
            let (one, other) = (&values[..width], &values[4 * width..]);
            let down = top as f32 - self.size.1 as f32 / 2.0;
            for (column, edges) in edges.iter_mut().enumerate() {
                let start = column * STEP * 2;
                let (one, other) = (&one[start..][..STEP * 2], &other[start..][..STEP * 2]);
                let across = (start + STEP) as f32 - self.size.0 as f32 / 2.0;
                let far = across.hypot(down).max(1.0);
                let (right, down) = (across / far, down / far);
                let mut sum = 0.0;
                let mut most = 0.0_f32;
                for x in (1 - green..STEP * 2 - 4).step_by(2) {
                    let root = |value: f32| value.max(0.0).sqrt();
                    let here = root(one[x]);
                    let steep = (root(one[x + 4]) - here) * right + (root(other[x]) - here) * down;
                    sum += steep * steep;
                    most = most.max(one[x]);
                }
                *edges = edges.filter(|_| most < CLIPPED).map(|before| before + sum);
            }
        }
        Ok(edges)
    }

    /// `None` if the tile is clipped.
    fn measure(&self, corner: (usize, usize), work: &mut Work) -> Result<Option<Tile>, ImageError> {
        const SIDE: usize = TILE + 2 * AROUND;
        let start = |at: usize| at as i32 - 2 * AROUND as i32;
        let side = 2 * SIDE as u32;
        let from = (start(corner.0), start(corner.1));
        self.levels.read(from, (side, side), &mut work.values)?;
        if work.values.iter().any(|&value| value > CLIPPED) {
            return Ok(None);
        }
        let planes = [0, 1, 2].map(|color| {
            let places = (0..4).filter(|&place| usize::from(self.colors[place]) == color);
            let places: Vec<usize> = places.collect();
            let share = 1.0 / places.len().max(1) as f32;
            work.plane.clear();
            for rows in work.values.as_chunks::<{ 4 * SIDE }>().0 {
                work.plane.extend((0..SIDE).map(|x| {
                    let at = |place: &usize| rows[place / 2 * 2 * SIDE + 2 * x + place % 2];
                    (places.iter().map(at).sum::<f32>() * share).max(0.0).sqrt()
                }));
            }
            detail(&work.plane, SIDE)
        });
        let (away, distance) = self.place(corner);
        let far = away[0].hypot(away[1]).max(1.0);
        let out = [away[0] / far, away[1] / far];
        let shifts = [0, 1].map(|color| {
            let best = best_fit(&planes[1], &planes[2 * color])?;
            let (right, down) = self.offsets[color];
            let along = |x: f32, y: f32| x * out[0] + y * out[1];
            let shift = along(2.0 * best.at[0] + right, 2.0 * best.at[1] + down);
            let [xx, xy, yy] = best.uncertain;
            let squared = along(along(xx, xy), along(xy, yy));
            Some((shift, 4.0 * squared))
        });
        Ok(Some(Tile {
            distance,
            quarter: quarter(away),
            shifts,
        }))
    }
}

/// Memory to be used again.
#[derive(Default)]
struct Work {
    values: Vec<f32>,
    plane: Vec<f32>,
}

/// The results of `job` for each number, in order.
fn in_parallel<W, T: Send>(
    count: usize,
    threads: usize,
    begin: impl Fn() -> W + Sync,
    job: impl Fn(&mut W, usize) -> Result<T, ImageError> + Sync,
) -> Result<Vec<T>, ImageError> {
    let mut results: Vec<Option<Result<T, ImageError>>> = (0..count).map(|_| None).collect();
    let places = Mutex::new(results.iter_mut().enumerate());
    let next = || places.lock().unwrap_or_else(PoisonError::into_inner).next();
    let work = || {
        let mut work = begin();
        while let Some((index, place)) = next() {
            *place = Some(job(&mut work, index));
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..threads.min(count) {
            scope.spawn(work);
        }
        work();
    });
    results.into_iter().flatten().collect()
}

fn ring(distance: f32) -> usize {
    ((distance * RINGS as f32) as usize).min(RINGS - 1)
}

fn quarter([right, down]: [f32; 2]) -> usize {
    usize::from(right >= 0.0) + 2 * usize::from(down >= 0.0)
}

/// The fine detail in the middle of a plane, a tile, fading out towards its edges.
fn detail(plane: &[f32], side: usize) -> Vec<f32> {
    /// A Gauss curve with a width of 0.7.
    const WEIGHTS: [f32; 5] = [0.0096, 0.2054, 0.5700, 0.2054, 0.0096];
    let mut across = vec![0.0; plane.len()];
    for (out, row) in across.chunks_exact_mut(side).zip(plane.chunks_exact(side)) {
        for (out, near) in out[SMOOTH..].iter_mut().zip(row.windows(5)) {
            *out = near.iter().zip(WEIGHTS).map(|(v, w)| v * w).sum();
        }
    }
    let mut smooth = vec![0.0; plane.len()];
    for (y, out) in smooth.chunks_exact_mut(side).enumerate() {
        if y < SMOOTH || y + SMOOTH >= side {
            continue;
        }
        for (i, weight) in WEIGHTS.into_iter().enumerate() {
            let row = &across[(y + i - SMOOTH) * side..][..side];
            for (out, value) in out.iter_mut().zip(row) {
                *out += value * weight;
            }
        }
    }
    let mut out = Vec::with_capacity(TILE * TILE);
    let mut columns = vec![0.0_f32; side];
    for y in AROUND..AROUND + TILE {
        columns.fill(0.0);
        for row in smooth[(y - SLOW) * side..(y + SLOW + 1) * side].chunks_exact(side) {
            for (sum, value) in columns.iter_mut().zip(row) {
                *sum += value;
            }
        }
        const COUNT: usize = 2 * SLOW + 1;
        let row = &smooth[y * side + AROUND..][..TILE];
        let near = columns[SMOOTH..].windows(COUNT);
        out.extend(
            row.iter()
                .zip(near)
                .map(|(value, near)| value - near.iter().sum::<f32>() / (COUNT * COUNT) as f32),
        );
    }
    let mean = out.iter().sum::<f32>() / out.len() as f32;
    let window: Vec<f32> = (0..TILE)
        .map(|i| {
            let turn = std::f32::consts::TAU * i as f32 / (TILE - 1) as f32;
            0.5 - 0.5 * turn.cos()
        })
        .collect();
    for (row, down) in out.as_chunks_mut::<TILE>().0.iter_mut().zip(&window) {
        for (value, across) in row.iter_mut().zip(&window) {
            *value = (*value - mean) * across * down;
        }
    }
    out
}

/// Where one picture fits another best.
struct Best {
    /// How far it is shifted right and down, in squares.
    at: [f32; 2],
    /// How uncertain that is: the variance across, that of both, and down.
    uncertain: [f32; 3],
}

/// `None` if `other` does not look like `one`.
fn best_fit(one: &[f32], other: &[f32]) -> Option<Best> {
    let strength = dot(one, one) * dot(other, other);
    if strength.is_nan() || strength <= 1e-12 {
        return None;
    }
    let scale = 1.0 / strength.sqrt();
    let fit = |row: usize, column: usize| {
        let (skipped, moved) = (LAG.saturating_sub(row), row.saturating_sub(LAG));
        let rows = one.as_chunks::<TILE>().0.iter().skip(skipped);
        let others = other.as_chunks::<TILE>().0.iter().skip(moved);
        let (skipped, moved) = (LAG.saturating_sub(column), column.saturating_sub(LAG));
        let count = TILE - skipped - moved;
        let rows = rows.zip(others);
        rows.map(|(one, other)| dot(&one[skipped..][..count], &other[moved..][..count]))
            .sum::<f32>()
    };
    // Uphill from no shift at all. That takes a third of looking everywhere.
    let mut fits = [[None; LAGS]; LAGS];
    let mut at = |i: usize, j: usize| *fits[i][j].get_or_insert_with(|| fit(i, j));
    let (mut row, mut column) = (LAG, LAG);
    loop {
        let mut best = (row, column);
        let mut most = at(row, column);
        for (i, j) in (0..9).map(|n| (row - 1 + n / 3, column - 1 + n % 3)) {
            let value = at(i, j);
            if value > most {
                (best, most) = ((i, j), value);
            }
        }
        if best == (row, column) {
            // Between two places it can be a little better.
            if most * scale < FIT - 0.1 {
                return None;
            }
            break;
        }
        (row, column) = best;
        // Two more on each side are needed.
        let inside = 2..LAGS - 2;
        if !inside.contains(&row) || !inside.contains(&column) {
            return None;
        }
    }
    // A curved surface through 5 x 5 of them, as powers of both directions.
    let mut powers: [[f32; 5]; 5] =
        std::array::from_fn(|i| powers(std::array::from_fn(|j| at(row + i - 2, column + j - 2))));
    for j in 0..5 {
        let down = self::powers(std::array::from_fn(|i| powers[i][j]));
        for (row, value) in powers.iter_mut().zip(down) {
            row[j] = value;
        }
    }
    let (mut x, mut y) = (0.0_f32, 0.0_f32);
    let mut found = None;
    for _ in 0..8 {
        let [px, py] = [x, y].map(derivatives);
        let sum = |a: &[f32; 5], b: &[f32; 5]| -> f32 {
            let rows = powers.iter().zip(b);
            rows.map(|(row, b)| row.iter().zip(a).map(|(v, a)| v * a).sum::<f32>() * b)
                .sum::<f32>()
                * scale
        };
        let (gx, gy) = (sum(&px[1], &py[0]), sum(&px[0], &py[1]));
        let (xx, xy, yy) = (
            -sum(&px[2], &py[0]),
            -sum(&px[1], &py[1]),
            -sum(&px[0], &py[2]),
        );
        let size = xx * yy - xy * xy;
        if !(size > 0.0 && xx > 0.0) {
            return None;
        }
        // The inverse.
        let (a, b, c) = (yy / size, -xy / size, xx / size);
        found = Some((sum(&px[0], &py[0]), [a, b, c]));
        x += a * gx + b * gy;
        y += b * gx + c * gy;
        if x.abs() > 1.0 || y.abs() > 1.0 {
            return None;
        }
    }
    let (fit, inverse) = found.filter(|(fit, _)| *fit >= FIT)?;
    // What does not fit counts as noise.
    let noise = (1.0 - fit * fit).max(0.0) / (TILE * TILE) as f32;
    Some(Best {
        at: [column as f32 - LAG as f32 + x, row as f32 - LAG as f32 + y],
        uncertain: inverse.map(|v| v * noise),
    })
}

/// The curve through five values at -2 to 2, as factors of the powers of the place.
fn powers([a, b, c, d, e]: [f32; 5]) -> [f32; 5] {
    [
        c,
        (a - 8.0 * b + 8.0 * d - e) / 12.0,
        (-a + 16.0 * b - 30.0 * c + 16.0 * d - e) / 24.0,
        (-a + 2.0 * b - 2.0 * d + e) / 12.0,
        (a - 4.0 * b + 6.0 * c - 4.0 * d + e) / 24.0,
    ]
}

/// The powers of `t`, how fast they change, and how fast that does.
fn derivatives(t: f32) -> [[f32; 5]; 3] {
    let (t2, t3) = (t * t, t * t * t);
    [
        [1.0, t, t2, t3, t2 * t2],
        [0.0, 1.0, 2.0 * t, 3.0 * t2, 4.0 * t3],
        [0.0, 0.0, 2.0, 6.0 * t, 12.0 * t2],
    ]
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let (a, more_a) = a.as_chunks::<8>();
    let (b, more_b) = b.as_chunks::<8>();
    let mut sums = [0.0_f32; 8];
    for (a, b) in a.iter().zip(b) {
        for i in 0..8 {
            sums[i] += a[i] * b[i];
        }
    }
    let more: f32 = more_a.iter().zip(more_b).map(|(a, b)| a * b).sum();
    sums.iter().sum::<f32>() + more
}

/// The curves through all tiles. Each is used only if it clearly helps.
pub(crate) fn curves(tiles: &[Tile]) -> ColorShift {
    let [red, blue] = [0, 1].map(|color| curve(tiles, color));
    ColorShift { red, blue }
}

fn curve(tiles: &[Tile], color: usize) -> Curve {
    /// Of a tile, in sensor pixels, however sharp it is.
    const UNCERTAIN: f32 = 0.1;
    let found = tiles.iter().filter_map(|tile| {
        let (shift, squared) = tile.shifts[color]?;
        Some((tile, shift, squared))
    });
    let found: Vec<_> = found.collect();
    if found.len() < FEWEST {
        return Curve::default();
    }
    let mut counts = [[0.0_f32; 4]; RINGS];
    for (tile, ..) in &found {
        counts[ring(tile.distance)][tile.quarter] += 1.0;
    }
    // No quarter of a ring counts for much more than the others, or one thing in the
    // photo could bend the curve.
    let share = |tile: &Tile| {
        let ring = &counts[ring(tile.distance)];
        let own = ring[tile.quarter];
        let others = (ring.iter().sum::<f32>() - own) / 3.0;
        (others.max(4.0) / own).min(1.0)
    };
    let points: Vec<(f64, f64, f64)> = found
        .iter()
        .map(|(tile, shift, squared)| {
            let weight = share(tile) / (squared + UNCERTAIN * UNCERTAIN);
            (tile.distance.into(), (*shift).into(), weight.into())
        })
        .collect();
    let mut distances: Vec<f32> = found.iter().map(|(tile, ..)| tile.distance).collect();
    distances.sort_by(f32::total_cmp);
    let end = distances[(distances.len() - 1) * 97 / 100];

    let mut factors = [0.0_f64; 3];
    let at = |factors: &[f64; 3], r: f64| {
        let r2 = r * r;
        r * (factors[0] + r2 * (factors[1] + r2 * factors[2]))
    };
    for _ in 0..40 {
        let off: Vec<f64> = points
            .iter()
            .map(|(r, d, _)| (d - at(&factors, *r)).abs())
            .collect();
        let usual = 1.5 * median(off.iter().copied()) + 1e-6;
        let mut sums = [[0.0_f64; 4]; 3];
        for ((r, d, weight), off) in points.iter().zip(&off) {
            // Single wrong ones count for little.
            let weight = weight / (1.0 + (off / usual).powi(2));
            let terms = [*r, r.powi(3), r.powi(5)];
            for (row, term) in sums.iter_mut().zip(terms) {
                for (sum, other) in row.iter_mut().zip([terms[0], terms[1], terms[2], *d]) {
                    *sum += weight * term * other;
                }
            }
        }
        // A little pull towards a straight line, for where there are few tiles.
        for (i, pull) in [0.1, 1.0, 1.0].into_iter().enumerate() {
            sums[i][i] += pull;
        }
        factors = solve(sums);
    }
    let curve = Curve {
        factors: factors.map(|f| f as f32),
        end,
    };
    let outer: Vec<(usize, f64, f64)> = found
        .iter()
        .filter(|(tile, ..)| tile.distance > INNER)
        .map(|(tile, shift, _)| {
            let left = shift - curve.at(tile.distance);
            (tile.quarter, shift.abs().into(), left.abs().into())
        })
        .collect();
    // What there is before and after, in the middle, in these tiles.
    let change = |is_wanted: &dyn Fn(usize) -> bool| {
        let inside = || outer.iter().filter(|(quarter, ..)| is_wanted(*quarter));
        let before = median(inside().map(|(_, before, _)| *before));
        (before, median(inside().map(|(.., after)| *after)))
    };
    let helps = |(before, after): (f64, f64)| after <= before / 2.0 && before - after >= 0.2;
    // A shift that is only seen on one side of the middle can be anything, and one that
    // is right there can be wrong elsewhere.
    let quarters = (0..4).filter(|&quarter| {
        let count = outer.iter().filter(|(own, ..)| *own == quarter).count();
        count >= FEWEST / 20 && helps(change(&|own| own == quarter))
    });
    if quarters.count() >= 3 && helps(change(&|_| true)) && curve.is_sound() {
        curve
    } else {
        Curve::default()
    }
}

/// 0 if there is none.
fn median(values: impl Iterator<Item = f64>) -> f64 {
    let mut values: Vec<f64> = values.collect();
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied().unwrap_or(0.0)
}

/// Three equations with three unknowns, of which the last column is the result.
fn solve(mut rows: [[f64; 4]; 3]) -> [f64; 3] {
    for i in 0..3 {
        for j in 0..3 {
            if i != j {
                let part = rows[j][i] / rows[i][i];
                for k in i..4 {
                    rows[j][k] -= part * rows[i][k];
                }
            }
        }
    }
    [0, 1, 2].map(|i| rows[i][3] / rows[i][i])
}
