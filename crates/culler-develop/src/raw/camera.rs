//! What is known about each camera, and the way from its colors to ProPhoto.

use crate::cpu::light_xz;
use culler_image::{NEARLY_FULL, clipped_level};

/// How a camera's photos differ from what LibRaw knows about it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    /// LibRaw's name for it.
    pub model: &'static str,
    /// Added to the exposure, in stops.
    pub offset: f32,
    /// Applied to linear ProPhoto. Each row adds up to 1, so gray stays gray.
    pub correction: [[f32; 3]; 3],
    /// Adobe's as-shot temperature minus ours, in millions / kelvin.
    pub mired: f32,
    /// Adobe's as-shot tint minus ours.
    pub tint: f32,
}

/// How much light a lens loses towards the corners.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LensLight {
    pub camera: &'static str,
    /// LibRaw's name for it.
    pub lens: &'static str,
    /// What to add in the corners, as a part of the light there.
    pub corner: f32,
}

const CAMERAS: [Camera; 2] = [
    Camera {
        model: "EOS R5 Mark II",
        offset: -0.766,
        correction: [
            [1.016, 0.008, -0.024],
            [0.055, 0.933, 0.012],
            [-0.006, 0.014, 0.992],
        ],
        mired: 3.7,
        tint: 2.2,
    },
    Camera {
        model: "GFX100S II",
        offset: -1.392,
        correction: [
            [1.120, -0.064, -0.056],
            [0.058, 0.981, -0.039],
            [0.088, -0.051, 0.963],
        ],
        mired: -12.1,
        tint: 2.1,
    },
];

const LENSES: [LensLight; 2] = [
    LensLight {
        camera: "EOS R5 Mark II",
        lens: "EF70-200mm f/2.8L IS II USM",
        corner: 0.524,
    },
    LensLight {
        camera: "GFX100S II",
        lens: "Canon EF 50mm f/1.2L USM",
        corner: 1.044,
    },
];

/// The values for a camera, by LibRaw's exact name.
pub fn camera(model: &str) -> Option<&'static Camera> {
    CAMERAS.iter().find(|c| c.model == model)
}

/// How much brighter the corners must become, 0 if the lens is not known.
pub fn corner_light(model: &str, lens: &str) -> f32 {
    LENSES
        .iter()
        .find(|l| l.camera == model && l.lens == lens)
        .map_or(0.0, |l| l.corner)
}

/// Whether RAW photos of this camera can be developed.
pub fn is_developed(model: &str) -> bool {
    camera(model).is_some()
}

/// Luminance of linear ProPhoto.
pub(crate) const LUMA: [f32; 3] = [0.28807, 0.71184, 0.00009];

type Matrix = [[f64; 3]; 3];

/// Linear ProPhoto (D50) to XYZ (D65), adapted with the Bradford method.
const PROPHOTO_TO_XYZ: Matrix = [
    [0.755_591, 0.112_720, 0.082_145],
    [0.268_322, 0.715_115, 0.016_563],
    [0.003_916, -0.012_933, 1.098_075],
];

/// The white balance, and what it does to clipped highlights.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Balance {
    multipliers: [f32; 3],
    /// The level at which clipped areas end.
    white: f32,
    /// The reader has seen to clipped areas.
    is_neutral: bool,
}

impl Balance {
    /// Multipliers that make no sense count as 1.
    pub fn new(multipliers: [f32; 3]) -> Balance {
        let multipliers = multipliers.map(|m| if m.is_finite() && m > 0.0 { m } else { 1.0 });
        Balance {
            multipliers,
            white: clipped_level(multipliers),
            is_neutral: false,
        }
    }

    pub fn multipliers(&self) -> [f32; 3] {
        self.multipliers
    }

    /// For pixels whose clipped highlights were made neutral for these
    /// multipliers. Doing it again would change those that were nearly full.
    pub fn after(self, neutral_for: Option<[f32; 3]>) -> Balance {
        Balance {
            is_neutral: neutral_for == Some(self.multipliers),
            ..self
        }
    }

    /// Balances a pixel, 0 for black and 1 for a full sensor.
    pub fn apply(&self, raw: [f32; 3]) -> [f32; 3] {
        if self.is_neutral {
            return [0, 1, 2].map(|i| raw[i] * self.multipliers[i]);
        }
        // See `clipped_level`.
        let max = raw[0].max(raw[1]).max(raw[2]);
        let full = ((max - NEARLY_FULL) / (1.0 - NEARLY_FULL)).clamp(0.0, 1.0);
        [0, 1, 2].map(|i| {
            let v = raw[i] * self.multipliers[i];
            v + (v.min(self.white) - v) * full
        })
    }
}

/// From a sensor's colors to linear ProPhoto.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CameraColor {
    balance: Balance,
    /// From balanced camera color, by LibRaw's matrix alone.
    plain: [[f32; 3]; 3],
    /// The same, with the camera's correction.
    matrix: [[f32; 3]; 3],
}

impl CameraColor {
    /// `multipliers` are the camera's own, with green at 1, and `cam_xyz`
    /// takes XYZ to its colors. `white` is a temperature and tint chosen in
    /// Lightroom, `as_shot` what the multipliers stand for on our own scale.
    /// Without either, or if they make no sense, the multipliers stay.
    ///
    /// `None` if the camera's own numbers cannot be used.
    pub fn new(
        camera: &Camera,
        multipliers: [f32; 3],
        cam_xyz: [[f32; 3]; 3],
        white: Option<(f32, f32)>,
        as_shot: Option<(f32, f32)>,
    ) -> Option<CameraColor> {
        if !multipliers.iter().all(|m| m.is_finite() && *m > 0.0) {
            return None;
        }
        let plain = to_prophoto(cam_xyz)?;
        let mut balance = Balance::new(multipliers);
        let is_known =
            |&(kelvin, tint): &(f32, f32)| kelvin.is_finite() && kelvin > 0.0 && tint.is_finite();
        if let (Some(white), Some(as_shot)) = (white.filter(is_known), as_shot.filter(is_known)) {
            let kelvin = white.0.clamp(KELVIN.0, KELVIN.1);
            let kelvin = 1e6 / (1e6 / kelvin - camera.mired);
            let to = seen(light_xz(kelvin, white.1 - camera.tint), cam_xyz);
            let from = seen(light_xz(as_shot.0, as_shot.1), cam_xyz);
            // A light seen as weaker needs a larger multiplier. Green keeps its own.
            let gains = [0, 1, 2].map(|i| from[i] / to[i]);
            let own = balance.multipliers;
            balance = Balance::new([0, 1, 2].map(|i| own[i] * (gains[i] / gains[1])));
        }
        let correction = camera.correction.map(|row| row.map(f64::from));
        let narrow = |m: Matrix| m.map(|row| row.map(|v| v as f32));
        Some(CameraColor {
            balance,
            plain: narrow(plain),
            matrix: narrow(product(correction, plain)),
        })
    }

    /// What to do to a pixel before [`CameraColor::apply`].
    pub fn balance(&self) -> &Balance {
        &self.balance
    }

    /// Turns a balanced pixel into linear ProPhoto, never negative.
    pub fn apply(&self, balanced: [f32; 3]) -> [f32; 3] {
        convert(&self.matrix, balanced)
    }

    /// The luminance of a balanced pixel, for the brightness of areas. The
    /// strengths of shadows and highlights were measured without the camera's
    /// correction, so it is left out.
    pub fn brightness(&self, balanced: [f32; 3]) -> f32 {
        let [r, g, b] = convert(&self.plain, balanced);
        r * LUMA[0] + g * LUMA[1] + b * LUMA[2]
    }
}

fn convert(matrix: &[[f32; 3]; 3], balanced: [f32; 3]) -> [f32; 3] {
    // Far beyond what a sensor gives, but keeps infinity out of the sums.
    let [r, g, b] = balanced.map(|v| {
        if v.is_nan() {
            0.0
        } else {
            v.clamp(-1000.0, 1000.0)
        }
    });
    matrix.map(|row| (row[0] * r + row[1] * g + row[2] * b).max(0.0))
}

/// Temperatures that Lightroom offers.
const KELVIN: (f32, f32) = (2000.0, 50000.0);

/// From balanced camera color to linear ProPhoto, gray staying gray. `None`
/// without a usable `cam_xyz`.
fn to_prophoto(cam_xyz: [[f32; 3]; 3]) -> Option<Matrix> {
    let from_prophoto = product(cam_xyz.map(|row| row.map(f64::from)), PROPHOTO_TO_XYZ);
    let balanced = from_prophoto.map(|row| {
        let sum: f64 = row.iter().sum();
        row.map(|v| v / sum)
    });
    inverse(balanced)
}

fn product(a: Matrix, b: Matrix) -> Matrix {
    a.map(|row| [0, 1, 2].map(|j| (0..3).map(|k| row[k] * b[k][j]).sum()))
}

/// `None` if there is none, or if it cannot be told.
fn inverse(m: Matrix) -> Option<Matrix> {
    // The cofactor of row `i` and column `j`, signs included.
    let cofactor = |i: usize, j: usize| {
        let at = |di: usize, dj: usize| m[(i + di) % 3][(j + dj) % 3];
        at(1, 1) * at(2, 2) - at(1, 2) * at(2, 1)
    };
    let determinant: f64 = (0..3).map(|j| m[0][j] * cofactor(0, j)).sum();
    let inverse = [0, 1, 2].map(|i| [0, 1, 2].map(|j| cofactor(j, i) / determinant));
    let is_usable = determinant.abs() > 1e-6 && inverse.iter().flatten().all(|v| v.is_finite());
    is_usable.then_some(inverse)
}

/// How strongly the sensor sees a light, given as X and Z, in each channel. Extreme lights lie
/// outside of what a matrix can describe, so nothing gets close to 0.
fn seen((x, z): (f32, f32), cam_xyz: [[f32; 3]; 3]) -> [f32; 3] {
    cam_xyz.map(|row| (row[0] * x + row[1] + row[2] * z).max(0.05))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Shot {
        camera: Camera,
        multipliers: [f32; 3],
        cam_xyz: [[f32; 3]; 3],
        /// Temperature and tint of the multipliers, on our scale and Adobe's.
        ours: (f32, f32),
        adobe: (f32, f32),
    }

    impl Shot {
        fn color(&self, white: Option<(f32, f32)>) -> CameraColor {
            self.color_from(white, Some(self.ours))
        }

        fn color_from(
            &self,
            white: Option<(f32, f32)>,
            as_shot: Option<(f32, f32)>,
        ) -> CameraColor {
            CameraColor::new(&self.camera, self.multipliers, self.cam_xyz, white, as_shot).unwrap()
        }
    }

    fn shots() -> [Shot; 2] {
        [
            Shot {
                camera: *camera("EOS R5 Mark II").unwrap(),
                multipliers: [1935.0 / 1024.0, 1.0, 1572.0 / 1024.0],
                cam_xyz: [
                    [0.9396, -0.2598, -0.1207],
                    [-0.4408, 1.2296, 0.2369],
                    [-0.0505, 0.1575, 0.6077],
                ],
                ours: (5355.0, 4.8),
                adobe: (5250.0, 7.0),
            },
            Shot {
                camera: *camera("GFX100S II").unwrap(),
                multipliers: [577.0 / 302.0, 1.0, 548.0 / 302.0],
                cam_xyz: [
                    [1.2806, -0.5779, -0.1110],
                    [-0.3546, 1.1507, 0.2318],
                    [-0.0177, 0.0996, 0.5715],
                ],
                ours: (5273.0, 23.0),
                adobe: (5650.0, 25.0),
            },
        ]
    }

    /// Both steps, without the color noise in between.
    fn develop(color: &CameraColor, raw: [f32; 3]) -> [f32; 3] {
        color.apply(color.balance().apply(raw))
    }

    /// The largest relative change between two sets of multipliers.
    fn change(a: [f32; 3], b: [f32; 3]) -> f32 {
        (0..3)
            .map(|i| (a[i] / b[i] - 1.0).abs())
            .fold(0.0, f32::max)
    }

    fn assert_gray(c: [f32; 3], level: f32, name: &str) {
        for v in c {
            assert!((v / level - 1.0).abs() < 1e-3, "{name}: {c:?} for {level}");
        }
    }

    #[test]
    fn only_measured_cameras_and_lenses_are_known() {
        assert!(is_developed("EOS R5 Mark II") && is_developed("GFX100S II"));
        assert!(!is_developed("EOS R5") && !is_developed("eos r5 mark ii") && !is_developed(""));
        for lens in LENSES {
            assert_eq!(corner_light(lens.camera, lens.lens), lens.corner);
        }
        let [canon, fuji] = LENSES;
        assert_eq!(corner_light(canon.camera, fuji.lens), 0.0);
        assert_eq!(corner_light(canon.camera, ""), 0.0);
        assert_eq!(corner_light("", canon.lens), 0.0);
    }

    #[test]
    fn corrections_and_luminance_add_up_to_one() {
        for camera in &CAMERAS {
            for row in camera.correction {
                let sum: f32 = row.iter().sum();
                assert!((sum - 1.0).abs() < 1e-3, "{}: {sum}", camera.model);
            }
        }
        assert!((LUMA.iter().sum::<f32>() - 1.0).abs() < 1e-5);
    }

    #[test]
    fn gray_stays_gray_at_the_same_level() {
        for shot in shots() {
            let color = shot.color(None);
            for level in [0.001, 0.02, 0.18, 0.5] {
                let gray = shot.multipliers.map(|m| level / m);
                assert_gray(develop(&color, gray), level, shot.camera.model);
            }
        }
    }

    /// The expected values come from a separate calculation with NumPy.
    #[test]
    fn colors_match_a_separate_calculation() {
        let expected = [
            [
                [0.100949, 0.108221, 0.160414],
                [0.165534, 0.095860, 0.037997],
            ],
            [
                [0.094574, 0.095063, 0.188296],
                [0.161809, 0.091165, 0.056089],
            ],
        ];
        for (shot, expected) in shots().iter().zip(expected) {
            let color = shot.color(None);
            for (pixel, expected) in [[0.05, 0.12, 0.10], [0.10, 0.08, 0.03]]
                .into_iter()
                .zip(expected)
            {
                let c = develop(&color, pixel);
                for (v, expected) in c.iter().zip(expected) {
                    assert!((v - expected).abs() < 2e-5, "{c:?} for {expected:?}");
                }
            }
        }
    }

    #[test]
    fn the_as_shot_white_balance_changes_nothing_when_set_by_hand() {
        for shot in shots() {
            let by_hand = shot.color(Some(shot.adobe)).balance().multipliers;
            let off = change(by_hand, shot.multipliers);
            assert!(off < 0.01, "{}: {off}", shot.camera.model);
            assert_eq!(by_hand[1], 1.0);
        }
        // It is the shift that does it.
        let [_, fuji] = shots();
        let unshifted = Camera {
            mired: 0.0,
            tint: 0.0,
            ..fuji.camera
        };
        let shot = Shot {
            camera: unshifted,
            ..fuji
        };
        let off = change(
            shot.color(Some(shot.adobe)).balance().multipliers,
            shot.multipliers,
        );
        assert!((0.04..0.07).contains(&off), "{off}");
    }

    #[test]
    fn a_higher_temperature_is_redder_and_a_higher_tint_more_magenta() {
        for shot in shots() {
            let gray = shot.multipliers.map(|m| 0.18 / m);
            let at = |kelvin, tint| develop(&shot.color(Some((kelvin, tint))), gray);
            let steps = [2000.0, 3000.0, 4500.0, 6000.0, 9000.0, 20000.0, 50000.0];
            for pair in steps.map(|kelvin| at(kelvin, 10.0)).windows(2) {
                let ratio = |c: [f32; 3]| c[0] / c[2].max(1e-6);
                assert!(ratio(pair[1]) > ratio(pair[0]), "{pair:?}");
            }
            let (warm, cold) = (at(7000.0, 10.0), at(4000.0, 10.0));
            assert!(warm[0] > cold[0] && warm[2] < cold[2], "{warm:?} {cold:?}");
            let (green, magenta) = (at(5500.0, -40.0), at(5500.0, 60.0));
            let greenness = |c: [f32; 3]| 2.0 * c[1] / (c[0] + c[2]);
            assert!(greenness(magenta) < greenness(green));
        }
    }

    #[test]
    fn an_unknown_white_balance_keeps_the_cameras() {
        for shot in shots() {
            let odd = [f32::NAN, f32::INFINITY, 0.0, -5000.0];
            let mut unknown = vec![(None, Some(shot.ours)), (Some((3000.0, 0.0)), None)];
            for kelvin in odd {
                unknown.push((Some((kelvin, 0.0)), Some(shot.ours)));
                unknown.push((Some((3000.0, 0.0)), Some((kelvin, 0.0))));
            }
            unknown.push((Some((3000.0, f32::NAN)), Some(shot.ours)));
            for (white, as_shot) in unknown {
                let color = shot.color_from(white, as_shot);
                assert_eq!(
                    color.balance().multipliers,
                    shot.multipliers,
                    "{white:?} {as_shot:?}"
                );
            }
        }
    }

    #[test]
    fn a_full_pixel_is_white() {
        for shot in shots() {
            let color = shot.color(None);
            assert_gray(develop(&color, [1.0; 3]), 1.0, shot.camera.model);
            // A little above, as sensors measure it.
            assert_gray(develop(&color, [1.03, 1.01, 1.05]), 1.0, shot.camera.model);
        }
    }

    #[test]
    fn highlights_are_made_neutral_only_once() {
        let balance = Balance::new([1.9, 1.0, 1.5]);
        let nearly = [0.97, 0.9, 0.8];
        let as_measured = [0.97 * 1.9, 0.9, 0.8 * 1.5];
        assert_eq!(
            balance.after(Some([1.9, 1.0, 1.5])).apply(nearly),
            as_measured
        );
        // Not done, or for another white balance.
        for other in [None, Some([1.8, 1.0, 1.5])] {
            let after = balance.after(other);
            assert_eq!(after, balance);
            assert_ne!(after.apply(nearly), as_measured);
        }
    }

    #[test]
    fn a_full_pixel_is_neutral_in_every_white_balance() {
        for shot in shots() {
            for kelvin in [2000.0, 2300.0, 2600.0, 4000.0, 20000.0, 50000.0] {
                let color = shot.color(Some((kelvin, 10.0)));
                let lowest = color.balance().multipliers.into_iter().fold(1.0, f32::min);
                assert_gray(develop(&color, [1.0; 3]), lowest, shot.camera.model);
            }
            let color = shot.color(Some((2000.0, 10.0)));
            assert!(color.balance().multipliers[0] < 0.8);
        }
    }

    #[test]
    fn the_level_of_white_is_1_while_no_multiplier_is_below() {
        for multipliers in [[1.9, 1.0, 1.5], [1.0; 3], [1.3, 1.2, 2.8]] {
            let balance = Balance::new(multipliers);
            for raw in [
                [0.2_f32, 0.5, 0.9],
                [0.3, 0.97, 0.6],
                [0.4, 1.0, 0.99],
                [1.0; 3],
            ] {
                let full = ((raw[1].max(raw[2]) - 0.95) / (1.0 - 0.95_f32)).clamp(0.0, 1.0);
                let expected = [0, 1, 2].map(|i| {
                    let v: f32 = raw[i] * multipliers[i];
                    v + (v.min(1.0) - v) * full
                });
                assert_eq!(balance.apply(raw), expected);
            }
        }
        assert_gray(Balance::new([0.7, 1.0, 2.0]).apply([1.0; 3]), 0.7, "warm");
        // The limit: white is no longer neutral, but not darker either.
        assert_eq!(Balance::new([0.3, 1.0, 2.0]).apply([1.0; 3])[1], 0.5);
    }

    #[test]
    fn highlights_become_neutral_without_a_jump() {
        for shot in shots() {
            let color = shot.color(None);
            let steps: Vec<_> = (0..=12)
                .map(|i| develop(&color, [0.9, 0.94 + 0.005 * i as f32, 0.9]))
                .collect();
            for pair in steps.windows(2) {
                for (a, b) in pair[0].iter().zip(pair[1]) {
                    assert!((a - b).abs() < 0.1, "{}: {pair:?}", shot.camera.model);
                }
            }
            assert_gray(steps[12], 1.0, shot.camera.model);
        }
    }

    #[test]
    fn strange_values_give_usable_colors() {
        let odd = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::MAX,
            -0.03,
            0.0,
            2.0,
        ];
        let whites = [
            (0.001, -1e9),
            (2000.0, 150.0),
            (1e30, 1e9),
            (50000.0, 150.0),
        ];
        for shot in shots() {
            for white in whites {
                let color = shot.color(Some(white));
                for m in color.balance().multipliers {
                    assert!((0.1..50.0).contains(&m), "{m} at {white:?}");
                }
                for r in odd {
                    for g in odd {
                        for b in odd {
                            for v in develop(&color, [r, g, b]) {
                                assert!(v.is_finite() && v >= 0.0, "{v} for {r} {g} {b}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn unusable_numbers_are_refused() {
        let [shot, _] = shots();
        let new =
            |multipliers, matrix| CameraColor::new(&shot.camera, multipliers, matrix, None, None);
        assert!(new(shot.multipliers, shot.cam_xyz).is_some());
        for matrix in [[[0.0; 3]; 3], [[1.0; 3]; 3], [[f32::NAN; 3]; 3]] {
            assert_eq!(new(shot.multipliers, matrix), None);
        }
        for wrong in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(new([1.9, 1.0, wrong], shot.cam_xyz), None);
        }
    }

    #[test]
    fn brightness_leaves_the_correction_out() {
        let [_, fuji] = shots();
        let color = fuji.color(None);
        assert!((color.brightness([0.3; 3]) - 0.3).abs() < 1e-4);
        let camera = Camera {
            correction: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            ..fuji.camera
        };
        let plain = Shot { camera, ..fuji }.color(None);
        let red = [0.4, 0.1, 0.05];
        let [r, g, b] = plain.apply(red);
        let expected = r * LUMA[0] + g * LUMA[1] + b * LUMA[2];
        assert!((color.brightness(red) - expected).abs() < 1e-6);
        assert!((color.brightness(red) - plain.brightness(red)).abs() < 1e-6);
    }
}
