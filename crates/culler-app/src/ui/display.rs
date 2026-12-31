//! The camera, the lens and the exposure of a photo, as on the display on top of
//! a camera.

use culler_image::Metadata;
use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{
    Align2, Color32, CornerRadius, FontId, Painter, Popup, Pos2, Rect, Role, Sense, Shape, Stroke,
    StrokeKind, Ui, WidgetInfo, pos2, vec2,
};

use crate::theme;

/// The display itself, darker than all around it.
const GLASS: Color32 = Color32::from_gray(0x10);
/// Its upper edge lies in the shadow, its lower one in the light.
const SHADOW: Color32 = Color32::from_gray(0x07);
const LIGHT: Color32 = Color32::from_gray(0x42);
const LIT: Color32 = Color32::from_gray(0xee);
/// Segments that are off, which can just be seen.
const UNLIT: Color32 = Color32::from_gray(0x1c);

const MARGIN: f32 = 10.0;
/// The height of the large numbers where there is enough room. Then the display
/// grows no wider: spread apart, it would not look like one.
const TALLEST: f32 = 38.0;
/// The small ones, compared to these.
const SMALL: f32 = 0.56;
/// What follows is compared to the height of a digit: its width, how much the
/// next one is further on, how thick segments are, and how far the top leans
/// to the right.
const WIDTH: f32 = 0.54;
const ADVANCE: f32 = 0.79;
const THICK: f32 = 0.125;
const SLANT: f32 = 0.1;
/// How much more room the two marks for seconds need.
const SECONDS: f32 = 0.14;
/// The same for the "1/" of the shutter time.
const ONE_OVER: f32 = 0.7;

/// How many digits there is room for. More are drawn narrower.
const SHUTTER_DIGITS: usize = 4;
const APERTURE_DIGITS: usize = 3;
const ISO_DIGITS: usize = 6;
const FOCAL_DIGITS: usize = 4;

fn known(value: Option<f32>, greatest: f32) -> Option<f32> {
    value.filter(|&value| value > 0.0 && value <= greatest)
}

/// Without a decimal that is zero.
fn short(value: f32) -> String {
    ((value * 10.0).round() / 10.0).to_string()
}

/// Longer times are written in seconds.
const LONGEST_FRACTION: f32 = 0.26;
const BULB: &str = "buLb";

/// `1/200`, or `2"5` for two and a half seconds.
fn shutter(seconds: Option<f32>) -> Option<String> {
    let seconds = known(seconds, 3.6e6)?;
    if seconds < LONGEST_FRACTION {
        let part = (1.0 / seconds).round();
        return (part < 1e6).then(|| format!("1/{part}"));
    }
    let tenths = (seconds * 10.0).round();
    Some(match tenths {
        ..100.0 if tenths % 10.0 != 0.0 => {
            format!("{}\"{}", (tenths / 10.0).floor(), tenths % 10.0)
        }
        ..99_995.0 => format!("{}\"", (tenths / 10.0).round()),
        // No camera shows this many seconds.
        _ => format!("{}h", (seconds / 3600.0).round()),
    })
}

fn shutter_of(metadata: &Metadata) -> Option<String> {
    // Not in the standard, but Canon writes 9 for bulb.
    let is_bulb = |(name, value): &(String, String)| name == "ExposureProgram" && value == "9";
    shutter(metadata.shutter).or_else(|| metadata.tags.iter().any(is_bulb).then(|| BULB.to_owned()))
}

fn aperture(number: Option<f32>) -> Option<String> {
    let number = known(number, 999.0)?;
    Some(match number {
        ..0.995 => format!("F{}", (number * 100.0).round() / 100.0),
        ..9.95 => format!("F{number:.1}"),
        _ => format!("F{number:.0}"),
    })
}

fn iso(value: Option<f32>) -> Option<String> {
    let value = known(value, 9_999_999.0)?.round();
    (value >= 1.0).then(|| value.to_string())
}

fn focal(millimeters: Option<f32>) -> Option<String> {
    let millimeters = known(millimeters, 99_999.0)?;
    Some(match millimeters {
        ..0.05 => return None,
        ..99.95 => short(millimeters),
        _ => millimeters.round().to_string(),
    })
}

/// The known values as they are in the file, not rounded as on a camera.
fn exact(metadata: &Metadata) -> Vec<String> {
    let rounded = |value: f32, steps: f64| (f64::from(value) * steps).round() / steps;
    let known = |value: Option<f32>| value.filter(|v| *v > 0.0 && v.is_finite());
    let shutter = known(metadata.shutter).map(|seconds| match seconds {
        ..LONGEST_FRACTION => format!("1/{} s", rounded(1.0 / seconds, 10.0)),
        _ => format!("{} s", rounded(seconds, 1e4)),
    });
    let is_bulb = shutter_of(metadata).is_some_and(|text| text == BULB);
    [
        shutter.or(is_bulb.then(|| "bulb".to_owned())),
        known(metadata.aperture).map(|v| format!("f/{}", rounded(v, 1e4))),
        known(metadata.iso).map(|v| format!("ISO {}", rounded(v, 1e4))),
        known(metadata.focal).map(|v| format!("{} mm", rounded(v, 1e4))),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn names(metadata: &Metadata) -> impl Iterator<Item = String> {
    [metadata.camera.trim(), metadata.lens.trim()]
        .into_iter()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// The whole names, the exact values, and what the file has where the display
/// shows dashes.
fn tooltip(metadata: &Metadata) -> String {
    let mut lines: Vec<_> = names(metadata).collect();
    let values = exact(metadata);
    if !values.is_empty() {
        lines.push(values.join(", "));
    }
    for (tag, what, value) in [
        ("ExposureTime", "Shutter speed", metadata.shutter),
        ("FNumber", "Aperture", metadata.aperture),
        ("ISOSpeedRatings", "ISO", metadata.iso),
        ("FocalLength", "Focal length", metadata.focal),
    ] {
        let stored = metadata.tags.iter().find(|(name, _)| name == tag);
        if let (None, Some((_, text))) = (value, stored) {
            lines.push(format!("{what} in the file: {text}"));
        }
    }
    lines.join("\n")
}

/// All in one line, to be used elsewhere.
fn copied(metadata: &Metadata) -> String {
    let parts: Vec<_> = names(metadata).chain(exact(metadata)).collect();
    parts.join(", ")
}

/// Everything on the display, for those who hear it.
fn sentence(metadata: &Metadata) -> String {
    let name = |name: &str, what: &str| match name.trim() {
        "" => format!("{what} unknown"),
        name => name.to_owned(),
    };
    let shutter = match (shutter_of(metadata), metadata.shutter) {
        (Some(text), _) if text == BULB => "bulb, time unknown".to_owned(),
        (Some(text), _) if text.starts_with("1/") => format!("{text} second"),
        (Some(_), Some(seconds)) if short(seconds) == "1" => "1 second".to_owned(),
        (Some(_), Some(seconds)) => format!("{} seconds", short(seconds)),
        _ => "shutter speed unknown".to_owned(),
    };
    let aperture = aperture(metadata.aperture).map(|text| text.replace('F', "f/"));
    let focal = focal(metadata.focal).map(|text| format!("{text} millimeters"));
    [
        name(&metadata.camera, "camera"),
        name(&metadata.lens, "lens"),
        shutter,
        aperture.unwrap_or_else(|| "aperture unknown".to_owned()),
        format!("ISO {}", iso(metadata.iso).as_deref().unwrap_or("unknown")),
        focal.unwrap_or_else(|| "focal length unknown".to_owned()),
    ]
    .join(", ")
}

/// Which segments make a sign: one bit each for the top, then clockwise around,
/// and the last for the one in the middle.
fn segments(sign: char) -> u8 {
    match sign {
        '0' => 0b011_1111,
        '1' => 0b000_0110,
        '2' => 0b101_1011,
        '3' => 0b100_1111,
        '4' => 0b110_0110,
        '5' => 0b110_1101,
        '6' => 0b111_1101,
        '7' => 0b000_0111,
        '8' => 0b111_1111,
        '9' => 0b110_1111,
        'F' => 0b111_0001,
        'h' => 0b111_0100,
        'b' => 0b111_1100,
        'u' => 0b001_1100,
        'L' => 0b011_1000,
        '-' => 0b100_0000,
        _ => 0,
    }
}

/// `metadata` is `None` while the photo is being read. The display is as high
/// as later then, but nothing is lit.
pub fn show(ui: &mut Ui, metadata: Option<&Metadata>, is_one_of_many: bool) {
    let shutter_and_aperture =
        ONE_OVER + (SHUTTER_DIGITS + APERTURE_DIGITS) as f32 * ADVANCE + 0.3 + SLANT;
    let widest = shutter_and_aperture * TALLEST + 2.0 * MARGIN;
    let width = ui.available_width().min(widest.round());
    let tall = (width - 2.0 * MARGIN) / shutter_and_aperture;
    let small = tall * SMALL;
    let (camera_font, lens_font) = (theme::body(), theme::small());
    let (camera_line, lens_line) = (camera_font.size * 1.3, lens_font.size * 1.3);
    let names = camera_line + lens_line + 8.0;
    let height = 2.0 * MARGIN + names + tall + tall * 0.36 + small;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height.ceil()), Sense::CLICK);

    let of = if is_one_of_many {
        " of the focused photo"
    } else {
        ""
    };
    let said = metadata.map_or("the photo is being read".to_owned(), sentence);
    response.widget_info(|| {
        WidgetInfo::labeled(Role::Label, true, format!("Camera display{of}: {said}"))
    });
    if let Some(metadata) = metadata {
        let text = copied(metadata);
        if !text.is_empty() {
            Popup::context_menu(&response).show(|ui| {
                if ui.button("Copy").clicked() {
                    ui.copy_text(text);
                }
            });
        }
        let text = tooltip(metadata);
        if !text.is_empty() {
            response.on_hover_text(text);
        }
    }
    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    glass(painter, rect);
    let inner = rect.shrink(MARGIN);
    if let Some(metadata) = metadata {
        let line = |name: &str, font: FontId, y: f32, color: Color32| {
            let name = match name.trim() {
                "" => "\u{2013} \u{2013} \u{2013}",
                name => name,
            };
            let mut job = LayoutJob::simple_singleline(name.to_owned(), font, color);
            job.wrap = TextWrapping::truncate_at_width(inner.width());
            painter.galley(pos2(inner.left(), y), painter.layout_job(job), color);
        };
        line(&metadata.camera, camera_font, inner.top(), LIT);
        let y = inner.top() + camera_line;
        line(&metadata.lens, lens_font, y, theme::WEAK_TEXT);
    }

    // `None` leaves everything off, and dashes stand for what is not known.
    let text = |write: fn(Option<f32>) -> Option<String>, value: Option<f32>, unknown: &str| {
        metadata.map(|_| write(value).unwrap_or_else(|| unknown.to_owned()))
    };
    let value = |get: fn(&Metadata) -> Option<f32>| metadata.and_then(get);

    let top = inner.top() + names;
    let shutter = metadata.map(|m| shutter_of(m).unwrap_or_else(|| "----".to_owned()));
    let is_fraction = shutter.as_ref().is_some_and(|text| text.starts_with("1/"));
    one_over(painter, pos2(inner.left(), top), tall, is_fraction);
    let digits = shutter.as_deref().map(|text| text.trim_start_matches("1/"));
    let start = pos2(inner.left() + ONE_OVER * tall, top);
    number(painter, start, tall, digits, SHUTTER_DIGITS);

    let width_of = |digits: usize, tall: f32| (digits as f32 * ADVANCE - ADVANCE + WIDTH) * tall;
    let aperture = text(aperture, value(|m| m.aperture), "F--");
    let start = inner.right() - width_of(APERTURE_DIGITS, tall) - SLANT * tall;
    number(
        painter,
        pos2(start, top),
        tall,
        aperture.as_deref(),
        APERTURE_DIGITS,
    );

    let top = top + tall * 1.36;
    let unit = |at: Pos2, side: Align2, text: &str| {
        let color = if metadata.is_some() {
            theme::WEAK_TEXT
        } else {
            LIGHT
        };
        let font = FontId::proportional((small * 0.62).max(9.0));
        painter.text(at, side, text, font, color)
    };
    let label = unit(
        pos2(inner.left(), top + small * 1.08),
        Align2::LEFT_BOTTOM,
        "ISO",
    );
    let iso = text(iso, value(|m| m.iso), "---");
    let start = pos2(label.right() + 5.0, top);
    number(painter, start, small, iso.as_deref(), ISO_DIGITS);

    let label = unit(
        pos2(inner.right(), top + small * 1.08),
        Align2::RIGHT_BOTTOM,
        "mm",
    );
    let focal = text(focal, value(|m| m.focal), "---");
    // Next to its unit.
    let focal = focal.map(|text| {
        let digits = text.chars().filter(|&c| segments(c) != 0).count();
        " ".repeat(FOCAL_DIGITS.saturating_sub(digits)) + &text
    });
    let start = label.left() - 5.0 - width_of(FOCAL_DIGITS, small) - SLANT * small;
    number(
        painter,
        pos2(start, top),
        small,
        focal.as_deref(),
        FOCAL_DIGITS,
    );
}

fn glass(painter: &Painter, rect: Rect) {
    let radius = CornerRadius::same(6);
    painter.rect_filled(rect.translate(vec2(0.0, 1.0)), radius, LIGHT);
    painter.rect_filled(rect, radius, SHADOW);
    painter.rect_filled(rect.with_min_y(rect.top() + 2.0), radius, GLASS);
    let edge = Stroke::new(1.0, SHADOW);
    painter.rect_stroke(rect, radius, edge, StrokeKind::Inside);
}

/// Draws signs in cells for `room` of them. `.` and `"` stand between two cells.
fn number(painter: &Painter, start: Pos2, tall: f32, text: Option<&str>, room: usize) {
    let text = text.unwrap_or_default();
    let count = text.chars().filter(|c| !is_between(*c)).count();
    let narrow = (room as f32 / count.max(1) as f32).min(1.0);
    let pen = Pen {
        painter,
        start,
        tall,
        narrow,
    };
    let mut cell = 0;
    let mut moved = 0.0;
    for sign in text.chars() {
        // Of the cell before, which is drawn already.
        let gap = (cell as f32 - 1.0) * ADVANCE + WIDTH + moved;
        match sign {
            '.' => pen.point(gap),
            '"' => {
                pen.seconds(gap);
                moved += SECONDS;
            }
            _ => {
                pen.digit(cell as f32 * ADVANCE + moved, segments(sign));
                cell += 1;
            }
        }
    }
    for cell in cell..room {
        pen.digit(cell as f32 * ADVANCE + moved, 0);
    }
}

fn is_between(sign: char) -> bool {
    matches!(sign, '.' | '"')
}

fn one_over(painter: &Painter, start: Pos2, tall: f32, is_lit: bool) {
    let pen = Pen {
        painter,
        start,
        tall,
        narrow: 1.0,
    };
    let color = if is_lit { LIT } else { UNLIT };
    let x = THICK / 2.0;
    pen.upright(x, 0.0, 0.5, color);
    pen.upright(x, 0.5, 1.0, color);
    let (left, right, half) = (0.27, 0.45, THICK * 0.45);
    pen.shape(
        &[
            (right - half, 0.0),
            (right + half, 0.0),
            (left + half, 1.0),
            (left - half, 1.0),
        ],
        color,
    );
}

/// Draws in units of the height of a digit.
struct Pen<'a> {
    painter: &'a Painter,
    start: Pos2,
    tall: f32,
    narrow: f32,
}

/// Half of the space between two segments.
const GAP: f32 = 0.014;

impl Pen<'_> {
    fn shape(&self, corners: &[(f32, f32)], color: Color32) {
        let at = |&(x, y): &(f32, f32)| {
            let x = x * self.narrow + (1.0 - y) * SLANT;
            self.start + vec2(x, y) * self.tall
        };
        let corners = corners.iter().map(at).collect();
        self.painter
            .add(Shape::convex_polygon(corners, color, Stroke::NONE));
    }

    /// A segment from the left to the right, with pointed ends.
    fn level(&self, from: f32, to: f32, y: f32, color: Color32) {
        let (half, from, to) = (THICK / 2.0, from + GAP, to - GAP);
        let corners = [
            (from, y),
            (from + half, y - half),
            (to - half, y - half),
            (to, y),
            (to - half, y + half),
            (from + half, y + half),
        ];
        self.shape(&corners, color);
    }

    /// A segment from the top down. Those at the ends of a digit are cut there,
    /// so that all have the same height.
    fn upright(&self, x: f32, from: f32, to: f32, color: Color32) {
        let half = THICK / 2.0;
        let from = if from == 0.0 { half } else { from } + GAP;
        let to = if to == 1.0 { 1.0 - half } else { to } - GAP;
        let corners = [
            (x, from),
            (x + half, from + half),
            (x + half, to - half),
            (x, to),
            (x - half, to - half),
            (x - half, from + half),
        ];
        self.shape(&corners, color);
    }

    fn digit(&self, x: f32, lit: u8) {
        let half = THICK / 2.0;
        let (left, right) = (x + half, x + WIDTH - half);
        // The lit ones last, so that no edge of them is covered.
        for is_lit in [false, true] {
            let color = if is_lit { LIT } else { UNLIT };
            for part in (0..7).filter(|part| (lit >> part & 1 == 1) == is_lit) {
                match part {
                    0 => self.level(left, right, half, color),
                    1 => self.upright(right, 0.0, 0.5, color),
                    2 => self.upright(right, 0.5, 1.0, color),
                    3 => self.level(left, right, 1.0 - half, color),
                    4 => self.upright(left, 0.5, 1.0, color),
                    5 => self.upright(left, 0.0, 0.5, color),
                    _ => self.level(left, right, 0.5, color),
                }
            }
        }
    }

    /// Both in the space after a digit that ends at `x`.
    fn point(&self, x: f32) {
        let (left, right) = (x + 0.07, x + 0.07 + THICK);
        let top = 1.0 - THICK;
        self.shape(&[(left, top), (right, top), (right, 1.0), (left, 1.0)], LIT);
    }

    fn seconds(&self, x: f32) {
        for left in [x + 0.09, x + 0.2] {
            let right = left + 0.07;
            let end = 0.3;
            self.shape(&[(left, 0.0), (right, 0.0), (right, end), (left, end)], LIT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTHING: [Option<f32>; 6] = [
        None,
        Some(0.0),
        Some(-1.0),
        Some(f32::NAN),
        Some(f32::INFINITY),
        Some(f32::MAX),
    ];

    fn check(write: fn(Option<f32>) -> Option<String>, expected: &[(f32, &str)]) {
        for (value, text) in expected {
            assert_eq!(write(Some(*value)).as_deref(), Some(*text), "{value}");
        }
        for value in NOTHING {
            assert_eq!(write(value), None, "{value:?}");
        }
    }

    #[test]
    fn shutter_times_are_written_as_on_a_camera() {
        check(
            shutter,
            &[
                (1.0 / 200.0, "1/200"),
                (1.0 / 8000.0, "1/8000"),
                (1.0 / 32000.0, "1/32000"),
                (1.0 / 12.8, "1/13"),
                (0.25, "1/4"),
                (1.0 / 3.0, "0\"3"),
                (0.8, "0\"8"),
                (0.98, "1\""),
                (1.0, "1\""),
                (1.3, "1\"3"),
                (2.5, "2\"5"),
                (9.97, "10\""),
                (30.0, "30\""),
                // Held open by hand.
                (125.0, "125\""),
                (9999.0, "9999\""),
                (10_800.0, "3h"),
            ],
        );
    }

    #[test]
    fn apertures_are_written_as_on_a_camera() {
        check(
            aperture,
            &[
                (0.95, "F0.95"),
                (0.7, "F0.7"),
                (1.2, "F1.2"),
                (1.0, "F1.0"),
                (4.0, "F4.0"),
                (5.6, "F5.6"),
                (9.96, "F10"),
                (11.0, "F11"),
                (32.0, "F32"),
            ],
        );
    }

    #[test]
    fn iso_and_focal_length_are_written_as_on_a_camera() {
        check(
            iso,
            &[
                (50.0, "50"),
                (200.0, "200"),
                (12_800.0, "12800"),
                (409_600.0, "409600"),
                (3_280_000.0, "3280000"),
            ],
        );
        check(
            focal,
            &[
                (50.0, "50"),
                (70.0, "70"),
                (23.5, "23.5"),
                (4.25, "4.3"),
                (149.6, "150"),
                (1200.0, "1200"),
            ],
        );
        assert_eq!(focal(Some(0.01)), None);
    }

    #[test]
    fn a_bulb_exposure_without_its_time_says_so() {
        let mut metadata = Metadata {
            tags: vec![("ExposureProgram".into(), "9".into())],
            ..Metadata::default()
        };
        assert_eq!(shutter_of(&metadata).as_deref(), Some("buLb"));
        assert!(sentence(&metadata).contains(", bulb, time unknown,"));
        metadata.shutter = Some(125.0);
        assert_eq!(shutter_of(&metadata).as_deref(), Some("125\""));
        assert!(sentence(&metadata).contains(", 125 seconds,"));
        metadata.shutter = None;
        metadata.tags[0].1 = "1".into();
        assert_eq!(shutter_of(&metadata), None);
    }

    #[test]
    fn the_tooltip_has_the_exact_values() {
        let mut metadata = Metadata {
            camera: "Camera 7".into(),
            lens: "Lens".into(),
            shutter: Some(10.0 / 63.0),
            aperture: Some(0.95),
            iso: Some(102_400.0),
            focal: Some(4.25),
            ..Metadata::default()
        };
        let text = "Camera 7\nLens\n1/6.3 s, f/0.95, ISO 102400, 4.25 mm";
        assert_eq!(tooltip(&metadata), text);
        for (seconds, text) in [
            (1.0 / 200.0, "1/200 s"),
            (1.0 / 32_000.0, "1/32000 s"),
            (1.0 / 3.0, "0.3333 s"),
            (90.5, "90.5 s"),
            (10_800.0, "10800 s"),
        ] {
            metadata.shutter = Some(seconds);
            assert_eq!(exact(&metadata)[0], text);
        }
        assert_eq!(tooltip(&Metadata::default()), "");
    }

    #[test]
    fn the_tooltip_has_what_the_file_says_where_the_display_has_dashes() {
        let tag = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        let metadata = Metadata {
            lens: "Lens".into(),
            iso: Some(200.0),
            tags: vec![
                tag("FNumber", "0"),
                tag("FocalLength", "unknown"),
                tag("ISOSpeedRatings", "200"),
            ],
            ..Metadata::default()
        };
        let text = "Lens\nISO 200\nAperture in the file: 0\nFocal length in the file: unknown";
        assert_eq!(tooltip(&metadata), text);
    }

    #[test]
    fn every_sign_has_its_own_segments() {
        let signs: Vec<char> = "0123456789FhbuL-".chars().collect();
        for (i, &a) in signs.iter().enumerate() {
            assert_ne!(segments(a), 0, "{a}");
            for &b in &signs[i + 1..] {
                assert_ne!(segments(a), segments(b), "{a} {b}");
            }
        }
        // The usual ones: top, clockwise around, middle.
        assert_eq!(segments('8'), 0b111_1111);
        assert_eq!(segments('1'), 0b000_0110);
        assert_eq!(segments('-'), 0b100_0000);
    }

    #[test]
    fn the_display_is_read_as_one_sentence() {
        let metadata = Metadata {
            camera: "Camera 7".into(),
            lens: "Lens 50mm F1.2".into(),
            shutter: Some(0.005),
            aperture: Some(4.0),
            iso: Some(200.0),
            focal: Some(50.0),
            ..Metadata::default()
        };
        assert_eq!(
            sentence(&metadata),
            "Camera 7, Lens 50mm F1.2, 1/200 second, f/4.0, ISO 200, 50 millimeters"
        );
        let metadata = Metadata {
            shutter: Some(2.5),
            ..Metadata::default()
        };
        assert_eq!(
            sentence(&metadata),
            "camera unknown, lens unknown, 2.5 seconds, aperture unknown, ISO unknown, \
             focal length unknown"
        );
        let one = Metadata {
            shutter: Some(1.0),
            ..Metadata::default()
        };
        assert!(sentence(&one).contains(", 1 second,"));
    }

    #[test]
    #[ignore = "writes an image to CULLER_FRAMES"]
    fn frame_of_unusual_values() {
        let values = [
            (2.5, 0.95, 409_600.0, 23.5),
            (0.8, 11.0, 50.0, 1200.0),
            (30.0, 1.2, 12_800.0, 4.3),
            (1.0 / 32_000.0, 32.0, 3_280_000.0, 149.5),
            (125.0, 5.6, 6400.0, 70.0),
            (1.0 / 8000.0, 7.1, 800.0, 35.0),
        ];
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(200.0, 720.0))
            .with_pixels_per_point(2.0)
            .build_ui(move |ui| {
                for (shutter, aperture, iso, focal) in values {
                    let metadata = Metadata {
                        shutter: Some(shutter),
                        aperture: Some(aperture),
                        iso: Some(iso),
                        focal: Some(focal),
                        ..Metadata::default()
                    };
                    show(ui, Some(&metadata), false);
                }
            });
        harness.run();
        let folder = std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES is not set");
        let file = std::path::Path::new(&folder).join("display-unusual-values.png");
        harness.render().unwrap().save(file).unwrap();
    }
}
