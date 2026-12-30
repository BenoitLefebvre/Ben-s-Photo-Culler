use culler_xmp::Develop;

/// Develop settings in Lightroom's own units: exposure in stops, temperature
/// in kelvin, everything else -100 to 100 (tint -150 to 150).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Params {
    pub exposure: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    /// `None` keeps the camera's white balance.
    pub temperature: Option<f32>,
    pub tint: Option<f32>,
    pub vibrance: f32,
    pub saturation: f32,
    pub parametric: Parametric,
    /// Point curves with coordinates from 0 to 255; empty is a straight line.
    pub curve: Vec<(f32, f32)>,
    /// Point curves of the red, green and blue channels.
    pub channel_curves: [Vec<(f32, f32)>; 3],
    /// Red, orange, yellow, green, aqua, blue, purple, magenta.
    pub hsl: [Hsl; 8],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Parametric {
    pub shadows: f32,
    pub darks: f32,
    pub lights: f32,
    pub highlights: f32,
    /// Where the four regions meet, in percent.
    pub splits: [f32; 3],
}

impl Default for Parametric {
    fn default() -> Self {
        Self {
            shadows: 0.0,
            darks: 0.0,
            lights: 0.0,
            highlights: 0.0,
            splits: [25.0, 50.0, 75.0],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Hsl {
    pub hue: f32,
    pub saturation: f32,
    pub luminance: f32,
}

impl Params {
    pub fn from_develop(d: &Develop) -> Params {
        if is_older_process(d) {
            return Params::default();
        }
        Params::read(d)
    }

    fn read(d: &Develop) -> Params {
        let number = |name: &str| d.number(name).unwrap_or(0.0);
        let curve = |name: &str| {
            let points = d.curves.get(name).cloned().unwrap_or_default();
            if is_straight(&points) { vec![] } else { points }
        };
        let custom_white = d
            .fields
            .get("WhiteBalance")
            .is_some_and(|mode| mode != "As Shot");
        let grayscale = d
            .fields
            .get("ConvertToGrayscale")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"));
        let split = |name: &str, default| d.number(name).unwrap_or(default);
        let mut parametric = Parametric {
            shadows: number("ParametricShadows"),
            darks: number("ParametricDarks"),
            lights: number("ParametricLights"),
            highlights: number("ParametricHighlights"),
            splits: [
                split("ParametricShadowSplit", 25.0),
                split("ParametricMidtoneSplit", 50.0),
                split("ParametricHighlightSplit", 75.0),
            ],
        };
        if parametric.is_identity() {
            parametric = Parametric::default();
        }
        Params {
            exposure: number("Exposure2012"),
            contrast: number("Contrast2012"),
            highlights: number("Highlights2012"),
            shadows: number("Shadows2012"),
            whites: number("Whites2012"),
            blacks: number("Blacks2012"),
            temperature: d.number("Temperature").filter(|_| custom_white),
            tint: d.number("Tint").filter(|_| custom_white),
            vibrance: number("Vibrance"),
            saturation: if grayscale {
                -100.0
            } else {
                number("Saturation")
            },
            parametric,
            curve: curve("ToneCurvePV2012"),
            channel_curves: ["Red", "Green", "Blue"]
                .map(|channel| curve(&format!("ToneCurvePV2012{channel}"))),
            hsl: HSL_COLORS.map(|color| Hsl {
                hue: number(&format!("HueAdjustment{color}")),
                saturation: number(&format!("SaturationAdjustment{color}")),
                luminance: number(&format!("LuminanceAdjustment{color}")),
            }),
        }
    }

    /// Whether these settings leave every pixel as it is.
    pub fn is_identity(&self) -> bool {
        let sliders = [
            self.exposure,
            self.contrast,
            self.highlights,
            self.shadows,
            self.whites,
            self.blacks,
            self.vibrance,
            self.saturation,
        ];
        sliders == [0.0; 8]
            && self.temperature.is_none()
            && self.tint.is_none()
            && self.parametric.is_identity()
            && is_straight(&self.curve)
            && self.channel_curves.iter().all(|c| is_straight(c))
            && self.hsl == [Hsl::default(); 8]
    }
}

impl Parametric {
    fn is_identity(&self) -> bool {
        [self.shadows, self.darks, self.lights, self.highlights] == [0.0; 4]
    }
}

const HSL_COLORS: [&str; 8] = [
    "Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta",
];

/// Whether a point curve changes nothing. Curves are flat beyond their end
/// points, so a straight one must reach both ends.
pub(crate) fn is_straight(curve: &[(f32, f32)]) -> bool {
    match curve {
        [] => true,
        [first, .., last] => first.0 <= 0.0 && last.0 >= 255.0 && curve.iter().all(|(x, y)| x == y),
        [_] => false,
    }
}

/// Settings from before 2012 mean something else and are not developed.
fn is_older_process(d: &Develop) -> bool {
    d.number("ProcessVersion").is_some_and(|v| v < 6.0)
}

/// Whether a photo with an older process version was edited, going by the
/// settings of that time and their defaults for RAW files.
fn has_older_edits(d: &Develop) -> bool {
    const SETTINGS: [(&str, f32); 7] = [
        ("Exposure", 0.0),
        ("Shadows", 5.0),
        ("Brightness", 50.0),
        ("Contrast", 25.0),
        ("HighlightRecovery", 0.0),
        ("FillLight", 0.0),
        ("Clarity", 0.0),
    ];
    let changed = |(name, default)| d.number(name).is_some_and(|v| v != 0.0 && v != default);
    is_older_process(d) && (SETTINGS.into_iter().any(changed) || !Params::read(d).is_identity())
}

/// Whether sharpening differs from what Lightroom does by default, which is
/// 40 for RAW files and none for others.
fn is_sharpened(d: &Develop) -> bool {
    let differs = |name, default| d.number(name).is_some_and(|v| v != default);
    let amount = d.number("Sharpness").unwrap_or(0.0);
    amount != 0.0
        && (amount != 40.0
            || differs("SharpenRadius", 1.0)
            || differs("SharpenDetail", 25.0)
            || differs("SharpenEdgeMasking", 0.0))
}

/// What the "Edited" mark on a photo says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    None,
    /// The edits are shown approximately.
    Approx,
    /// Whole edits are missing: masks, healing, a creative look, or anything
    /// from an older process version.
    Partial,
}

/// Crop is shown exactly and lens corrections are on by default, so neither
/// gives a badge by itself.
pub fn badge(d: Option<&Develop>) -> Badge {
    let Some(d) = d else {
        return Badge::None;
    };
    let missing = not_shown(d);
    if missing.iter().any(|name| PARTIAL.contains(name)) {
        Badge::Partial
    } else if missing.iter().any(|&name| name != LENS_CORRECTIONS)
        || !Params::from_develop(d).is_identity()
    {
        Badge::Approx
    } else {
        Badge::None
    }
}

const OLDER_PROCESS: &str = "Older process version";
const MASKS: &str = "Masks";
const HEALING: &str = "Healing";
const CREATIVE_LOOK: &str = "Creative look";
const LENS_CORRECTIONS: &str = "Lens corrections";
const PARTIAL: [&str; 4] = [OLDER_PROCESS, MASKS, HEALING, CREATIVE_LOOK];

/// Settings that hide an edit when they differ from their neutral value.
/// Only edits a user makes on purpose belong here: Lightroom sharpens and
/// removes color noise by default.
const NOT_SHOWN: &[(&str, &[(&str, f32)])] = &[
    (
        "White balance",
        &[("IncrementalTemperature", 0.0), ("IncrementalTint", 0.0)],
    ),
    ("Texture", &[("Texture", 0.0)]),
    ("Clarity", &[("Clarity2012", 0.0)]),
    ("Dehaze", &[("Dehaze", 0.0)]),
    ("Glow", &[("Glow", 0.0)]),
    ("Vignette", &[("PostCropVignetteAmount", 0.0)]),
    ("Grain", &[("GrainAmount", 0.0)]),
    (
        "Color grading",
        &[
            ("SplitToningShadowSaturation", 0.0),
            ("SplitToningHighlightSaturation", 0.0),
            ("ColorGradeMidtoneSat", 0.0),
            ("ColorGradeGlobalSat", 0.0),
            ("ColorGradeShadowLum", 0.0),
            ("ColorGradeMidtoneLum", 0.0),
            ("ColorGradeHighlightLum", 0.0),
            ("ColorGradeGlobalLum", 0.0),
        ],
    ),
    (
        "Calibration",
        &[
            ("ShadowTint", 0.0),
            ("RedHue", 0.0),
            ("RedSaturation", 0.0),
            ("GreenHue", 0.0),
            ("GreenSaturation", 0.0),
            ("BlueHue", 0.0),
            ("BlueSaturation", 0.0),
        ],
    ),
    (
        "Black and white mix",
        &[
            ("GrayMixerRed", 0.0),
            ("GrayMixerOrange", 0.0),
            ("GrayMixerYellow", 0.0),
            ("GrayMixerGreen", 0.0),
            ("GrayMixerAqua", 0.0),
            ("GrayMixerBlue", 0.0),
            ("GrayMixerPurple", 0.0),
            ("GrayMixerMagenta", 0.0),
        ],
    ),
    ("Noise reduction", &[("LuminanceSmoothing", 0.0)]),
    (
        "Perspective",
        &[
            ("PerspectiveUpright", 0.0),
            ("PerspectiveVertical", 0.0),
            ("PerspectiveHorizontal", 0.0),
            ("PerspectiveRotate", 0.0),
            ("PerspectiveAspect", 0.0),
            ("PerspectiveScale", 100.0),
            ("PerspectiveX", 0.0),
            ("PerspectiveY", 0.0),
        ],
    ),
    ("HDR", &[("HDREditMode", 0.0)]),
    (
        LENS_CORRECTIONS,
        &[
            ("LensProfileEnable", 0.0),
            ("AutoLateralCA", 0.0),
            ("LensManualDistortionAmount", 0.0),
            ("VignetteAmount", 0.0),
            ("DefringePurpleAmount", 0.0),
            ("DefringeGreenAmount", 0.0),
        ],
    ),
];

/// The active edits that the picture does not show, by name.
pub fn not_shown(d: &Develop) -> Vec<&'static str> {
    let creative_look = d
        .look_name
        .as_ref()
        .is_some_and(|name| !DEFAULT_LOOKS.contains(&name.as_str()));
    let differs = |&(name, neutral): &(&str, f32)| d.number(name).is_some_and(|v| v != neutral);
    [
        (OLDER_PROCESS, has_older_edits(d)),
        (MASKS, d.has_masks),
        (HEALING, d.has_healing),
        (CREATIVE_LOOK, creative_look),
        ("Sharpening", is_sharpened(d)),
    ]
    .into_iter()
    .chain(
        NOT_SHOWN
            .iter()
            .map(|(name, settings)| (*name, settings.iter().any(differs))),
    )
    .filter_map(|(name, active)| active.then_some(name))
    .collect()
}

/// Adobe's default looks for color and for black and white photos.
const DEFAULT_LOOKS: [&str; 2] = ["Adobe Color", "Adobe Monochrome"];
#[cfg(test)]
mod tests {
    use super::*;
    use culler_xmp::Crop;

    fn develop(fields: &[(&str, &str)]) -> Develop {
        Develop {
            fields: fields
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..Develop::default()
        }
    }

    /// What Lightroom writes for a photo nobody has edited.
    fn defaults() -> Develop {
        let mut d = develop(&[
            ("ProcessVersion", "15.4"),
            ("WhiteBalance", "As Shot"),
            ("Temperature", "5250"),
            ("Tint", "+7"),
            ("Exposure2012", "0.00"),
            ("Contrast2012", "0"),
            ("ParametricShadows", "0"),
            ("ParametricShadowSplit", "25"),
            ("ParametricMidtoneSplit", "50"),
            ("ParametricHighlightSplit", "75"),
            ("Sharpness", "40"),
            ("SharpenRadius", "+1.0"),
            ("SharpenDetail", "25"),
            ("SharpenEdgeMasking", "0"),
            ("LuminanceSmoothing", "0"),
            ("ColorNoiseReduction", "25"),
            ("ColorNoiseReductionDetail", "50"),
            ("ColorGradeBlending", "50"),
            ("ColorGradeGlobalSat", "0"),
            ("AutoLateralCA", "1"),
            ("LensProfileEnable", "1"),
            ("LensProfileDistortionScale", "100"),
            ("LensManualDistortionAmount", "0"),
            ("VignetteAmount", "0"),
            ("DefringePurpleAmount", "0"),
            ("DefringePurpleHueLo", "30"),
            ("PerspectiveUpright", "0"),
            ("PerspectiveRotate", "0.0"),
            ("PerspectiveScale", "100"),
            ("PerspectiveX", "0.00"),
            ("HDREditMode", "0"),
            ("ConvertToGrayscale", "False"),
            ("ToneCurveName2012", "Linear"),
            ("CameraProfile", "Adobe Standard"),
        ]);
        d.look_name = Some("Adobe Color".into());
        for name in ["", "Red", "Green", "Blue"] {
            d.curves.insert(
                format!("ToneCurvePV2012{name}"),
                vec![(0.0, 0.0), (255.0, 255.0)],
            );
        }
        d
    }

    fn with(name: &str, value: &str) -> Develop {
        let mut d = defaults();
        d.fields.insert(name.into(), value.into());
        d
    }

    #[test]
    fn defaults_are_identity() {
        assert!(Params::default().is_identity());
        assert_eq!(Params::from_develop(&defaults()), Params::default());
        assert_eq!(Params::from_develop(&Develop::default()), Params::default());
        let straight = Params {
            curve: vec![(0.0, 0.0), (128.0, 128.0), (255.0, 255.0)],
            ..Params::default()
        };
        assert!(straight.is_identity());
    }

    #[test]
    fn settings_are_read() {
        let mut d = develop(&[
            ("ProcessVersion", "15.4"),
            ("WhiteBalance", "Custom"),
            ("Temperature", "6100"),
            ("Tint", "-12"),
            ("Exposure2012", "+0.70"),
            ("Contrast2012", "+7"),
            ("Highlights2012", "-55"),
            ("Shadows2012", "+50"),
            ("Whites2012", "+44"),
            ("Blacks2012", "-15"),
            ("Vibrance", "+15"),
            ("Saturation", "-5"),
            ("ParametricDarks", "-20"),
            ("ParametricHighlightSplit", "80"),
            ("HueAdjustmentOrange", "+10"),
            ("SaturationAdjustmentRed", "-30"),
            ("LuminanceAdjustmentMagenta", "+40"),
        ]);
        let curve = vec![(0.0, 10.0), (255.0, 240.0)];
        d.curves.insert("ToneCurvePV2012".into(), curve.clone());
        d.curves.insert("ToneCurvePV2012Blue".into(), curve.clone());
        let p = Params::from_develop(&d);
        assert_eq!((p.exposure, p.contrast), (0.7, 7.0));
        assert_eq!((p.highlights, p.shadows), (-55.0, 50.0));
        assert_eq!((p.whites, p.blacks), (44.0, -15.0));
        assert_eq!((p.temperature, p.tint), (Some(6100.0), Some(-12.0)));
        assert_eq!((p.vibrance, p.saturation), (15.0, -5.0));
        assert_eq!(p.parametric.darks, -20.0);
        assert_eq!(p.parametric.splits, [25.0, 50.0, 80.0]);
        assert_eq!(p.hsl[1].hue, 10.0);
        assert_eq!(p.hsl[0].saturation, -30.0);
        assert_eq!(p.hsl[7].luminance, 40.0);
        assert_eq!(p.curve, curve);
        assert_eq!(p.channel_curves, [vec![], vec![], curve]);
        assert!(!p.is_identity());
    }

    #[test]
    fn white_balance_as_shot_is_left_alone() {
        let p = Params::from_develop(&with("Temperature", "4000"));
        assert_eq!((p.temperature, p.tint), (None, None));
        assert!(p.is_identity());
    }

    #[test]
    fn black_and_white_is_shown_without_color() {
        let p = Params::from_develop(&with("ConvertToGrayscale", "True"));
        assert_eq!(p.saturation, -100.0);
    }

    #[test]
    fn older_process_versions_are_not_developed() {
        for (version, field) in [("5.0", "Exposure"), ("5.7", "Vibrance")] {
            let mut d = with("Brightness", "+50");
            d.fields.insert("ProcessVersion".into(), version.into());
            assert_eq!(badge(Some(&d)), Badge::None);
            d.fields.insert(field.into(), "+1.00".into());
            assert!(Params::from_develop(&d).is_identity(), "{version}");
            assert_eq!(not_shown(&d)[0], "Older process version");
            assert_eq!(badge(Some(&d)), Badge::Partial);
        }
        assert!(!Params::from_develop(&with("Exposure2012", "1")).is_identity());
    }

    #[test]
    fn no_edits_have_no_badge() {
        assert_eq!(badge(None), Badge::None);
        assert_eq!(badge(Some(&Develop::default())), Badge::None);
        assert_eq!(badge(Some(&defaults())), Badge::None);
        // Shown exactly, so there is nothing to warn about.
        let mut cropped = defaults();
        cropped.crop = Some(Crop {
            left: 0.1,
            top: 0.1,
            right: 0.9,
            bottom: 0.9,
            angle: 1.0,
        });
        assert_eq!(badge(Some(&cropped)), Badge::None);
    }

    #[test]
    fn edits_are_approximate() {
        for (name, value) in [
            ("Exposure2012", "+0.70"),
            ("HueAdjustmentBlue", "5"),
            ("ParametricLights", "-3"),
            ("Clarity2012", "+10"),
            ("PostCropVignetteAmount", "-10"),
            ("Sharpness", "80"),
            ("WhiteBalance", "Custom"),
        ] {
            assert_eq!(badge(Some(&with(name, value))), Badge::Approx, "{name}");
        }
        let mut curved = defaults();
        curved.curves.insert(
            "ToneCurvePV2012Red".into(),
            vec![(0.0, 0.0), (128.0, 140.0), (255.0, 255.0)],
        );
        assert_eq!(badge(Some(&curved)), Badge::Approx);
    }

    #[test]
    fn missing_edits_are_partial() {
        let mut masks = defaults();
        masks.has_masks = true;
        let mut healing = defaults();
        healing.has_healing = true;
        let mut look = defaults();
        look.look_name = Some("Vintage 07".into());
        for (d, name) in [
            (masks, "Masks"),
            (healing, "Healing"),
            (look, "Creative look"),
        ] {
            assert_eq!(badge(Some(&d)), Badge::Partial, "{name}");
            assert!(not_shown(&d).contains(&name), "{name}");
        }
    }

    #[test]
    fn lens_corrections_are_listed_without_a_badge() {
        assert_eq!(not_shown(&defaults()), ["Lens corrections"]);
        for (name, value) in [("VignetteAmount", "20"), ("DefringeGreenAmount", "3")] {
            let d = with(name, value);
            assert_eq!(not_shown(&d), ["Lens corrections"]);
            assert_eq!(badge(Some(&d)), Badge::None, "{name}");
        }
        let mut off = with("LensProfileEnable", "0");
        off.fields.insert("AutoLateralCA".into(), "0".into());
        assert!(not_shown(&off).is_empty());
    }

    #[test]
    fn settings_not_shown_are_named() {
        for (field, value, name) in [
            ("Texture", "+5", "Texture"),
            ("Clarity2012", "-5", "Clarity"),
            ("Dehaze", "+5", "Dehaze"),
            ("GrainAmount", "20", "Grain"),
            ("PostCropVignetteAmount", "-9", "Vignette"),
            ("SplitToningShadowSaturation", "9", "Color grading"),
            ("ColorGradeMidtoneLum", "-9", "Color grading"),
            ("LuminanceSmoothing", "20", "Noise reduction"),
            ("Sharpness", "90", "Sharpening"),
            ("PerspectiveUpright", "1", "Perspective"),
            ("PerspectiveScale", "95", "Perspective"),
            ("RedHue", "5", "Calibration"),
            ("GrayMixerRed", "-8", "Black and white mix"),
            ("HDREditMode", "1", "HDR"),
            ("IncrementalTemperature", "+8", "White balance"),
        ] {
            let d = with(field, value);
            assert!(not_shown(&d).contains(&name), "{field}");
        }
        // A color grading hue without saturation has no effect.
        let hue = with("SplitToningShadowHue", "200");
        assert_eq!(not_shown(&hue), ["Lens corrections"]);
    }
}
