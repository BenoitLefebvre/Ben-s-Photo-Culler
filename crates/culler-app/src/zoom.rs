//! Where each point of a photo is on screen, and which part of it is shown.
//! Nothing here draws.
//!
//! There are three kinds of positions:
//! - *stored*: pixels of the photo as it is in the file, neither cropped nor
//!   turned. This is what cameras and sidecars speak of.
//! - *shown*: pixels of the photo after crop and rotation. [`Framing`] goes
//!   between these two.
//! - on *screen*: points in the window. [`View`] goes between shown and screen.

use culler_develop::{Geometry, output_size};
use culler_xmp::Crop;
use eframe::egui::emath::GuiRounding;
use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};
use serde::{Deserialize, Serialize};

use crate::library::Focus;

/// The largest zoom, in physical pixels for each pixel of the photo.
pub const GREATEST: f32 = 8.0;
/// Zooms this close to each other look the same.
const SAME: f32 = 1.001;
/// Where the wheel stops between the whole photo and `GREATEST`.
const STEPS: [f32; 10] = [0.5, 1.0, 1.5, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, GREATEST];
/// How much larger than the whole photo the first of them has to be.
const APART: f32 = 1.1;

/// How far a click zooms in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DefaultZoom {
    #[serde(rename = "50%")]
    Half,
    #[default]
    #[serde(rename = "100%")]
    Actual,
    #[serde(rename = "200%")]
    Double,
    #[serde(rename = "300%")]
    Triple,
    #[serde(rename = "400%")]
    Quadruple,
    /// The photo covers the whole space.
    Fill,
}

impl DefaultZoom {
    pub const ALL: [Self; 6] = [
        Self::Half,
        Self::Actual,
        Self::Double,
        Self::Triple,
        Self::Quadruple,
        Self::Fill,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Half => "50%",
            Self::Actual => "100%",
            Self::Double => "200%",
            Self::Triple => "300%",
            Self::Quadruple => "400%",
            Self::Fill => "Fill",
        }
    }
}

/// What the user has chosen to see. It says nothing about one photo or window,
/// so it can be kept for the next ones.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Zoom {
    /// Physical pixels for each pixel of the photo. `None` shows all of it.
    factor: Option<f32>,
    /// What is in the middle, as fractions of the width and the height.
    center: Vec2,
}

impl Zoom {
    pub const FIT: Self = Self {
        factor: None,
        center: Vec2::splat(0.5),
    };

    /// Whether all of the photo is asked for.
    pub fn is_fit(self) -> bool {
        self.factor.is_none()
    }

    /// `factor` physical pixels for each pixel of the photo, with `center` in the
    /// middle, as fractions of the width and the height.
    pub fn new(factor: f32, center: Vec2) -> Self {
        let factor = Some(factor);
        Self { factor, center }
    }
}

impl Default for Zoom {
    fn default() -> Self {
        Self::FIT
    }
}

/// A photo in its place on screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    size: Vec2,
    area: Rect,
    pixels_per_point: f32,
    /// As far as this photo and this window allow it.
    zoom: Zoom,
    fit: f32,
    rect: Rect,
    /// The corner of `rect` before it was rounded, so that the errors of many
    /// small steps do not add up.
    corner: Pos2,
}

impl View {
    /// `size` is that of the photo as shown, in its own pixels, and `area` the
    /// space for it.
    pub fn new(size: Vec2, area: Rect, pixels_per_point: f32, zoom: Zoom) -> Self {
        let size = size.max(Vec2::splat(1.0));
        let room = (area.size() * pixels_per_point).max(Vec2::splat(1.0));
        // A photo with fewer pixels than the screen is not enlarged by itself.
        let fit = (room / size).min_elem().min(1.0);
        let factor = zoom.factor.map(|factor| factor.min(GREATEST));
        let factor = factor.filter(|&factor| factor > fit * SAME);
        let whole = size * fit / pixels_per_point;
        let whole = Rect::from_center_size(area.center(), whole);
        let mut view = Self {
            size,
            area,
            pixels_per_point,
            zoom: Zoom::FIT,
            fit,
            rect: whole,
            corner: whole.min,
        };
        if let Some(factor) = factor {
            let scaled = size * factor / pixels_per_point;
            let corner = area.center() - zoom.center * scaled;
            // An edge comes in no further than it is with the whole photo shown.
            // So a point under the pointer can stay there from fit to the
            // greatest zoom and back.
            let corner = corner.clamp(whole.max - scaled, whole.min);
            view.zoom = Zoom {
                factor: Some(factor),
                center: (area.center() - corner) / scaled,
            };
            view.corner = corner;
            // Whole pixels, so that 100% is as sharp as the photo.
            let corner = corner.round_to_pixels(pixels_per_point);
            view.rect = Rect::from_min_size(corner, scaled);
        }
        view
    }

    fn with(&self, zoom: Zoom) -> Zoom {
        Self::new(self.size, self.area, self.pixels_per_point, zoom).zoom
    }

    /// The whole photo on screen. When zoomed in, it is larger than the space.
    pub fn rect(&self) -> Rect {
        self.rect
    }

    /// What the user has chosen, as far as it is possible.
    pub fn zoom(&self) -> Zoom {
        self.zoom
    }

    /// The part of the photo that is on screen, as fractions of its width and
    /// height.
    pub fn visible(&self) -> Rect {
        let on_screen = self.rect.intersect(self.area);
        let part = |at: Pos2| ((at - self.rect.min) / self.rect.size()).to_pos2();
        Rect::from_min_max(part(on_screen.min), part(on_screen.max))
    }

    /// What is in the middle of the space, as fractions too. Near an edge, that
    /// is not the middle of what is visible.
    pub fn center(&self) -> Vec2 {
        self.zoom.center
    }

    /// With `center` in the middle of the space, as far as the edges allow it.
    pub fn moved_to(&self, center: Vec2) -> Self {
        let zoom = Zoom {
            center,
            ..self.zoom
        };
        Self::new(self.size, self.area, self.pixels_per_point, zoom)
    }

    /// Whether `zoom` would show the same.
    pub fn is_at(&self, zoom: Zoom) -> bool {
        let other = Self::new(self.size, self.area, self.pixels_per_point, zoom);
        let is_as_large = self.factor() / other.factor() < SAME;
        is_as_large
            && other.factor() / self.factor() < SAME
            && (self.corner - other.corner).length() < 1.0
    }

    /// The size of the photo as shown, in its own pixels.
    pub fn size(&self) -> Vec2 {
        self.size
    }

    pub fn is_fit(&self) -> bool {
        self.zoom.factor.is_none()
    }

    /// Physical pixels for each pixel of the photo.
    pub fn factor(&self) -> f32 {
        self.zoom.factor.unwrap_or(self.fit)
    }

    /// The factor with the whole photo shown.
    pub fn fit(&self) -> f32 {
        self.fit
    }

    /// The space for the photo.
    pub fn area(&self) -> Rect {
        self.area
    }

    /// From a position in the photo as shown to one on screen.
    pub fn to_screen(&self, shown: Pos2) -> Pos2 {
        self.rect.min + shown.to_vec2() / self.size * self.rect.size()
    }

    /// From a position on screen to one in the photo as shown, which is outside
    /// of it if `screen` is.
    pub fn to_shown(&self, screen: Pos2) -> Pos2 {
        ((screen - self.rect.min) / self.rect.size() * self.size).to_pos2()
    }

    /// Zooms to `factor`. What is at `at` stays there.
    pub fn zoomed(&self, factor: f32, at: Pos2) -> Zoom {
        let at = self.rect.clamp(at);
        let before = self.size * self.factor() / self.pixels_per_point;
        let point = (at - self.corner) / before;
        let factor = factor.min(GREATEST);
        if factor <= self.fit * SAME {
            return Zoom::FIT;
        }
        let scaled = self.size * factor / self.pixels_per_point;
        self.with(Zoom {
            factor: Some(factor),
            center: point - (at - self.area.center()) / scaled,
        })
    }

    /// Zooms by `steps`, down if negative, to the next of the usual sizes. What
    /// is at `at` stays there.
    pub fn stepped(&self, steps: i32, at: Pos2) -> Zoom {
        let is_apart = |step: &f32| *step >= self.fit * APART;
        let mut factor = self.factor();
        for _ in 0..steps.unsigned_abs() {
            let mut sizes = STEPS.into_iter().filter(is_apart);
            factor = if steps > 0 {
                sizes.find(|&s| s > factor * SAME).unwrap_or(factor)
            } else {
                sizes.rfind(|&s| s < factor / SAME).unwrap_or(self.fit)
            };
        }
        self.zoomed(factor, at)
    }

    /// Moves the photo along with the pointer.
    pub fn panned(&self, by: Vec2) -> Zoom {
        let scaled = self.size * self.factor() / self.pixels_per_point;
        self.with(Zoom {
            center: self.zoom.center - by / scaled,
            ..self.zoom
        })
    }

    /// Between the whole photo and the default zoom, around `at`. `None` if that
    /// is no larger than the photo already is.
    pub fn toggled(&self, default: DefaultZoom, at: Pos2) -> Option<Zoom> {
        if !self.is_fit() {
            return Some(Zoom::FIT);
        }
        let factor = self.factor_of(default);
        Some(self.zoomed(factor, at)).filter(|zoom| *zoom != Zoom::FIT)
    }

    /// The default zoom with the focus in the middle: of several areas, the one
    /// nearest to the middle of them all. `None` if there is none, or if that is
    /// no larger than the whole photo.
    pub fn centered(&self, default: DefaultZoom, focus: &Focus) -> Option<Zoom> {
        let Focus::At(areas) = focus else {
            return None;
        };
        let centers = || areas.iter().map(|area| vec2(area.x, area.y));
        let middle = centers().fold(Vec2::ZERO, |sum, center| sum + center) / areas.len() as f32;
        let distance = |center: &Vec2| (*center - middle).length();
        let center = centers().min_by(|a, b| distance(a).total_cmp(&distance(b)))?;
        let factor = Some(self.factor_of(default));
        Some(self.with(Zoom { factor, center })).filter(|zoom| *zoom != Zoom::FIT)
    }

    fn factor_of(&self, default: DefaultZoom) -> f32 {
        let room = self.area.size() * self.pixels_per_point;
        match default {
            DefaultZoom::Half => 0.5,
            DefaultZoom::Actual => 1.0,
            DefaultZoom::Double => 2.0,
            DefaultZoom::Triple => 3.0,
            DefaultZoom::Quadruple => 4.0,
            DefaultZoom::Fill => (room / self.size).max_elem(),
        }
    }
}

/// How a photo is cropped and turned.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Framing {
    /// The size of the photo as stored.
    pub stored: (u32, u32),
    /// EXIF orientation, 1 to 8.
    pub orientation: u8,
    pub crop: Option<Crop>,
}

impl Framing {
    /// The size of the photo as shown.
    pub fn shown_size(&self) -> (u32, u32) {
        let geometry = Geometry {
            orientation: self.orientation,
            crop: self.crop,
        };
        output_size(self.stored, &geometry)
    }

    /// The corner of the crop, its size and its angle.
    fn frame(&self) -> (Vec2, Vec2, f32) {
        let stored = vec2(self.stored.0 as f32, self.stored.1 as f32);
        let whole = (Vec2::ZERO, stored, 0.0);
        let Some(crop) = self.crop else {
            return whole;
        };
        let at = |x: f32, y: f32| vec2(x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)) * stored;
        let (start, end) = (at(crop.left, crop.top), at(crop.right, crop.bottom));
        let angle = crop.angle.to_radians();
        // The two corners are opposite ones of a turned rectangle.
        let size = turn(end - start, -angle);
        let has_area = end.x > start.x && end.y > start.y && size.x > 0.0 && size.y > 0.0;
        if has_area {
            (start, size, angle)
        } else {
            whole
        }
    }

    /// From a position in the photo as stored to one in the photo as shown,
    /// which is outside of it if the point was cropped away.
    pub fn to_shown(&self, stored: Pos2) -> Pos2 {
        let (corner, size, angle) = self.frame();
        let at = turn(stored.to_vec2() - corner, -angle) / size;
        let (x, y) = (at.x, at.y);
        let (x, y) = match self.orientation {
            2 => (1.0 - x, y),
            3 => (1.0 - x, 1.0 - y),
            4 => (x, 1.0 - y),
            5 => (y, x),
            6 => (1.0 - y, x),
            7 => (1.0 - y, 1.0 - x),
            8 => (y, 1.0 - x),
            _ => (x, y),
        };
        let shown = self.shown_size();
        pos2(x * shown.0 as f32, y * shown.1 as f32)
    }

    /// From a position in the photo as shown to one in the photo as stored.
    pub fn to_stored(&self, shown: Pos2) -> Pos2 {
        let (corner, size, angle) = self.frame();
        let shown_size = self.shown_size();
        let x = shown.x / shown_size.0 as f32;
        let y = shown.y / shown_size.1 as f32;
        let (x, y) = match self.orientation {
            2 => (1.0 - x, y),
            3 => (1.0 - x, 1.0 - y),
            4 => (x, 1.0 - y),
            5 => (y, x),
            6 => (y, 1.0 - x),
            7 => (1.0 - y, 1.0 - x),
            8 => (1.0 - y, x),
            _ => (x, y),
        };
        (corner + turn(vec2(x, y) * size, angle)).to_pos2()
    }
}

/// Clockwise on screen, where y goes down.
fn turn(v: Vec2, angle: f32) -> Vec2 {
    let (sin, cos) = angle.sin_cos();
    vec2(v.x * cos - v.y * sin, v.x * sin + v.y * cos)
}

/// The size in full pixels of the photo that `image` is a smaller version of.
/// `is_current` says that it shows the photo as it is now. Then it may be a
/// little wider or higher, as cameras round the size of previews. An image from
/// before a change of the crop keeps its own shape rather than be stretched.
pub fn full_size(framing: Option<&Framing>, image: (u32, u32), is_current: bool) -> Vec2 {
    let image = vec2(image.0 as f32, image.1 as f32);
    let Some(framing) = framing else {
        return image;
    };
    let (width, height) = framing.shown_size();
    let size = vec2(width as f32, height as f32);
    // Should the orientation be wrong or missing, the other way may fit.
    let fitting = [size, size.yx()]
        .into_iter()
        .find(|&s| is_same_shape(s, image, is_current));
    fitting.unwrap_or_else(|| image * (size.max_elem() / image.max_elem()).max(1.0))
}

/// Whether an image of size `image` can be one of `size`, scaled and rounded.
fn is_same_shape(size: Vec2, image: Vec2, is_current: bool) -> bool {
    /// A little more than the decoder accepts.
    const PREVIEW: f32 = 0.025;
    let scaled = size * (image.max_elem() / size.max_elem());
    let allowed = if is_current {
        (image.max_elem() * PREVIEW).max(1.0)
    } else {
        1.0
    };
    (scaled - image).abs().max_elem() <= allowed
}

#[cfg(test)]
mod tests {
    use culler_develop::apply_geometry;
    use culler_image::PixelBuf;

    use super::*;

    const AREA: Rect = Rect {
        min: pos2(100.0, 50.0),
        max: pos2(1100.0, 750.0),
    };
    const LANDSCAPE: Vec2 = vec2(6000.0, 4000.0);
    const PORTRAIT: Vec2 = vec2(4000.0, 6000.0);

    fn fit(size: Vec2) -> View {
        View::new(size, AREA, 2.0, Zoom::FIT)
    }

    fn view(size: Vec2, zoom: Zoom) -> View {
        View::new(size, AREA, 2.0, zoom)
    }

    #[test]
    fn the_whole_photo_fits_and_small_ones_are_not_enlarged() {
        let landscape = fit(LANDSCAPE);
        assert!(landscape.is_fit());
        assert_eq!(landscape.factor(), 2000.0 / 6000.0);
        assert_eq!(landscape.rect().width(), 1000.0);
        assert_eq!(landscape.rect().center(), AREA.center());
        assert_eq!(fit(PORTRAIT).rect().height(), 700.0);
        let small = fit(vec2(300.0, 200.0));
        assert_eq!(small.factor(), 1.0);
        assert_eq!(small.rect().size(), vec2(150.0, 100.0));
    }

    #[test]
    fn a_hundred_percent_is_one_pixel_for_each_on_screen() {
        let zoom = fit(LANDSCAPE).toggled(DefaultZoom::Actual, AREA.center());
        let view = view(LANDSCAPE, zoom.unwrap());
        assert_eq!(view.factor(), 1.0);
        assert_eq!(view.rect().size() * 2.0, LANDSCAPE);
        let corner = view.rect().min * 2.0;
        assert_eq!(corner, corner.round());
    }

    #[test]
    fn the_clicked_point_stays_even_at_the_edges() {
        for size in [LANDSCAPE, PORTRAIT] {
            let start = fit(size);
            let rect = start.rect();
            for at in [
                rect.min,
                rect.max,
                rect.center(),
                rect.lerp_inside(vec2(0.2, 0.9)),
            ] {
                for default in DefaultZoom::ALL {
                    let point = start.to_shown(at);
                    let zoom = start.toggled(default, at).unwrap();
                    let moved = view(size, zoom).to_screen(point) - at;
                    assert!(
                        moved.length() < 0.6,
                        "{size:?} {at:?} {default:?}: {moved:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn default_zooms_and_back() {
        for (default, factor) in [
            (DefaultZoom::Half, 0.5),
            (DefaultZoom::Double, 2.0),
            (DefaultZoom::Triple, 3.0),
            (DefaultZoom::Quadruple, 4.0),
            (DefaultZoom::Fill, 1400.0 / 4000.0),
        ] {
            let zoom = fit(LANDSCAPE).toggled(default, AREA.center()).unwrap();
            let zoomed = view(LANDSCAPE, zoom);
            assert!((zoomed.factor() - factor).abs() < 1e-5, "{default:?}");
            assert_eq!(zoomed.toggled(default, AREA.center()), Some(Zoom::FIT));
        }
        // Nothing to zoom to.
        let small = fit(vec2(300.0, 200.0));
        assert_eq!(small.toggled(DefaultZoom::Actual, AREA.center()), None);
        assert!(small.toggled(DefaultZoom::Double, AREA.center()).is_some());
    }

    #[test]
    fn zooming_step_by_step_stays_in_its_limits_and_around_the_pointer() {
        let at = pos2(300.0, 600.0);
        let mut current = fit(LANDSCAPE);
        let point = current.to_shown(at);
        for _ in 0..100 {
            current = view(LANDSCAPE, current.zoomed(current.factor() * 1.05, at));
            assert!((current.to_screen(point) - at).length() < 1.5);
        }
        assert_eq!(current.factor(), GREATEST);
        for _ in 0..100 {
            current = view(LANDSCAPE, current.zoomed(current.factor() / 1.05, at));
        }
        assert_eq!(current, fit(LANDSCAPE));
    }

    #[test]
    fn panning_follows_the_pointer_and_stops_at_the_edges() {
        let zoom = fit(LANDSCAPE).toggled(DefaultZoom::Actual, AREA.center());
        let start = view(LANDSCAPE, zoom.unwrap());
        let moved = view(LANDSCAPE, start.panned(vec2(-120.0, 80.0)));
        assert_eq!(moved.rect().min - start.rect().min, vec2(-120.0, 80.0));
        let mut slow = start;
        for _ in 0..100 {
            slow = view(LANDSCAPE, slow.panned(vec2(0.1, 0.0)));
        }
        let far = slow.rect().left() - start.rect().left();
        assert!((far - 10.0).abs() < 0.6, "small steps add up: {far}");
        let end = view(LANDSCAPE, start.panned(vec2(9e4, 9e4)));
        let far = end.rect().min - fit(LANDSCAPE).rect().min;
        assert!(far.length() < 0.5, "{far:?}");
        // Turning around takes effect at once.
        let back = view(LANDSCAPE, end.panned(vec2(-10.0, 0.0)));
        assert_eq!(back.rect().left(), end.rect().left() - 10.0);
    }

    #[test]
    fn a_kept_zoom_shows_the_same_part_of_the_next_photo() {
        let start = fit(LANDSCAPE);
        let at = start.to_screen(pos2(4000.0, 1500.0));
        let zoom = start.toggled(DefaultZoom::Actual, at).unwrap();
        let first = view(LANDSCAPE, zoom);
        let middle = first.to_shown(AREA.center()).to_vec2() / LANDSCAPE;
        let second = view(PORTRAIT, zoom);
        assert_eq!(second.factor(), 1.0);
        let other = second.to_shown(AREA.center()).to_vec2() / PORTRAIT;
        assert!((middle - other).length() < 1e-3, "{middle:?} {other:?}");
    }

    #[test]
    fn screen_and_photo_go_both_ways() {
        let zoom = fit(LANDSCAPE).toggled(DefaultZoom::Double, pos2(333.0, 444.0));
        for view in [fit(LANDSCAPE), view(LANDSCAPE, zoom.unwrap())] {
            let point = pos2(1234.0, 3210.0);
            let back = view.to_shown(view.to_screen(point));
            assert!((back - point).length() < 0.01, "{back:?}");
        }
    }

    const CROP: Crop = Crop {
        left: 0.2,
        top: 0.1,
        right: 0.9,
        bottom: 0.8,
        angle: 7.0,
    };

    /// A white square on black, drawn by the code that makes the images, is
    /// where `Framing` says.
    #[test]
    fn stored_points_are_where_the_images_have_them() {
        let (width, height) = (300_u32, 200_u32);
        let mark = pos2(150.0, 80.0);
        let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        let is_marked = |x: u32, y: u32| {
            let far = (pos2(x as f32 + 0.5, y as f32 + 0.5) - mark).abs();
            far.max_elem() < 4.0
        };
        let source = PixelBuf {
            width,
            height,
            rgb: pixels
                .flat_map(|(x, y)| [if is_marked(x, y) { 255 } else { 0 }; 3])
                .collect(),
        };
        for crop in [None, Some(CROP)] {
            for orientation in 1..=8 {
                let geometry = Geometry { orientation, crop };
                let framing = Framing {
                    stored: (width, height),
                    orientation,
                    crop,
                };
                let image = apply_geometry(&source, &geometry, None);
                assert_eq!(framing.shown_size(), (image.width, image.height));
                let (mut sum, mut weight) = (Vec2::ZERO, 0.0);
                for (i, pixel) in image.rgb.as_chunks::<3>().0.iter().enumerate() {
                    let (x, y) = (i as u32 % image.width, i as u32 / image.width);
                    let light = f32::from(pixel[0]);
                    sum += light * vec2(x as f32 + 0.5, y as f32 + 0.5);
                    weight += light;
                }
                let found = (sum / weight).to_pos2();
                let expected = framing.to_shown(mark);
                let far = (found - expected).length();
                assert!(far < 0.7, "{orientation} {crop:?}: {found:?} {expected:?}");
                let back = framing.to_stored(expected);
                assert!((back - mark).length() < 0.01, "{back:?}");
            }
        }
    }

    /// The zooms that single steps lead to from `start`, until nothing changes.
    fn way(size: Vec2, start: Zoom, step: i32) -> Vec<f32> {
        let area = Rect::from_min_size(pos2(10.0, 20.0), vec2(600.0, 400.0));
        let mut view = View::new(size, area, 1.0, start);
        let at = view.rect().lerp_inside(vec2(0.3, 0.4));
        let point = view.to_shown(at);
        let mut way = Vec::new();
        loop {
            let next = View::new(size, area, 1.0, view.stepped(step, at));
            if next.factor() == view.factor() {
                return way;
            }
            // On the way back, the edges may come in from where a step up began.
            let moved = next.to_screen(point) - at;
            let is_still = step < 0 || moved.length() < 1.5;
            assert!(is_still, "{moved:?} at {}", next.factor());
            view = next;
            way.push(view.factor());
        }
    }

    #[test]
    fn steps_go_through_the_usual_sizes_and_back() {
        let usual = [0.5, 1.0, 1.5, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
        // Shown whole at 10%.
        let size = vec2(6000.0, 4000.0);
        assert_eq!(way(size, Zoom::FIT, 1), usual);
        let greatest = Zoom {
            factor: Some(8.0),
            ..Zoom::FIT
        };
        let mut back = usual;
        back.reverse();
        assert_eq!(way(size, greatest, -1)[..9], back[1..]);
        assert_eq!(way(size, greatest, -1)[9..], [0.1]);
        assert!(way(size, Zoom::FIT, -1).is_empty());
        assert_eq!(way(size, Zoom::FIT, 3), [1.5, 4.0, 7.0, 8.0]);
    }

    #[test]
    fn steps_from_between_lead_to_the_nearest_usual_size() {
        let size = vec2(6000.0, 4000.0);
        let between = |factor| Zoom {
            factor: Some(factor),
            ..Zoom::FIT
        };
        assert_eq!(way(size, between(0.7), 1)[..2], [1.0, 1.5]);
        assert_eq!(way(size, between(0.7), -1), [0.5, 0.1]);
        assert_eq!(way(size, between(0.2), -1), [0.1]);
        assert_eq!(way(size, between(2.0004), 1)[0], 3.0, "that was 200%");
    }

    #[test]
    fn steps_that_hardly_differ_from_the_whole_photo_are_left_out() {
        // The photo fits at 49%, 46%, 45%, 50% and 51%.
        for (width, first) in [
            (1224.0, 1.0),
            (1304.0, 1.0),
            (1334.0, 0.5),
            (1200.0, 1.0),
            (1176.0, 1.0),
        ] {
            let size = vec2(width, width / 1.5);
            assert_eq!(way(size, Zoom::FIT, 1)[0], first, "{width}");
            let start = Zoom {
                factor: Some(1.5),
                ..Zoom::FIT
            };
            let down = way(size, start, -1);
            assert_eq!(down.len(), if first == 0.5 { 3 } else { 2 }, "{width}");
        }
        // A small photo is shown at 100%.
        assert_eq!(way(vec2(60.0, 40.0), Zoom::FIT, 1)[..2], [1.5, 2.0]);
    }

    #[test]
    fn a_preview_of_almost_the_same_shape_stands_for_the_whole_photo() {
        let framing = Framing {
            stored: (6000, 4000),
            orientation: 1,
            crop: None,
        };
        let size = |image, is_current| full_size(Some(&framing), image, is_current);
        assert_eq!(size((1616, 1080), true), LANDSCAPE);
        assert_eq!(size((1080, 1616), true), PORTRAIT);
        // From before a crop, it would be stretched.
        assert_ne!(size((1616, 1080), false), LANDSCAPE);
        assert_eq!(size((500, 500), true), vec2(6000.0, 6000.0));
    }

    #[test]
    fn a_smaller_image_tells_the_way_up_and_keeps_its_shape() {
        let framing = Framing {
            stored: (6000, 4000),
            orientation: 1,
            crop: None,
        };
        let size = |image| full_size(Some(&framing), image, false);
        assert_eq!(size((512, 341)), LANDSCAPE);
        // The file says nothing about being upright.
        assert_eq!(size((341, 512)), PORTRAIT);
        // Made before a crop that is new.
        assert_eq!(size((500, 500)), vec2(6000.0, 6000.0));
        assert_eq!(full_size(None, (60, 40), true), vec2(60.0, 40.0));
    }

    #[test]
    fn the_focus_is_put_in_the_middle() {
        let area = |x: f32, y: f32| culler_image::FocusArea {
            x,
            y,
            width: 0.1,
            height: 0.1,
        };
        let centered = |size: Vec2, focus: Focus| {
            let zoom = fit(size).centered(DefaultZoom::Actual, &focus)?;
            let view = view(size, zoom);
            Some(view.rect().min + vec2(0.3, 0.6) * view.rect().size())
        };
        let one = Focus::At(vec![area(0.3, 0.6)]);
        let near = |at: Pos2| (at - AREA.center()).length() < 1.0;
        assert!(near(centered(LANDSCAPE, one.clone()).unwrap()));
        // Of several, one of them and not the empty space between.
        let several = Focus::At(vec![area(0.1, 0.6), area(0.3, 0.6), area(0.7, 0.6)]);
        assert!(near(centered(LANDSCAPE, several).unwrap()));
        assert_eq!(centered(vec2(300.0, 200.0), one), None);
        for none in [Focus::Unread, Focus::NotRecorded, Focus::CroppedAway] {
            assert_eq!(centered(LANDSCAPE, none), None);
        }
    }

    #[test]
    fn the_visible_part_is_what_is_on_screen() {
        let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        assert_eq!(fit(LANDSCAPE).visible(), all);
        let actual = view(LANDSCAPE, zoom_at(1.0, 0.5, 0.5)).visible();
        assert_near(actual.size(), vec2(2000.0 / 6000.0, 1400.0 / 4000.0));
        assert_near(actual.center().to_vec2(), vec2(0.5, 0.5));
        // As much as there is, if one side fits.
        let filled = view(PORTRAIT, zoom_at(0.5, 0.5, 0.3)).visible();
        assert_near(filled.size(), vec2(1.0, 1400.0 / 3000.0));
        // Nothing beyond the edge.
        let corner = view(LANDSCAPE, zoom_at(4.0, 0.0, 1.0)).visible();
        assert_near(corner.left_bottom().to_vec2(), vec2(0.0, 1.0));
    }

    #[test]
    fn moving_the_center_stops_at_the_edges() {
        let middle = view(LANDSCAPE, zoom_at(1.0, 0.5, 0.5));
        let moved = middle.moved_to(vec2(0.4, 0.6));
        assert_eq!(moved.factor(), 1.0);
        assert_near(moved.center(), vec2(0.4, 0.6));
        let edge = middle.moved_to(vec2(-3.0, 0.5)).visible();
        assert_eq!(edge.left(), 0.0);
        assert_eq!(fit(LANDSCAPE).moved_to(vec2(0.1, 0.1)), fit(LANDSCAPE));
    }

    fn zoom_at(factor: f32, x: f32, y: f32) -> Zoom {
        Zoom {
            factor: Some(factor),
            center: vec2(x, y),
        }
    }

    fn assert_near(a: Vec2, b: Vec2) {
        assert!((a - b).length() < 1e-3, "{a:?} {b:?}");
    }
}
