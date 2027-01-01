//! How far a picture is from Lightroom's export of the same photo.

use culler_image::PixelBuf;
use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};

pub type Lab = [f64; 3];

/// Color differences are CIEDE2000: 1 is hardly visible, 5 is obvious.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Score {
    pub median: f64,
    /// What 95 percent of the pixels stay below.
    pub p95: f64,
    /// Mean difference in lightness, positive if ours is brighter.
    pub brightness: f64,
    /// Length of the mean difference in a and b.
    pub cast: f64,
    /// How much more colorful ours is, in percent.
    pub saturation: f64,
}

/// Compares a Display P3 picture with an sRGB export of the same framing.
/// Both are scaled to 640 pixels and blurred, so that they need not be aligned.
pub fn compare(ours: &PixelBuf, export: &PixelBuf) -> Score {
    // Within a pixel of the smaller picture: otherwise they show different crops.
    let height = f64::from(ours.width) * f64::from(export.height) / f64::from(export.width);
    let tolerance = 1.0 + f64::from(ours.height) / f64::from(ours.height.min(export.height));
    assert!(
        (height - f64::from(ours.height)).abs() <= tolerance,
        "{} x {} is not the shape of {} x {}",
        ours.width,
        ours.height,
        export.width,
        export.height
    );
    let long = export.width.max(export.height);
    let scaled = |v: u32| ((f64::from(v) * 640.0 / f64::from(long)).round() as u32).max(1);
    let (width, height) = (scaled(export.width), scaled(export.height));
    let lab = |image: &PixelBuf, to_xyz: &Matrix| {
        let small = shrink(image, width, height);
        let pixels = small.as_chunks::<3>().0;
        let lab: Vec<Lab> = pixels.iter().map(|&p| to_lab(p, to_xyz)).collect();
        blur(&lab, width as usize)
    };
    let (ours, export) = (lab(ours, &P3_TO_XYZ), lab(export, &SRGB_TO_XYZ));

    // Exports may be signed at the bottom.
    let (w, h) = (f64::from(width), f64::from(height));
    let is_signed = |i: usize| {
        let (x, y) = ((i % width as usize) as f64, (i / width as usize) as f64);
        y >= (0.86 * h).floor() && x >= (0.33 * w).floor() && x < (0.67 * w).floor()
    };
    let pairs: Vec<(Lab, Lab)> = ours
        .into_iter()
        .zip(export)
        .enumerate()
        .filter(|(i, _)| !is_signed(*i))
        .map(|(_, pair)| pair)
        .collect();
    let mut errors: Vec<f64> = pairs.iter().map(|(a, b)| ciede2000(*a, *b)).collect();
    errors.sort_by(f64::total_cmp);
    let count = pairs.len() as f64;
    let mean = |i: usize| pairs.iter().map(|(a, b)| a[i] - b[i]).sum::<f64>() / count;
    let chroma = |lab: &Lab| lab[1].hypot(lab[2]);
    let ours: f64 = pairs.iter().map(|(a, _)| chroma(a)).sum();
    let theirs: f64 = pairs.iter().map(|(_, b)| chroma(b)).sum();
    Score {
        median: errors[errors.len() / 2],
        p95: errors[errors.len() * 95 / 100],
        brightness: mean(0),
        cast: mean(1).hypot(mean(2)),
        saturation: 100.0 * (ours / theirs - 1.0),
    }
}

/// Averages pixels, on stored values.
fn shrink(image: &PixelBuf, width: u32, height: u32) -> Vec<u8> {
    let view = ImageRef::new(image.width, image.height, &image.rgb, PixelType::U8x3).unwrap();
    let mut out = Image::new(width, height, PixelType::U8x3);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Box));
    Resizer::new().resize(&view, &mut out, &options).unwrap();
    out.into_vec()
}

/// The mean of 15 x 15 pixels, cut off at the borders.
fn blur(values: &[Lab], width: usize) -> Vec<Lab> {
    const RADIUS: usize = 7;
    let height = values.len() / width;
    let along = |values: &[Lab], count: usize, index: &dyn Fn(usize, usize) -> usize| {
        let mut out = vec![[0.0; 3]; values.len()];
        for line in 0..values.len() / count {
            for i in 0..count {
                let near = i.saturating_sub(RADIUS)..(i + RADIUS + 1).min(count);
                let size = near.len() as f64;
                let mut sum = [0.0; 3];
                for j in near {
                    let value = values[index(line, j)];
                    sum = [0, 1, 2].map(|c| sum[c] + value[c]);
                }
                out[index(line, i)] = sum.map(|v| v / size);
            }
        }
        out
    };
    let across = along(values, width, &|y, x| y * width + x);
    along(&across, height, &|x, y| y * width + x)
}

pub type Matrix = [[f64; 3]; 3];

/// Linear light to XYZ, adapted from D65 to D50 with the Bradford method.
pub const SRGB_TO_XYZ: Matrix = [
    [0.4360657, 0.3851515, 0.1430784],
    [0.2224932, 0.7168870, 0.0606198],
    [0.0139239, 0.0970813, 0.7140994],
];
pub const P3_TO_XYZ: Matrix = [
    [0.5151464, 0.2920100, 0.1571393],
    [0.2412003, 0.6922225, 0.0665771],
    [-0.0010501, 0.0418783, 0.7842765],
];
/// D50.
const WHITE: [f64; 3] = [0.9642957, 1.0, 0.8251046];

pub fn to_lab(pixel: [u8; 3], to_xyz: &Matrix) -> Lab {
    let linear = pixel.map(|v| {
        let v = f64::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    let [x, y, z] = [0, 1, 2].map(|i| {
        let v: f64 = (0..3).map(|j| to_xyz[i][j] * linear[j]).sum();
        let v = v / WHITE[i];
        const EDGE: f64 = 6.0 / 29.0;
        if v > EDGE.powi(3) {
            v.cbrt()
        } else {
            v / (3.0 * EDGE * EDGE) + 4.0 / 29.0
        }
    });
    [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

/// The color difference of Sharma, Wu and Dalal, 2005.
pub fn ciede2000([l1, a1, b1]: Lab, [l2, a2, b2]: Lab) -> f64 {
    let seventh = |c: f64| (c.powi(7) / (c.powi(7) + 25_f64.powi(7))).sqrt();
    let g = 0.5 * (1.0 - seventh((a1.hypot(b1) + a2.hypot(b2)) / 2.0));
    let (a1, a2) = (a1 * (1.0 + g), a2 * (1.0 + g));
    let (c1, c2) = (a1.hypot(b1), a2.hypot(b2));
    let hue = |a: f64, b: f64| {
        if a == 0.0 && b == 0.0 {
            0.0
        } else {
            b.atan2(a).to_degrees().rem_euclid(360.0)
        }
    };
    let (h1, h2) = (hue(a1, b1), hue(a2, b2));
    let is_gray = c1 * c2 == 0.0;

    let turn = h2 - h1;
    let turn = match turn {
        _ if is_gray => 0.0,
        t if t > 180.0 => t - 360.0,
        t if t < -180.0 => t + 360.0,
        t => t,
    };
    let (dl, dc) = (l2 - l1, c2 - c1);
    let dh = 2.0 * (c1 * c2).sqrt() * (turn / 2.0).to_radians().sin();

    let (l, c, sum) = ((l1 + l2) / 2.0, (c1 + c2) / 2.0, h1 + h2);
    let h = match (h1 - h2).abs() {
        _ if is_gray => sum,
        apart if apart <= 180.0 => sum / 2.0,
        _ if sum < 360.0 => (sum + 360.0) / 2.0,
        _ => (sum - 360.0) / 2.0,
    };
    let cos = |degrees: f64| degrees.to_radians().cos();
    let t = 1.0 - 0.17 * cos(h - 30.0) + 0.24 * cos(2.0 * h) + 0.32 * cos(3.0 * h + 6.0)
        - 0.20 * cos(4.0 * h - 63.0);
    let bend = 30.0 * (-((h - 275.0) / 25.0).powi(2)).exp();
    let rotation = -(2.0 * bend).to_radians().sin() * 2.0 * seventh(c);
    let off = (l - 50.0).powi(2);
    let l = dl / (1.0 + 0.015 * off / (20.0 + off).sqrt());
    let c_part = dc / (1.0 + 0.045 * c);
    let h_part = dh / (1.0 + 0.015 * c * t);
    (l * l + c_part * c_part + h_part * h_part + rotation * c_part * h_part).sqrt()
}
