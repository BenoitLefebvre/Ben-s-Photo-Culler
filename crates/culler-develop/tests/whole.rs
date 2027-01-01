//! Developing made-up photos in pieces.

#[path = "support/dng.rs"]
mod dng;

use culler_develop::{
    Brightness, Geometry, Noise, Params, Sharpening, Whole, apply_geometry, develop_raw,
    develop_raw_and_brightness, noise_patches, output_size, sensor_part, white_balance, whole,
};
use culler_image::raw::RawFile;
use culler_image::{Frame, PixelBuf, SENSOR_BLACK, SENSOR_RANGE, Sensor, SensorBuf};
use culler_xmp::Crop;

const FULL: (u32, u32) = (520, 380);

/// From -0.5 to 0.5, without a pattern.
fn noise(x: u32, y: u32, color: u32) -> f32 {
    let mixed = x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263) ^ color << 20;
    let mixed = (mixed ^ (mixed >> 13)).wrapping_mul(1_274_126_177);
    ((mixed ^ (mixed >> 16)) & 1023) as f32 / 1023.0 - 0.5
}

/// A photo with every pixel, from its balanced colors, with grain.
fn photo(full: (u32, u32), grain: f32, color: impl Fn(u32, u32) -> [f32; 3]) -> Sensor {
    let multipliers = [1935.0 / 1024.0, 1.0, 1572.0 / 1024.0];
    let places = (0..full.1).flat_map(|y| (0..full.0).map(move |x| (x, y)));
    let rgb = places.flat_map(|(x, y)| {
        let color = color(x, y);
        [0, 1, 2].map(|c| {
            // Pixels resemble their neighbors where they are filled in.
            let v = color[c] + grain * noise(x / 2, y / 2, c as u32) * color[c].max(0.0).sqrt();
            ((v / multipliers[c]).min(1.0) * SENSOR_RANGE + SENSOR_BLACK).round() as u16
        })
    });
    Sensor {
        pixels: SensorBuf {
            width: full.0,
            height: full.1,
            rgb: rgb.collect(),
        },
        origin: (0, 0),
        reduced: 1,
        neutral_for: None,
        shift: Default::default(),
        full_size: full,
        orientation: 1,
        multipliers,
        cam_xyz: [
            [0.9396, -0.2598, -0.1207],
            [-0.4408, 1.2296, 0.2369],
            [-0.0505, 0.1575, 0.6077],
        ],
        as_shot: Some((5355.0, 4.8)),
        model: "EOS R5 Mark II".into(),
        lens: "RF24-105mm F2.8 L IS USM Z".into(),
    }
}

/// Bright and dark areas with fine lines and grain, and a lamp that is clipped.
fn busy(full: (u32, u32), grain: f32) -> Sensor {
    photo(full, grain, |x, y| {
        let wave = |v: u32, by: f32| 0.5 + 0.45 * (v as f32 / by).sin();
        let light = 0.02 + 0.5 * wave(x + y / 2, 90.0) * wave(y, 70.0);
        let far = (x as f32 - 260.0).hypot(y as f32 - 130.0);
        let lamp = 4.0 / (1.0 + ((far - 14.0) * 0.4).exp());
        let line = if (x * 3 + y * 2) % 23 < 5 { 0.4 } else { 1.0 };
        [wave(x, 9.0), wave(y, 13.0), wave(x + y, 31.0)].map(|v| light * line * (0.5 + v) + lamp)
    })
}

/// As the reader gives a part of it, in averages of `by`.
fn read(s: &Sensor, part: Frame, by: u32) -> Sensor {
    let (width, height) = (part.width / by, part.height / by);
    let mut rgb = Vec::new();
    for (y, x) in (0..height).flat_map(|y| (0..width).map(move |x| (y, x))) {
        for c in 0..3 {
            let mut sum = 0;
            for (dy, dx) in (0..by).flat_map(|dy| (0..by).map(move |dx| (dy, dx))) {
                let (x, y) = (part.left + x * by + dx, part.top + y * by + dy);
                sum += u32::from(s.pixels.rgb[((y * s.full_size.0 + x) * 3 + c) as usize]);
            }
            rgb.push(((sum + by * by / 2) / (by * by)) as u16);
        }
    }
    Sensor {
        pixels: SensorBuf { width, height, rgb },
        origin: (part.left, part.top),
        reduced: by,
        ..s.clone()
    }
}

fn all(size: (u32, u32)) -> Frame {
    Frame {
        left: 0,
        top: 0,
        width: size.0,
        height: size.1,
    }
}

/// A photo to be developed in pieces, with what was measured for that.
struct Measured {
    whole: Whole,
    brightness: Brightness,
    noise: [Noise; 2],
}

impl Measured {
    fn develop(&self, s: &Sensor, part: Frame) -> Option<PixelBuf> {
        let noise = &self.noise[usize::from(s.reduced == 2)];
        self.whole.develop(&self.brightness, noise, s, part)
    }
}

impl std::ops::Deref for Measured {
    type Target = Whole;

    fn deref(&self) -> &Whole {
        &self.whole
    }
}

fn without_pixels(s: &Sensor) -> Sensor {
    Sensor {
        pixels: SensorBuf::default(),
        reduced: 0,
        ..s.clone()
    }
}

/// Measured on the photo in averages of `by`.
fn whole_of(s: &Sensor, g: &Geometry, p: &Params, by: u32, max_edge: u32) -> Measured {
    let whole = whole(&without_pixels(s), g, p, true).unwrap();
    // A few are enough here.
    let places: Vec<Frame> = noise_patches(s.full_size).into_iter().step_by(13).collect();
    let noise = [1, 2].map(|by| {
        let patches: Vec<Sensor> = places.iter().map(|&place| read(s, place, by)).collect();
        whole.noise(&patches).unwrap()
    });
    let reduced = read(s, all(s.full_size), by);
    let brightness = whole.brightness(&reduced, max_edge).unwrap();
    Measured {
        whole,
        brightness,
        noise,
    }
}

/// Read and develop one piece.
fn piece(s: &Sensor, whole: &Measured, part: Frame, by: u32) -> PixelBuf {
    let place = whole.sensor_frame(part, by).unwrap();
    let image = whole.develop(&read(s, place, by), part).unwrap();
    assert_eq!((image.width, image.height), (part.width, part.height));
    image
}

fn strong() -> Params {
    Params {
        exposure: 0.4,
        shadows: 80.0,
        highlights: -80.0,
        contrast: 20.0,
        sharpening: Sharpening {
            amount: 150.0,
            radius: 3.0,
            detail: 100.0,
            ..Sharpening::default()
        },
        ..Params::default()
    }
}

fn crop(left: f32, top: f32, right: f32, bottom: f32, angle: f32) -> Option<Crop> {
    Some(Crop {
        left,
        top,
        right,
        bottom,
        angle,
    })
}

/// Pieces put together are the whole picture. The filter for color noise adds
/// numbers in another order for each, so a few pixels may be a level off, but
/// not along the edge of a piece.
#[test]
fn pieces_fit_together() {
    const SIDE: u32 = 130;
    const ODD: (u32, u32) = (521, 381);
    // The second has so much noise that some of it is below black.
    let photos = [busy(FULL, 0.03), busy(FULL, 0.3), busy(ODD, 0.03)];
    let below = |s: &Sensor| {
        s.pixels
            .rgb
            .iter()
            .any(|&v| f32::from(v) < SENSOR_BLACK - 300.0)
    };
    assert!(below(&photos[1]) && !below(&photos[0]));
    let (mut count, mut off, mut off_at_edges) = (0_u32, 0_u32, 0_u32);
    let mut look = |s: &Sensor, crop: Option<Crop>, orientation: u8, by: u32| {
        let g = Geometry { orientation, crop };
        let whole = whole_of(s, &g, &strong(), 4, 130);
        let size = whole.size(by);
        if by == 1 {
            assert_eq!(size, output_size(s.full_size, &g));
        }
        // What does not fill a square of `by` is not read.
        let full = Frame {
            width: s.full_size.0 / by * by,
            height: s.full_size.1 / by * by,
            ..all(s.full_size)
        };
        let expected = whole.develop(&read(s, full, by), all(size)).unwrap();
        // Nothing is left out at the end.
        let last = expected
            .rgb
            .rchunks(expected.width as usize * 3)
            .next()
            .unwrap();
        assert!(last.iter().any(|&v| v > 0), "{crop:?} {orientation} {by}");
        for top in (0..size.1).step_by(SIDE as usize) {
            for left in (0..size.0).step_by(SIDE as usize) {
                let part = Frame {
                    left,
                    top,
                    width: SIDE.min(size.0 - left),
                    height: SIDE.min(size.1 - top),
                };
                let found = piece(s, &whole, part, by);
                for (i, pixel) in found.rgb.as_chunks::<3>().0.iter().enumerate() {
                    let (x, y) = (i as u32 % part.width, i as u32 / part.width);
                    let at = ((top + y) * size.0 + left + x) as usize;
                    let other = &expected.rgb.as_chunks::<3>().0[at];
                    let apart = (0..3).map(|c| pixel[c].abs_diff(other[c])).max().unwrap();
                    assert!(apart <= 1, "{crop:?} {orientation} {part:?}: {x}, {y}");
                    count += 1;
                    if apart > 0 {
                        off += 1;
                        let is_edge =
                            x == 0 || y == 0 || x + 1 == part.width || y + 1 == part.height;
                        off_at_edges += u32::from(is_edge);
                    }
                }
            }
        }
    };
    // The edges of some are within a pixel, and some are a fraction of one longer
    // than a whole number.
    let crops = [
        None,
        crop(0.1, 0.1, 0.9, 0.8, 0.0),
        crop(0.123_4, 0.201_7, 0.791_1, 0.876_5, 0.0),
        crop(0.25, 0.1, 0.8, 0.75, 3.0),
        crop(0.501, 0.05, 0.499_7, 0.9, 45.0),
        crop(0.3, 0.4, 0.7, 0.55, -7.0),
    ];
    for crop in crops {
        for by in [1, 2] {
            look(&photos[0], crop, 1, by);
        }
    }
    for by in [1, 2] {
        look(&photos[1], None, 1, by);
        look(&photos[1], crops[3], 6, by);
    }
    for orientation in 2..=8 {
        look(&photos[0], crops[2], orientation, 1);
        look(&photos[0], crops[3], orientation, 2);
    }
    for orientation in 1..=8 {
        look(&photos[2], None, orientation, 2);
        look(&photos[2], crops[2], orientation, 2);
        look(
            &photos[2],
            crops[3],
            orientation,
            1 + u32::from(orientation) % 2,
        );
    }
    println!("{off} of {count} pixels are a level off, {off_at_edges} at edges");
    assert!(off * 10_000 <= count, "{off} of {count}");
    assert!(off_at_edges <= 2 + off / 10, "{off_at_edges} of {off}");
}

/// The picture is in the same place as when it is developed at once.
#[test]
fn pieces_show_what_the_photo_shows() {
    // Soft, as turned crops are up to a pixel smaller when developed at once.
    let s = photo(FULL, 0.0, |x, y| {
        let wave = |v: u32, by: f32| 0.5 + 0.45 * (v as f32 / by).sin();
        [wave(x, 60.0), wave(y, 45.0), wave(x + y, 80.0)].map(|v| 0.02 + 0.3 * v)
    });
    for crop in [
        None,
        crop(0.1, 0.1, 0.9, 0.8, 0.0),
        crop(0.25, 0.1, 0.8, 0.75, 3.0),
    ] {
        for orientation in 1..=8 {
            if crop.is_none() && orientation > 1 {
                continue;
            }
            let g = Geometry { orientation, crop };
            let p = Params::default();
            let whole = whole_of(&s, &g, &p, 2, 260);
            let found = piece(&s, &whole, all(whole.size(1)), 1);
            let expected = develop_raw(&s, &g, &p, None, true).unwrap();
            let most = u32::from(crop.is_some_and(|c| c.angle != 0.0));
            assert!(found.width.abs_diff(expected.width) <= most, "{crop:?}");
            assert!(found.height.abs_diff(expected.height) <= most, "{crop:?}");
            let width = found.width.min(expected.width);
            let height = found.height.min(expected.height);
            let mut sum = 0;
            for (y, x) in (0..height).flat_map(|y| (0..width).map(move |x| (y, x))) {
                let at =
                    |image: &PixelBuf| image.rgb.as_chunks::<3>().0[(y * image.width + x) as usize];
                let (a, b) = (at(&found), at(&expected));
                sum += (0..3).map(|c| u32::from(a[c].abs_diff(b[c]))).sum::<u32>();
            }
            let mean = f64::from(sum) / f64::from(width * height * 3);
            assert!(mean < 0.7, "{crop:?} {orientation}: {mean}");
        }
    }
}

/// When a piece appears over the smaller picture, neither brightness nor color
/// jump, however strong the edits are.
#[test]
fn pieces_are_as_bright_as_the_smaller_picture() {
    // Without fine lines, which come out differently when they are averaged.
    let s = photo(FULL, 0.02, |x, y| {
        let wave = |v: u32, by: f32| 0.5 + 0.48 * (v as f32 / by).sin();
        let light = 0.01 + 0.7 * wave(x, 80.0) * wave(y, 60.0);
        [1.1, 1.0, 0.8].map(|v| light * v)
    });
    let edits = Params {
        sharpening: Sharpening {
            amount: 0.0,
            ..Sharpening::default()
        },
        ..strong()
    };
    // The second is one for which the smaller picture is read with every pixel.
    for (crop, by) in [(None, 4), (crop(0.1, 0.2, 0.55, 0.6, 0.0), 2)] {
        let g = Geometry {
            orientation: 1,
            crop,
        };
        const EDGE: u32 = 130;
        let large = match sensor_part(FULL, &g, EDGE) {
            Some(part) => read(&s, part, 1),
            None => read(&s, all(FULL), by),
        };
        assert_eq!(large.reduced, if crop.is_some() { 1 } else { 4 });
        let (large, brightness) =
            develop_raw_and_brightness(&large, &g, &edits, Some(EDGE), true).unwrap();
        let measured = whole_of(&s, &g, &edits, by, EDGE);
        let with_large = Measured {
            whole: whole(&s, &g, &edits, true).unwrap(),
            brightness,
            noise: measured.noise,
        };
        let part = all(measured.size(1));
        let is_same = piece(&s, &measured, part, 1) == piece(&s, &with_large, part, 1);
        // The same whether it comes with the picture or is measured again. For the
        // second crop, that is from half as many pixels.
        assert_eq!(is_same, crop.is_none());
        for (whole, by) in [
            (&measured, 1),
            (&measured, 2),
            (&with_large, 1),
            (&with_large, 2),
        ] {
            let found = piece(&s, whole, all(whole.size(by)), by);
            let upright = Geometry {
                orientation: 1,
                crop: None,
            };
            // Half of the pixels of the crop are fewer than the smaller picture has.
            let [found, large] =
                [&found, &large].map(|image| apply_geometry(image, &upright, Some(110)));
            assert_eq!((found.width, found.height), (large.width, large.height));
            for c in 0..3 {
                let of = |image: &PixelBuf| -> Vec<f64> {
                    image
                        .rgb
                        .iter()
                        .skip(c)
                        .step_by(3)
                        .map(|&v| f64::from(v))
                        .collect()
                };
                let (a, b) = (of(&found), of(&large));
                let apart: Vec<f64> = a.iter().zip(&b).map(|(a, b)| a - b).collect();
                let mean = apart.iter().sum::<f64>() / apart.len() as f64;
                assert!(mean.abs() < 0.5, "{crop:?} {by} {c}: {mean}");
                // And in strips of 20 rows.
                for rows in apart.chunks(large.width as usize * 20) {
                    let mean = rows.iter().sum::<f64>() / rows.len() as f64;
                    assert!(mean.abs() < 1.0, "{crop:?} {by} {c}: {mean}");
                }
            }
        }
    }
}

/// Strong crops are read with every pixel for the smaller picture, and others
/// reduced. Either way, hair and grain stay much as they are when pieces appear
/// over it, and they do not depend on which way it was.
#[test]
fn hair_and_grain_stay_when_pieces_appear() {
    const FULL: (u32, u32) = (900, 600);
    const EDGE: u32 = 300;
    // Hairs of a pixel and a half in many directions, and grain of the sensor.
    let hairs = [(); 40].map({
        let mut i = -1.0;
        move |()| {
            i += 1.0;
            let (sin, cos) = (i * 0.4_f32).sin_cos();
            (sin, cos, i * 7.0 - 140.0)
        }
    });
    let s = photo(FULL, 0.0, |x, y| {
        let (right, down) = (x as f32 - 450.0, y as f32 - 300.0);
        let is_hair = |&(sin, cos, at)| f32::abs(right * sin + down * cos - at) < 0.75;
        let light = if hairs.iter().any(is_hair) {
            0.05
        } else {
            0.25
        };
        [0, 1, 2].map(|c| light + 0.05 * noise(x, y, c) * f32::sqrt(light))
    });
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.dng");
    std::fs::write(&path, dng::dng_of(&s.pixels, &s)).unwrap();
    let mut raw = RawFile::open(&path).unwrap();
    let p = Params::default();
    let white = white_balance(&s, &p).unwrap();
    let mut read = |part: Frame, by: u32| Sensor {
        pixels: raw
            .aligned(by, part, white, &Default::default(), 2)
            .unwrap(),
        origin: (part.left, part.top),
        reduced: by,
        neutral_for: Some(white),
        shift: Default::default(),
        ..s.clone()
    };
    // How far green usually is from what is around it.
    let detail = |image: &PixelBuf| {
        let at = |x: u32, y: u32| f64::from(image.rgb[((y * image.width + x) * 3 + 1) as usize]);
        let inner = (1..image.height - 1).flat_map(|y| (1..image.width - 1).map(move |x| (x, y)));
        let bends = inner.map(|(x, y)| {
            let around = at(x - 1, y) + at(x + 1, y) + at(x, y - 1) + at(x, y + 1);
            (at(x, y) - around / 4.0).powi(2)
        });
        (bends.sum::<f64>() / f64::from(image.width * image.height)).sqrt()
    };
    let found = [(596.0, true), (604.0, false)].map(|(long, is_strong)| {
        let share = long / FULL.0 as f32 / 2.0;
        let g = Geometry {
            orientation: 1,
            crop: crop(0.5 - share, 0.5 - share, 0.5 + share, 0.5 + share, 0.0),
        };
        let part = sensor_part(FULL, &g, EDGE);
        assert_eq!(part.is_some(), is_strong);
        let large = match part {
            Some(part) => read(part, 1),
            None => read(all(FULL), 2),
        };
        let (large, brightness) =
            develop_raw_and_brightness(&large, &g, &p, Some(EDGE), true).unwrap();
        let whole = whole(&without_pixels(&s), &g, &p, true).unwrap();
        let places = noise_patches(FULL).into_iter().step_by(13);
        let patches: Vec<Sensor> = places.map(|place| read(place, 1)).collect();
        let noise = whole.noise(&patches).unwrap();
        let part = all(whole.size(1));
        let sensor = read(whole.sensor_frame(part, 1).unwrap(), 1);
        let pieces = whole.develop(&brightness, &noise, &sensor, part).unwrap();
        let upright = Geometry {
            orientation: 1,
            crop: None,
        };
        let pieces = apply_geometry(&pieces, &upright, Some(EDGE));
        assert_eq!((pieces.width, pieces.height), (large.width, large.height));
        let pairs = pieces.rgb.iter().zip(&large.rgb);
        let apart: u64 = pairs.map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
        let apart = apart as f64 / large.rgb.len() as f64;
        let (pieces, large) = (detail(&pieces), detail(&large));
        println!("{long}: {apart:.2} levels apart, detail {large:.2} becomes {pieces:.2}");
        assert!(apart < 8.0, "{long}: {apart}");
        assert!((0.95..1.15).contains(&(pieces / large)), "{long}");
        large
    });
    // In averages, red and blue are read between pixels, which makes them 2% softer.
    let step = found[0] / found[1];
    assert!((0.94..1.08).contains(&step), "{step}");
}

/// The one case where they are not: noise below black is cut off in each pixel,
/// while the smaller picture averages it first. In deep blue, red gets brighter by
/// that. It must not get worse.
#[test]
fn noise_brightens_dark_blue_a_little() {
    // Grain in each color, and more of it that all three share.
    let s = photo(FULL, 0.2, |x, y| {
        let grain = 0.03 * noise(x / 2, y / 2, 3);
        [0.002, 0.006, 0.015].map(|v| v + grain)
    });
    let g = Geometry {
        orientation: 1,
        crop: None,
    };
    let p = Params::default();
    let large = develop_raw(&read(&s, all(FULL), 4), &g, &p, Some(130), true).unwrap();
    let whole = whole_of(&s, &g, &p, 4, 130);
    let mean = |image: &PixelBuf| {
        let pixels = image.rgb.as_chunks::<3>().0;
        let sum = |c: usize| pixels.iter().map(|p| f64::from(p[c])).sum::<f64>();
        [0, 1, 2].map(|c| sum(c) / pixels.len() as f64)
    };
    let large = mean(&large);
    for by in [1, 2] {
        let found = mean(&piece(&s, &whole, all(whole.size(by)), by));
        let apart = [0, 1, 2].map(|c| found[c] - large[c]);
        println!("by {by}: {large:.1?} becomes {found:.1?}");
        assert!((0.0..7.0).contains(&apart[0]), "{by}: {apart:?}");
        assert!(by == 2 || apart[0] > 2.0, "not such a case: {apart:?}");
        assert!(
            apart[1].abs() < 1.5 && apart[2].abs() < 1.5,
            "{by}: {apart:?}"
        );
    }
}

/// A turned crop can reach out of the photo, where its last pixels go on.
#[test]
fn a_piece_outside_the_photo_reads_the_edge_with_what_is_around_it() {
    let s = busy(FULL, 0.03);
    let g = Geometry {
        orientation: 1,
        crop: crop(0.0, 0.02, 0.6, 0.98, 20.0),
    };
    let whole = whole_of(&s, &g, &Params::default(), 4, 130);
    let (width, height) = whole.size(1);
    let mut is_outside = false;
    for (left, top) in [
        (0, 0),
        (width - 8, 0),
        (0, height - 8),
        (width - 8, height - 8),
    ] {
        let part = Frame {
            left,
            top,
            width: 8,
            height: 8,
        };
        let place = whole.sensor_frame(part, 1).unwrap();
        assert!(place.width >= 34 && place.height >= 34, "{place:?}");
        is_outside |= place.width < 60 || place.height < 60;
    }
    assert!(is_outside);
}

#[test]
fn what_does_not_belong_to_a_piece_is_refused() {
    let s = busy(FULL, 0.03);
    let upright = Geometry {
        orientation: 1,
        crop: None,
    };
    let p = Params::default();
    let photo = whole_of(&s, &upright, &p, 4, 130);
    assert_eq!(Some(photo.multipliers()), white_balance(&s, &p));
    let part = Frame {
        left: 300,
        top: 200,
        width: 100,
        height: 90,
    };
    let place = photo.sensor_frame(part, 1).unwrap();
    let good = read(&s, place, 1);
    assert!(photo.develop(&good, part).is_some());
    // More than what is needed does no harm.
    assert_eq!(
        photo
            .develop(&read(&s, all(FULL), 1), part)
            .unwrap()
            .rgb
            .len(),
        photo.develop(&good, part).unwrap().rgb.len()
    );
    let next = Frame { left: 310, ..part };
    assert_eq!(photo.develop(&good, next), None);
    let mut cut = good.clone();
    cut.pixels.rgb.pop();
    assert_eq!(photo.develop(&cut, part), None);
    let other = Sensor {
        full_size: (500, 380),
        ..good.clone()
    };
    assert_eq!(photo.develop(&other, part), None);
    for by in [0, 3, 4] {
        assert_eq!(photo.sensor_frame(part, by), None);
        let reduced = Sensor {
            reduced: by,
            ..good.clone()
        };
        assert_eq!(photo.develop(&reduced, part), None);
    }
    let outside = Frame { left: 450, ..part };
    assert_eq!(photo.sensor_frame(outside, 1), None);

    // The noise has to be that of the same averages.
    let half = &photo.noise[1];
    assert_eq!(
        photo.whole.develop(&photo.brightness, half, &good, part),
        None
    );
    let patches = [1, 2].map(|by| read(&s, noise_patches(FULL)[0], by));
    assert_eq!(photo.noise(&patches), None);
    assert_eq!(photo.noise(&[]), None);
    assert!(photo.brightness(&without_pixels(&s), 130).is_none());
    assert!(photo.brightness(&other, 130).is_none());
    let unknown = Sensor {
        model: "Another".into(),
        ..s.clone()
    };
    assert!(whole(&unknown, &upright, &p, true).is_none());
}

#[test]
fn patches_lie_in_the_photo() {
    for full in [
        (8192, 5464),
        (11_648, 8736),
        (900, 640),
        (50, 7000),
        (31, 9),
    ] {
        let patches = noise_patches(full);
        assert_eq!(patches.len(), 96);
        for patch in patches {
            assert!(patch.is_inside(full), "{patch:?} in {full:?}");
            assert_eq!((patch.left % 2, patch.top % 2), (0, 0));
        }
    }
}

#[track_caller]
fn assert_jobs(whole: &Whole, shown: Frame, side: u32, by: u32) {
    let size = whole.size(by);
    let jobs = whole.jobs(shown, side, by);
    for job in &jobs {
        // One pixel more on each side where the picture goes on.
        let (part, pieces) = (job.part, job.pieces);
        assert_eq!(part.left, pieces.left.saturating_sub(1));
        assert_eq!(part.top, pieces.top.saturating_sub(1));
        let right = (pieces.left + pieces.width + 1).min(size.0);
        assert_eq!(part.left + part.width, right);
        let bottom = (pieces.top + pieces.height + 1).min(size.1);
        assert_eq!(part.top + part.height, bottom);
        let read = whole.sensor_frame(part, by).unwrap();
        let pixels = (read.width / by) * (read.height / by);
        assert!(pixels <= 8_000_000, "{pixels}");
    }
    let (mut covered, mut right, mut bottom) = (0, 0, 0);
    let (mut left, mut top) = (u32::MAX, u32::MAX);
    for job in jobs.iter().map(|job| job.pieces) {
        assert!(job.is_inside(size));
        assert!(job.left.is_multiple_of(side) && job.top.is_multiple_of(side));
        let ends = [
            (job.left + job.width, size.0),
            (job.top + job.height, size.1),
        ];
        assert!(
            ends.iter()
                .all(|&(end, most)| end == most || end.is_multiple_of(side))
        );
        covered += u64::from(job.width) * u64::from(job.height);
        (left, top) = (left.min(job.left), top.min(job.top));
        right = right.max(ends[0].0);
        bottom = bottom.max(ends[1].0);
        // No pixel twice.
        let apart = |other: &Frame| {
            job.left + job.width <= other.left
                || other.left + other.width <= job.left
                || job.top + job.height <= other.top
                || other.top + other.height <= job.top
        };
        assert!(jobs.iter().filter(|other| !apart(&other.pieces)).count() == 1);
    }
    assert_eq!(covered, u64::from(right - left) * u64::from(bottom - top));
    // And no piece that nobody sees.
    assert!(left <= shown.left && left + side > shown.left);
    assert!(top <= shown.top && top + side > shown.top);
    let (end, low) = (shown.left + shown.width, shown.top + shown.height);
    assert!(right >= end && right < end + side);
    assert!(bottom >= low && bottom < low + side);
}

#[test]
fn jobs_cover_what_is_shown_with_whole_pieces() {
    let full = (11648, 8736);
    let s = Sensor {
        full_size: full,
        ..without_pixels(&photo((2, 2), 0.0, |_, _| [0.1; 3]))
    };
    let turned = |angle| crop(0.0, 0.0, 1.0, 1.0, angle);
    let tilted = crop(0.5, 0.05, 0.5, 0.95, 45.0);
    for (crop, orientation) in [(None, 1), (None, 6), (turned(3.0), 1), (tilted, 8)] {
        let g = Geometry { orientation, crop };
        let whole = whole(&s, &g, &Params::default(), false).unwrap();
        for (by, side) in [(1, 1024), (1, 512), (1, 1), (2, 512)] {
            let size = whole.size(by);
            let width = (7211 / by).min(size.0 - 101);
            let height = (4056 / by).min(size.1 - 203);
            // In the right corner at the bottom, and further up on the left.
            let middle = ((size.0 - width) / 2, 203.min(size.1 - height));
            for (left, top) in [(size.0 - width, size.1 - height), middle] {
                let shown = Frame {
                    left,
                    top,
                    width,
                    height,
                };
                assert_jobs(&whole, shown, side, by);
            }
        }
        // Small jobs would read more around them.
        let shown = Frame {
            left: 0,
            top: 0,
            width: 4000,
            height: 1900,
        };
        if crop.is_none() {
            assert_eq!(whole.jobs(shown, 512, 1).len(), 2);
        }
        let outside = Frame {
            left: whole.size(1).0,
            ..shown
        };
        assert!(whole.jobs(outside, 512, 1).is_empty());
        // There are no averages of 3.
        let small = Frame {
            left: 0,
            top: 0,
            width: 50,
            height: 40,
        };
        assert!(whole.jobs(small, 1, 3).is_empty());
    }
}
