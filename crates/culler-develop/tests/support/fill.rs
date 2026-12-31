//! Fills in the two colors that each pixel of a sensor lacks, in pieces.

use rayon::prelude::*;

/// Balanced levels, one for each pixel.
pub struct Mosaic {
    pub width: usize,
    pub height: usize,
    pub values: Vec<f32>,
    /// Whether the first red pixel is in the second column, and in the second row.
    pub red: (usize, usize),
}

impl Mosaic {
    /// 0 for red, 1 for green, 2 for blue.
    pub fn color(&self, x: usize, y: usize) -> usize {
        ((x ^ self.red.0) & 1) + ((y ^ self.red.1) & 1)
    }
}

/// What a piece needs around it.
const MARGIN: usize = 12;

/// A part of the mosaic with its surroundings, mirrored at the edges.
struct Piece {
    width: usize,
    height: usize,
    values: Vec<f32>,
    /// Red, green or blue at the first four pixels.
    colors: [usize; 4],
}

impl Piece {
    fn new(m: &Mosaic, left: usize, top: usize, width: usize, height: usize) -> Self {
        let mirrored = |at: isize, size: usize| {
            let last = size as isize - 1;
            let at = if at < 0 { -at } else { at };
            (if at > last { 2 * last - at } else { at }) as usize
        };
        let margin = MARGIN as isize;
        let (width, height) = (width + 2 * MARGIN, height + 2 * MARGIN);
        let mut values = Vec::with_capacity(width * height);
        for y in 0..height as isize {
            let row = mirrored(top as isize + y - margin, m.height) * m.width;
            values.extend(
                (0..width as isize)
                    .map(|x| m.values[row + mirrored(left as isize + x - margin, m.width)]),
            );
        }
        let colors = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(x, y)| m.color(left + x, top + y));
        Self {
            width,
            height,
            values,
            colors,
        }
    }

    fn color(&self, x: usize, y: usize) -> usize {
        self.colors[(y & 1) * 2 + (x & 1)]
    }
}

/// Sums of five neighbors, `step` apart.
fn five(values: &[f32], step: usize) -> Vec<f32> {
    let mut out = vec![0.0; values.len()];
    let count = values.len() - 4 * step;
    for (k, out) in out[2 * step..][..count].iter_mut().enumerate() {
        *out = values[k]
            + values[k + step]
            + values[k + 2 * step]
            + values[k + 3 * step]
            + values[k + 4 * step];
    }
    out
}

/// Fills green in across and down, and judges afterwards which one is right, as in
/// "Demosaicing with directional filtering and a posteriori decision" by Menon,
/// Andriani and Calvagno (2007). Unlike there, both are mixed by how sure that is,
/// so that noise does not get a pattern from choices at random, and green stays
/// between its two neighbors, which keeps noise and bright rims from growing.
fn follow_edges(piece: &Piece) -> Vec<[f32; 3]> {
    let (width, height) = (piece.width, piece.height);
    let v = &piece.values;
    let count = v.len();
    let steps = [1, width];
    // The measured color less green, at red and blue pixels.
    let less = steps.map(|step| {
        let mut less = vec![0.0_f32; count];
        for y in 2..height - 2 {
            for x in 2..width - 2 {
                let i = y * width + x;
                if piece.color(x, y) != 1 {
                    let green = (v[i - step] + v[i + step]) / 2.0
                        + (2.0 * v[i] - v[i - 2 * step] - v[i + 2 * step]) / 4.0;
                    let (a, b) = (v[i - step], v[i + step]);
                    less[i] = v[i] - green.clamp(a.min(b), a.max(b));
                }
            }
        }
        less
    });
    // How much that changes around each pixel, in its own direction.
    let around = [0, 1].map(|way| {
        let (step, less) = (steps[way], &less[way]);
        let mut change = vec![0.0_f32; count];
        for i in step..count - step {
            // Only green pixels have others on both sides here; the rest give 0.
            change[i] = (less[i - step] - less[i + step]).abs();
        }
        five(&five(&change, 1), width)
    });
    // The part that across has in the mix.
    let mut part = vec![0.5_f32; count];
    for (part, (a, d)) in part.iter_mut().zip(around[0].iter().zip(&around[1])) {
        let (a, d) = ((a + 1e-6).powi(2), (d + 1e-6).powi(2));
        *part = d / (a + d);
    }
    let mix = |i: usize, across: f32, down: f32| part[i] * across + (1.0 - part[i]) * down;

    // Red and blue less green.
    let mut apart = [vec![0.0_f32; count], vec![0.0_f32; count]];
    for y in 5..height - 5 {
        for x in 5..width - 5 {
            let (i, color) = (y * width + x, piece.color(x, y));
            if color != 1 {
                apart[color / 2][i] = mix(i, less[0][i], less[1][i]);
            }
        }
    }
    // Red at blue pixels and the other way round: between the two diagonals.
    for y in 8..height - 8 {
        for x in 8..width - 8 {
            let (i, color) = (y * width + x, piece.color(x, y));
            if color == 1 {
                continue;
            }
            let own = &apart[color / 2];
            let other = &apart[1 - color / 2];
            let near = [i - width - 1, i + width + 1, i - width + 1, i + width - 1];
            let change = |a: usize, b: usize| {
                (other[a] - other[b]).abs() + (2.0 * own[i] - own[2 * a - i] - own[2 * b - i]).abs()
            };
            let (falls, rises) = (change(near[0], near[1]), change(near[2], near[3]));
            let (falls, rises) = ((falls + 1e-5).powi(2), (rises + 1e-5).powi(2));
            let w = rises / (falls + rises);
            let value = w * (other[near[0]] + other[near[1]]) / 2.0
                + (1.0 - w) * (other[near[2]] + other[near[3]]) / 2.0;
            apart[1 - color / 2][i] = value;
        }
    }
    let mut out = Vec::with_capacity((width - 2 * MARGIN) * (height - 2 * MARGIN));
    for y in MARGIN..height - MARGIN {
        for x in MARGIN..width - MARGIN {
            let i = y * width + x;
            let color = piece.color(x, y);
            let mut pixel;
            if color == 1 {
                let [red, blue] = [0, 1].map(|c| {
                    let a = &apart[c];
                    v[i] + mix(
                        i,
                        (a[i - 1] + a[i + 1]) / 2.0,
                        (a[i - width] + a[i + width]) / 2.0,
                    )
                });
                pixel = [red, v[i], blue];
            } else {
                let green = v[i] - apart[color / 2][i];
                pixel = [green + apart[0][i], green, green + apart[1][i]];
                pixel[color] = v[i];
            }
            out.push(pixel);
        }
    }
    out
}

pub const PIECE: usize = 1024;

/// One piece, for measuring.
pub fn one(m: &Mosaic, left: usize, top: usize) -> Vec<[f32; 3]> {
    follow_edges(&Piece::new(m, left, top, PIECE, PIECE))
}

/// All of it.
pub fn fill(m: &Mosaic) -> Vec<[f32; 3]> {
    let mut out = vec![[0.0; 3]; m.width * m.height];
    out.par_chunks_mut(m.width * PIECE)
        .enumerate()
        .for_each(|(row, out)| {
            let height = out.len() / m.width;
            for left in (0..m.width).step_by(PIECE) {
                let width = PIECE.min(m.width - left);
                let made = follow_edges(&Piece::new(m, left, row * PIECE, width, height));
                for (out, made) in out.chunks_exact_mut(m.width).zip(made.chunks_exact(width)) {
                    out[left..left + width].copy_from_slice(made);
                }
            }
        });
    out
}
