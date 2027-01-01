//! Developing made-up sensor data.

use culler_develop::{
    Geometry, Params, Sharpening, apply_geometry, corner_light, develop_raw, output_size,
    sensor_edge, sensor_part, uses_lens_profile, white_balance,
};
use culler_image::{PixelBuf, SENSOR_BLACK, SENSOR_RANGE, Sensor, SensorBuf};
use culler_xmp::{Crop, Develop};

const UPRIGHT: Geometry = Geometry {
    orientation: 1,
    crop: None,
};

/// A photo of a known camera, given by its camera color at each pixel.
fn photo(
    is_canon: bool,
    (width, height): (u32, u32),
    color: impl Fn(u32, u32) -> [f32; 3],
) -> Sensor {
    let rgb = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| color(x, y))
        .map(|v| (v * SENSOR_RANGE + SENSOR_BLACK).round() as u16)
        .collect();
    let (multipliers, cam_xyz, as_shot, model) = if is_canon {
        (
            [1935.0 / 1024.0, 1.0, 1572.0 / 1024.0],
            [
                [0.9396, -0.2598, -0.1207],
                [-0.4408, 1.2296, 0.2369],
                [-0.0505, 0.1575, 0.6077],
            ],
            (5355.0, 4.8),
            "EOS R5 Mark II",
        )
    } else {
        (
            [577.0 / 302.0, 1.0, 548.0 / 302.0],
            [
                [1.2806, -0.5779, -0.1110],
                [-0.3546, 1.1507, 0.2318],
                [-0.0177, 0.0996, 0.5715],
            ],
            (5273.0, 23.0),
            "GFX100S II",
        )
    };
    Sensor {
        pixels: SensorBuf { width, height, rgb },
        origin: (0, 0),
        reduced: 1,
        neutral_for: None,
        shift: Default::default(),
        full_size: (width, height),
        orientation: 1,
        multipliers,
        cam_xyz,
        as_shot: Some(as_shot),
        model: model.into(),
        lens: String::new(),
    }
}

/// Balanced gray of this level, in camera color.
fn gray(s: &Sensor, level: f32) -> [f32; 3] {
    s.multipliers.map(|m| level / m)
}

fn flat(is_canon: bool, color: [f32; 3]) -> Sensor {
    photo(is_canon, (64, 64), |_, _| color)
}

fn at(image: &PixelBuf, x: u32, y: u32) -> [u8; 3] {
    image.rgb.as_chunks().0[(y * image.width + x) as usize]
}

fn develop(s: &Sensor, g: &Geometry, p: &Params, max_edge: Option<u32>) -> PixelBuf {
    develop_raw(s, g, p, max_edge, false).unwrap()
}

/// The levels come from the study's own program.
#[test]
fn flat_colors_have_the_levels_of_the_study() {
    let edits = [
        Params::default(),
        Params {
            exposure: 1.0,
            ..Params::default()
        },
        Params {
            shadows: 100.0,
            ..Params::default()
        },
        Params {
            exposure: 0.7,
            contrast: 6.0,
            highlights: -70.0,
            shadows: 50.0,
            whites: 20.0,
            blacks: -20.0,
            vibrance: 15.0,
            saturation: -3.0,
            ..Params::default()
        },
    ];
    let of_gray = |is_canon, level| gray(&flat(is_canon, [0.0; 3]), level);
    let (a, b) = ([0.05, 0.12, 0.10], [0.10, 0.08, 0.03]);
    #[rustfmt::skip]
    let expected: [(bool, [f32; 3], [[u8; 3]; 4]); 7] = [
        (true, of_gray(true, 0.02), [[46; 3], [72; 3], [77; 3], [75; 3]]),
        (true, of_gray(true, 0.18), [[170; 3], [219; 3], [192; 3], [216; 3]]),
        (true, a, [[112, 132, 164], [166, 184, 215], [147, 167, 200], [163, 184, 222]]),
        (true, b, [[192, 115, 57], [249, 156, 95], [231, 142, 79], [254, 156, 86]]),
        (false, of_gray(false, 0.18), [[137; 3], [190; 3], [170; 3], [189; 3]]),
        (false, a, [[76, 94, 145], [121, 140, 199], [115, 134, 193], [122, 145, 211]]),
        (false, b, [[152, 86, 63], [211, 126, 98], [204, 120, 93], [223, 129, 97]]),
    ];
    for (is_canon, color, levels) in expected {
        let s = flat(is_canon, color);
        for (p, level) in edits.iter().zip(levels) {
            let out = develop(&s, &UPRIGHT, p, None);
            assert_eq!((out.width, out.height), (64, 64));
            for pixel in out.rgb.as_chunks::<3>().0 {
                let is_close = pixel.iter().zip(level).all(|(a, b)| a.abs_diff(b) <= 1);
                assert!(is_close, "{pixel:?} for {level:?}, {color:?}");
            }
        }
    }
}

fn framings() -> Vec<Geometry> {
    let crop = |left, top, right, bottom, angle| {
        Some(Crop {
            left,
            top,
            right,
            bottom,
            angle,
        })
    };
    let crops = [
        None,
        crop(0.2, 0.3, 0.83, 0.9, 0.0),
        crop(0.25, 0.2, 0.8, 0.85, 7.0),
        crop(0.2, 0.25, 0.85, 0.75, -4.0),
    ];
    (1..=8)
        .flat_map(|orientation| crops.map(|crop| Geometry { orientation, crop }))
        .collect()
}

/// A colored checkerboard goes through both versions of the geometry.
#[test]
fn framing_is_that_of_the_quick_version() {
    const SIZE: (u32, u32) = (240, 160);
    let tile = |x: u32, y: u32| (x / 40 + y / 40 * 3) % 4;
    // Red, green, blue and white, as seen by the camera and as shown.
    let s = photo(true, SIZE, |x, y| {
        let white = [0.3, 0.55, 0.37];
        match tile(x, y) {
            3 => white,
            channel => {
                let mut color = [0.02; 3];
                color[channel as usize] = white[channel as usize];
                color
            }
        }
    });
    let picture = PixelBuf {
        width: SIZE.0,
        height: SIZE.1,
        rgb: (0..SIZE.0 * SIZE.1)
            .flat_map(|i| match tile(i % SIZE.0, i / SIZE.0) {
                3 => [255; 3],
                channel => {
                    let mut color = [0; 3];
                    color[channel as usize] = 255;
                    color
                }
            })
            .collect(),
    };
    // Which channels are above the middle between the strongest and black.
    let kind = |c: [u8; 3]| c.map(|v| v > c.iter().max().unwrap() / 2 + 20);
    for g in framings() {
        for max_edge in [None, Some(500), Some(90)] {
            let ours = develop(&s, &g, &Params::default(), max_edge);
            let theirs = apply_geometry(&picture, &g, max_edge);
            assert_eq!((ours.width, ours.height), (theirs.width, theirs.height));
            if max_edge.is_none() {
                assert_eq!((ours.width, ours.height), output_size(SIZE, &g));
            }
            let (mut same, mut count) = (0, 0);
            for y in 2..ours.height - 2 {
                for x in 2..ours.width - 2 {
                    let around = [(0, 0), (2, 0), (0, 2), (4, 2), (2, 4), (4, 4)];
                    let expected = at(&theirs, x, y);
                    // Pixels at the edge of a tile are blends.
                    if around
                        .iter()
                        .all(|(dx, dy)| at(&theirs, x + dx - 2, y + dy - 2) == expected)
                    {
                        count += 1;
                        same += usize::from(kind(at(&ours, x, y)) == kind(expected));
                    }
                }
            }
            assert!(count > 1000, "{count}");
            assert!(same * 100 >= count * 99, "{same} of {count}, {g:?}");
        }
    }
}

/// The center of what is brighter than the ground, in pixels.
fn center(image: &PixelBuf) -> (f64, f64) {
    let ground = f64::from(at(image, 0, 0)[1]);
    let (mut sum, mut at_x, mut at_y) = (0.0, 0.0, 0.0);
    for y in 0..image.height {
        for x in 0..image.width {
            let level = (f64::from(at(image, x, y)[1]) - ground - 3.0).max(0.0);
            sum += level;
            at_x += level * (f64::from(x) + 0.5);
            at_y += level * (f64::from(y) + 0.5);
        }
    }
    (at_x / sum, at_y / sum)
}

#[test]
fn a_spot_is_where_the_quick_version_has_it() {
    // The full size is odd, so a few sensor pixels are missing at the edge.
    let full = (245, 163);
    for spot in [(90, 70), (150, 100)] {
        let is_spot = |x: u32, y: u32| x.abs_diff(spot.0) <= 4 && y.abs_diff(spot.1) <= 4;
        let picture = PixelBuf {
            width: full.0,
            height: full.1,
            rgb: (0..full.0 * full.1)
                .flat_map(|i| {
                    [if is_spot(i % full.0, i / full.0) {
                        220
                    } else {
                        30
                    }; 3]
                })
                .collect(),
        };
        // Every size of the result that fits the data, up to full size.
        for (reduced, edge) in [(1, None), (1, Some(100)), (2, Some(60)), (4, Some(30))] {
            let mut s = photo(false, (full.0 / reduced, full.1 / reduced), |x, y| {
                let inside = (0..reduced * reduced)
                    .filter(|i| is_spot(x * reduced + i % reduced, y * reduced + i / reduced))
                    .count();
                let part = inside as f32 / (reduced * reduced) as f32;
                [577.0 / 302.0, 1.0, 548.0 / 302.0].map(|m| (0.01 + 0.3 * part) / m)
            });
            s.reduced = reduced;
            s.full_size = full;
            for g in framings() {
                let ours = develop(&s, &g, &Params::default(), edge);
                let theirs = apply_geometry(&picture, &g, edge);
                let size = (ours.width, ours.height);
                assert_eq!(size, (theirs.width, theirs.height), "{g:?}");
                let (a, b) = (center(&ours), center(&theirs));
                let off = (a.0 - b.0).hypot(a.1 - b.1);
                assert!(off < 0.5, "{a:?} {b:?} at {reduced}, {g:?}");
            }
        }
    }
}

/// Never enlarged, whatever is asked for.
#[test]
fn the_size_is_limited_by_the_data() {
    let mut s = flat(true, [0.1; 3]);
    s.reduced = 4;
    s.full_size = (257, 258);
    let size = |g: &Geometry, max_edge| {
        let out = develop(&s, g, &Params::default(), max_edge);
        (out.width, out.height)
    };
    assert_eq!(size(&UPRIGHT, None), (65, 65));
    assert_eq!(size(&UPRIGHT, Some(1000)), (65, 65));
    assert_eq!(size(&UPRIGHT, Some(32)), (32, 32));
    assert_eq!(size(&UPRIGHT, Some(1)), (1, 1));
    let corner = |angle| Geometry {
        orientation: 6,
        crop: Some(Crop {
            left: 0.997,
            top: 0.5,
            right: 1.0,
            bottom: 1.0,
            angle,
        }),
    };
    assert_eq!(size(&corner(0.0), None).1, 1);
    size(&corner(-0.1), None);
    for size in [(1, 1), (1, 50), (50, 1)] {
        let s = photo(true, size, |_, _| [0.1; 3]);
        let out = develop(&s, &UPRIGHT, &Params::default(), None);
        assert_eq!((out.width, out.height), size);
    }
}

#[test]
fn corners_are_brighter_by_their_place_in_the_whole_photo() {
    let mut s = photo(false, (200, 120), |_, _| [0.02 / 1.9, 0.02, 0.02 / 1.8]);
    let none = Params::default();
    let plain = develop_raw(&s, &UPRIGHT, &none, None, true).unwrap();
    assert_eq!(at(&plain, 0, 0), at(&plain, 100, 60), "unknown lens");
    s.lens = "Canon EF 50mm f/1.2L USM".into();
    let without = develop_raw(&s, &UPRIGHT, &none, None, false).unwrap();
    assert!(without == plain);

    let whole = develop_raw(&s, &UPRIGHT, &none, None, true).unwrap();
    let close = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1);
    assert!(close(at(&whole, 100, 60), at(&plain, 100, 60)));
    // As much as this exposure does.
    let brighter = Params {
        exposure: (1.0 + corner_light(&s.model, &s.lens)).log2(),
        ..Params::default()
    };
    let expected = at(&develop(&s, &UPRIGHT, &brighter, None), 100, 60);
    for (x, y) in [(0, 0), (199, 0), (0, 119), (199, 119)] {
        let found = at(&whole, x, y);
        assert!(close(found, expected), "{found:?} for {expected:?}");
    }
    let quarter = Geometry {
        orientation: 3,
        crop: Some(Crop {
            left: 0.0,
            top: 0.0,
            right: 0.5,
            bottom: 0.5,
            angle: 0.0,
        }),
    };
    let quarter = develop_raw(&s, &quarter, &none, None, true).unwrap();
    assert!(close(at(&quarter, 99, 59), at(&whole, 0, 0)));
    assert!(close(at(&quarter, 0, 0), at(&whole, 99, 59)));
}

#[test]
fn photos_are_sharpened_as_their_sidecar_asks() {
    let s = photo(true, (200, 120), |x, _| {
        [[0.02; 3], [0.1; 3]][usize::from(x % 40 < 20)]
    });
    let amount = |amount, max_edge| {
        let p = Params {
            sharpening: Sharpening {
                amount,
                ..Sharpening::default()
            },
            ..Params::default()
        };
        develop(&s, &UPRIGHT, &p, max_edge)
    };
    let spread = |image: &PixelBuf| {
        let greens = || image.rgb.as_chunks::<3>().0.iter().map(|p| p[1]);
        greens().max().unwrap() - greens().min().unwrap()
    };
    let changed = |edge| spread(&amount(40.0, edge)) - spread(&amount(0.0, edge));
    assert!(changed(None) >= 5);
    assert!(spread(&amount(80.0, None)) > spread(&amount(40.0, None)));
    // Less is left of it in a picture half that size.
    assert!(changed(Some(100)) < changed(None));
    // The usual values count without a sidecar.
    let usual = develop(&s, &UPRIGHT, &Params::default(), None);
    assert!(usual == amount(40.0, None));
}

#[test]
fn a_white_balance_set_by_hand_counts() {
    for (is_canon, kelvin, tint) in [(true, 5250.0, 7.0), (false, 5650.0, 25.0)] {
        let s = flat(is_canon, gray(&flat(is_canon, [0.0; 3]), 0.1));
        let with = |temperature, tint| {
            let p = Params {
                temperature,
                tint,
                ..Params::default()
            };
            at(&develop(&s, &UPRIGHT, &p, None), 9, 9)
        };
        let as_shot = with(None, None);
        for same in [
            with(Some(kelvin), Some(tint)),
            with(Some(kelvin), None),
            with(None, Some(tint)),
        ] {
            let is_close = same.iter().zip(as_shot).all(|(a, b)| a.abs_diff(b) <= 2);
            assert!(is_close, "{same:?} for {as_shot:?}");
        }
        let warm = with(Some(8000.0), None);
        assert!(warm[0] > as_shot[0] + 5 && warm[2] + 5 < as_shot[2]);
    }
}

#[test]
fn data_that_cannot_be_developed_is_refused() {
    let good = flat(true, [0.1; 3]);
    let none = Params::default();
    let is_developed = |s: &Sensor| develop_raw(s, &UPRIGHT, &none, None, true).is_some();
    assert!(is_developed(&good));
    let bad: [fn(&mut Sensor); 7] = [
        |s| s.model = "EOS R5".into(),
        |s| s.multipliers[0] = 0.0,
        |s| s.cam_xyz = [[0.0; 3]; 3],
        |s| s.pixels = SensorBuf::default(),
        |s| s.pixels.rgb.truncate(100),
        |s| s.reduced = 0,
        |s| s.full_size = (0, 0),
    ];
    for (i, spoil) in bad.iter().enumerate() {
        let mut s = good.clone();
        spoil(&mut s);
        assert!(!is_developed(&s), "{i}");
    }
}

#[test]
fn enough_is_read_for_the_crop() {
    let full = (8192, 5464);
    assert_eq!(sensor_edge(full, &UPRIGHT, 512), 512);
    assert_eq!(sensor_edge(full, &UPRIGHT, 20_000), 8192);
    let half = |orientation| Geometry {
        orientation,
        crop: Some(Crop {
            left: 0.25,
            top: 0.0,
            right: 0.75,
            bottom: 0.5,
            angle: 0.0,
        }),
    };
    assert_eq!(sensor_edge(full, &half(1), 512), 1024);
    assert_eq!(sensor_edge(full, &half(8), 512), 1024);
    assert_eq!(sensor_edge(full, &half(1), 4096), 8192);
    assert_eq!(sensor_edge(full, &half(1), 6000), 8192);
    assert_eq!(sensor_edge((5464, 8192), &UPRIGHT, 512), 512);
    assert_eq!(sensor_edge((0, 0), &UPRIGHT, 512), 512);
}

/// The box is around the crop, even at its start, and never the whole photo.
#[test]
fn every_pixel_is_read_only_for_crops_that_need_it() {
    let (canon, fuji) = ((8192, 5464), (11_648, 8_736));
    assert_eq!(sensor_part(canon, &UPRIGHT, 2560), None);
    assert_eq!(sensor_part(canon, &UPRIGHT, 8192), None);
    assert_eq!(sensor_part(fuji, &UPRIGHT, 20_000), None);
    assert_eq!(sensor_part((0, 0), &UPRIGHT, 512), None);
    let crop = |left: f32, top: f32, size: f32, angle| Geometry {
        orientation: 6,
        crop: Some(Crop {
            left,
            top,
            right: left + size,
            bottom: top + size,
            angle,
        }),
    };
    // 4096 pixels long: half is enough for 2048, but not for one more.
    assert_eq!(sensor_part(canon, &crop(0.25, 0.25, 0.5, 0.0), 2048), None);
    for (full, g) in [
        (canon, crop(0.25, 0.25, 0.5, 0.0)),
        (canon, crop(0.0, 0.0, 0.3, 0.0)),
        (canon, crop(0.7, 0.7, 0.3, 0.0)),
        (canon, crop(0.35, 0.35, 0.3, 30.0)),
        (fuji, crop(0.4, 0.4, 0.4, 0.0)),
        (fuji, crop(0.999, 0.999, 0.001, 0.0)),
    ] {
        let part = sensor_part(full, &g, 2560).unwrap();
        assert!(part.is_inside(full), "{part:?}");
        assert!(
            part.left.is_multiple_of(2) && part.top.is_multiple_of(2),
            "{part:?}"
        );
        // The size of the box is that of the crop, its margins, and what a
        // turned crop needs.
        let (width, height) = output_size(full, &g);
        let (width, height) = (height, width);
        let is_straight = g.crop.unwrap().angle == 0.0;
        assert!(!is_straight || (part.width >= width && part.height >= height));
        let extra = if is_straight { 84 } else { 1600 };
        assert!(part.width <= width + extra && part.height <= height + extra);
    }
    // Small pictures take little even then.
    let part = sensor_part(canon, &crop(0.4, 0.4, 0.1, 0.0), 512).unwrap();
    assert!(part.width < 910 && part.height < 640, "{part:?}");
}

/// A part gives the same picture as the whole photo, wherever it is.
#[test]
fn a_part_of_the_sensor_is_developed_as_in_the_whole() {
    let full = (600, 400);
    let mut s = photo(false, full, |x, y| {
        let wave = |v: u32, by: f32| 0.5 + 0.4 * (v as f32 / by).sin();
        [
            0.12 * wave(x, 9.0),
            0.2 * wave(y, 13.0),
            0.1 * wave(x + y, 17.0),
        ]
    });
    s.lens = "Canon EF 50mm f/1.2L USM".into();
    let crop = |left, top, right, bottom, angle| Crop {
        left,
        top,
        right,
        bottom,
        angle,
    };
    for crop in [
        crop(0.3, 0.3, 0.6, 0.7, 0.0),
        crop(0.0, 0.0, 0.31, 0.4, 0.0),
        crop(0.71, 0.63, 1.0, 1.0, 0.0),
        crop(0.4, 0.3, 0.7, 0.6, 9.0),
    ] {
        for orientation in [1, 6] {
            let g = Geometry {
                orientation,
                crop: Some(crop),
            };
            let part = sensor_part(full, &g, 2560).unwrap();
            let mut cut = s.clone();
            cut.origin = (part.left, part.top);
            cut.pixels = SensorBuf {
                width: part.width,
                height: part.height,
                rgb: (part.top..part.top + part.height)
                    .flat_map(|y| {
                        let start = ((y * full.0 + part.left) * 3) as usize;
                        &s.pixels.rgb[start..start + part.width as usize * 3]
                    })
                    .copied()
                    .collect(),
            };
            for max_edge in [None, Some(100)] {
                let p = Params::default();
                let whole = develop_raw(&s, &g, &p, max_edge, true).unwrap();
                let out = develop_raw(&cut, &g, &p, max_edge, true).unwrap();
                assert_eq!((out.width, out.height), (whole.width, whole.height));
                // Only the measured noise differs, which is none here but for
                // the waves.
                let off = out.rgb.iter().zip(&whole.rgb).map(|(a, b)| a.abs_diff(*b));
                assert!(off.max().unwrap() <= 2, "{crop:?}");
            }
            // A part that does not hold the crop.
            cut.origin.0 = if part.left > 100 { 0 } else { 300 };
            assert_eq!(develop_raw(&cut, &g, &Params::default(), None, true), None);
        }
    }
}

/// The same flat color, read in full and in squares of 2 x 2.
#[test]
fn levels_do_not_depend_on_how_much_is_read() {
    for is_canon in [true, false] {
        let mut half = flat(is_canon, [0.05, 0.12, 0.10]);
        half.reduced = 2;
        half.full_size = (128, 128);
        let mut part = flat(is_canon, [0.05, 0.12, 0.10]);
        part.full_size = (128, 128);
        part.origin = (32, 32);
        let g = Geometry {
            orientation: 1,
            crop: Some(Crop {
                left: 0.3,
                top: 0.3,
                right: 0.7,
                bottom: 0.7,
                angle: 0.0,
            }),
        };
        let p = Params::default();
        let (half, part) = (develop(&half, &g, &p, None), develop(&part, &g, &p, None));
        assert_eq!((half.width, part.width), (26, 51));
        assert_eq!(at(&half, 9, 9), at(&part, 9, 9));
    }
}

#[test]
fn the_lens_profile_is_read_from_the_settings() {
    let with = |value: Option<&str>| {
        let mut d = Develop::default();
        if let Some(value) = value {
            d.fields.insert("LensProfileEnable".into(), value.into());
        }
        uses_lens_profile(&d)
    };
    assert!(with(Some("1")));
    assert!(!with(Some("0")) && !with(Some("")) && !with(None));
}

/// Averages of clipped white and dark, as the reader gives them: not close to
/// full, so that nobody can tell any more that they need to be neutral.
#[test]
fn small_dark_things_on_clipped_white_get_no_tint() {
    let by_hand = Params {
        temperature: Some(3200.0),
        tint: Some(10.0),
        ..Params::default()
    };
    for is_canon in [true, false] {
        for params in [Params::default(), by_hand.clone()] {
            let mut sensor = photo(is_canon, (64, 64), |_, _| [0.5; 3]);
            let balance = white_balance(&sensor, &params).unwrap();
            let limit = balance.iter().copied().fold(1.0, f32::min).max(0.5);
            let develop = |sensor: &Sensor| {
                let image = develop_raw(sensor, &UPRIGHT, &params, None, false).unwrap();
                let pixel = image.rgb.as_chunks::<3>().0[64 * 32 + 32];
                pixel.iter().max().unwrap() - pixel.iter().min().unwrap()
            };
            assert!(develop(&sensor) > 20, "clipped in all colors, as measured");
            let half = balance.map(|m| (limit / m / 2.0 * SENSOR_RANGE + SENSOR_BLACK) as u16);
            sensor.pixels.rgb = half.repeat(64 * 64);
            sensor.neutral_for = Some(balance);
            assert!(develop(&sensor) <= 1);
        }
    }
}

#[test]
fn the_white_balance_is_known_without_pixels() {
    let all = photo(true, (8, 8), |_, _| [0.5; 3]);
    let nothing = Sensor {
        pixels: SensorBuf::default(),
        reduced: 0,
        ..all.clone()
    };
    let as_shot = white_balance(&nothing, &Params::default());
    assert_eq!(as_shot, Some(all.multipliers));
    let warm = Params {
        temperature: Some(9000.0),
        ..Params::default()
    };
    let warm = white_balance(&nothing, &warm).unwrap();
    assert!(warm[0] > all.multipliers[0] && warm[2] < all.multipliers[2]);
    assert_eq!(
        develop_raw(&nothing, &UPRIGHT, &Params::default(), None, false),
        None
    );
    let unknown = Sensor {
        model: "EOS 5D".into(),
        ..nothing
    };
    assert_eq!(white_balance(&unknown, &Params::default()), None);
}
