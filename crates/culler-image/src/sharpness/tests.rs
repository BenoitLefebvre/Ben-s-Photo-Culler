use super::Sharpness::{Blurred, NotSure, Sharp};
use super::*;

/// The two kinds of pictures in the files of cameras.
const SMALL: (usize, usize) = (1620, 420);
const LARGE: (usize, usize) = (4096, 900);
const CENTER: [FocusArea; 1] = [at(0.5, 0.5)];

const fn at(x: f32, y: f32) -> FocusArea {
    FocusArea {
        x,
        y,
        width: 0.0,
        height: 0.0,
    }
}

/// The part of a Gaussian that is below `x`.
fn below(x: f32, sigma: f32) -> f32 {
    let z = x.abs() / (sigma * 2f32.sqrt());
    let sum = 1.0 + z * (0.278393 + z * (0.230389 + z * (0.000972 + z * 0.078108)));
    let half = 0.5 / sum.powi(4);
    if x > 0.0 { 1.0 - half } else { half }
}

#[derive(Clone)]
struct Canvas {
    width: usize,
    height: usize,
    light: Vec<f32>,
}

impl Canvas {
    /// Light discs on a dark ground: edges in every direction.
    fn discs(size: (usize, usize)) -> Self {
        // The width of an edge between two pixels.
        Self::soft_discs(size, 0.29)
    }

    /// The same as if blurred with a Gaussian, but at once.
    fn soft_discs((width, height): (usize, usize), sigma: f32) -> Self {
        let every = if width > 2048 { 64.0 } else { 36.0 };
        let mut canvas = Self::plain((width, height), 0.0);
        for (place, light) in canvas.light.iter_mut().enumerate() {
            let from_center = |at: usize| (at as f32 % every) - every / 2.0;
            let distance = from_center(place % width).hypot(from_center(place / width));
            *light = 60.0 + 130.0 * below(every / 3.0 - distance, sigma);
        }
        canvas
    }

    /// A single light disc in the middle, which has few edges in each direction.
    fn soft_disc((width, height): (usize, usize), sigma: f32) -> Self {
        let radius = if width > 2048 { 72.0 } else { 30.0 };
        let mut canvas = Self::plain((width, height), 0.0);
        for (place, light) in canvas.light.iter_mut().enumerate() {
            let across = (place % width) as f32 - width as f32 / 2.0;
            let down = (place / width) as f32 - height as f32 / 2.0;
            *light = 60.0 + 130.0 * below(radius - across.hypot(down), sigma);
        }
        canvas
    }

    fn plain((width, height): (usize, usize), light: f32) -> Self {
        Self {
            width,
            height,
            light: vec![light; width * height],
        }
    }

    fn columns(&self) -> Self {
        let turned =
            |place: usize| self.light[place % self.height * self.width + place / self.height];
        Self {
            width: self.height,
            height: self.width,
            light: (0..self.light.len()).map(turned).collect(),
        }
    }

    /// Each pixel is the mean of those up to `reach` from it in its row.
    fn along_rows(&self, reach: usize) -> Self {
        let mut blurred = self.clone();
        for (from, to) in self
            .light
            .chunks(self.width)
            .zip(blurred.light.chunks_mut(self.width))
        {
            let mut sums = vec![0.0f64];
            for light in from {
                sums.push(sums[sums.len() - 1] + f64::from(*light));
            }
            for (x, light) in to.iter_mut().enumerate() {
                let (start, end) = (x.saturating_sub(reach), (x + reach + 1).min(self.width));
                *light = ((sums[end] - sums[start]) / (end - start) as f64) as f32;
            }
        }
        blurred
    }

    /// As a lens does it: a point becomes a disc.
    fn defocused(&self, radius: usize) -> Self {
        let mut sum = Self::plain((self.width, self.height), 0.0);
        let reach = radius as isize;
        let mut weights = 0.0;
        for dy in -reach..=reach {
            let half = ((reach * reach - dy * dy) as f32).sqrt() as usize;
            let weight = (2 * half + 1) as f32;
            weights += weight;
            let rows = self.along_rows(half);
            for y in 0..self.height {
                let from = (y as isize + dy).clamp(0, self.height as isize - 1) as usize;
                for x in 0..self.width {
                    sum.light[y * self.width + x] += weight * rows.light[from * self.width + x];
                }
            }
        }
        sum.light.iter_mut().for_each(|light| *light /= weights);
        sum
    }

    /// The same every time.
    fn with_noise(mut self, strength: f32) -> Self {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        for light in &mut self.light {
            let mut sum = 0.0;
            for _ in 0..4 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                sum += (state >> 40) as f32 / (1u64 << 24) as f32 - 0.5;
            }
            *light += sum * strength * 3f32.sqrt();
        }
        self
    }

    /// `self`, with `other` within `reach` of the place in the middle of the
    /// height and at `x` of the width.
    fn with(mut self, other: &Self, x: f32, reach: f32) -> Self {
        let center = (x * self.width as f32, self.height as f32 / 2.0);
        for (place, light) in self.light.iter_mut().enumerate() {
            let at = ((place % self.width) as f32, (place / self.width) as f32);
            if (at.0 - center.0).hypot(at.1 - center.1) < reach {
                *light = other.light[place];
            }
        }
        self
    }

    fn contrast(mut self, part: f32) -> Self {
        let change = |light: &mut f32| *light = 125.0 + (*light - 125.0) * part;
        self.light.iter_mut().for_each(change);
        self
    }

    fn picture(&self) -> GrayPicture {
        GrayPicture {
            width: self.width as u32,
            height: self.height as u32,
            gray: self.light.iter().map(|light| light.round() as u8).collect(),
        }
    }

    fn at(&self, points: &[FocusArea]) -> Sharpness {
        sharpness(&self.picture(), points)
    }
}

#[test]
fn edges_have_the_width_that_they_were_given() {
    for size in [SMALL, LARGE] {
        let scale = 4096.0 / size.0 as f32;
        for sigma in [1.0, 1.5, 2.0, 3.0] {
            let picture = Canvas::soft_discs(size, sigma).picture();
            let found = edge_width(&picture, &CENTER).unwrap();
            let width = (found.all + found.widest.unwrap()) / 2.0;
            // Measuring over two pixels adds to it.
            let expected = (sigma * sigma + 1.0 / 3.0).sqrt() * scale;
            let ratio = width / expected;
            assert!((0.93..1.03).contains(&ratio), "{size:?} {sigma}: {ratio}");
        }
    }
}

#[test]
fn blur_of_every_kind_is_found() {
    for size in [SMALL, LARGE] {
        let sharp = Canvas::discs(size);
        assert_eq!(sharp.at(&CENTER), Sharp, "{size:?}");
        assert_eq!(
            Canvas::soft_discs(size, 3.0).at(&CENTER),
            Blurred,
            "{size:?}"
        );
        assert_eq!(sharp.defocused(5).at(&CENTER), Blurred, "{size:?}");
        // Edges along the motion stay sharp, so only one direction tells.
        assert_eq!(sharp.along_rows(5).at(&CENTER), Blurred, "{size:?}");
        let upright = sharp.columns().along_rows(5).columns();
        assert_eq!(upright.at(&CENTER), Blurred, "{size:?}");
    }
}

#[test]
fn slight_blur_is_not_sure() {
    assert_eq!(Canvas::soft_discs(SMALL, 0.85).at(&CENTER), NotSure);
    assert_eq!(Canvas::soft_discs(LARGE, 1.5).at(&CENTER), NotSure);
}

#[test]
fn only_what_is_at_the_focus_point_counts() {
    for size in [SMALL, LARGE] {
        let sharp = Canvas::discs(size);
        let soft = Canvas::soft_discs(size, 4.0);
        let reach = size.0 as f32 * 0.12;
        let sharp_subject = soft.clone().with(&sharp, 0.3, reach);
        let soft_subject = sharp.with(&soft, 0.3, reach);
        assert_eq!(sharp_subject.at(&[at(0.3, 0.5)]), Sharp, "{size:?}");
        assert_eq!(sharp_subject.at(&[at(0.8, 0.5)]), Blurred, "{size:?}");
        assert_eq!(soft_subject.at(&[at(0.3, 0.5)]), Blurred, "{size:?}");
        assert_eq!(soft_subject.at(&[at(0.8, 0.5)]), Sharp, "{size:?}");
    }
}

#[test]
fn several_areas_count_as_the_one_in_the_middle() {
    let sharp = Canvas::discs(SMALL);
    let picture = Canvas::soft_discs(SMALL, 4.0).with(&sharp, 0.3, 200.0);
    let areas = [at(0.95, 0.1), at(0.3, 0.5), at(0.28, 0.9)];
    assert_eq!(picture.at(&areas), Sharp);
}

#[test]
fn between_two_groups_of_areas_nothing_is_looked_at() {
    for size in [SMALL, LARGE] {
        let sharp = Canvas::discs(size);
        let reach = size.0 as f32 * 0.12;
        let picture = Canvas::soft_discs(size, 4.0)
            .with(&sharp, 0.25, reach)
            .with(&sharp, 0.75, reach);
        assert_eq!(picture.at(&CENTER), Blurred, "{size:?}: the ground");
        let mut areas = [0.24, 0.25, 0.26, 0.74, 0.75, 0.76].map(|x| at(x, 0.5));
        assert_eq!(picture.at(&areas), Sharp, "{size:?}");
        areas.reverse();
        assert_eq!(picture.at(&areas), Sharp, "{size:?}");
        assert_eq!(picture.at(&[areas[0], areas[5]]), Sharp, "{size:?}");
    }
}

/// The blur that makes edges as wide as this, in pixels of the reference.
fn blur_for(width: f32, size: (usize, usize)) -> f32 {
    let width = width * size.0 as f32 / 4096.0;
    (width * width - 1.0 / 3.0).max(0.08).sqrt()
}

#[test]
fn with_too_few_edges_in_each_direction_it_is_not_sharp_by_half() {
    for (size, sharp, blurred) in [(SMALL, 1.9, 2.65), (LARGE, 1.3, 1.9)] {
        for (width, expected) in [
            (sharp * 0.85, Sharp),
            // Half of these is within the limit for sharp ones.
            (sharp * 1.15, NotSure),
            (sharp * 1.85, NotSure),
            // That was never called blurred, so it still is not.
            (blurred * 1.85, NotSure),
            (blurred * 2.2, Blurred),
        ] {
            let picture = Canvas::soft_disc(size, blur_for(width, size)).picture();
            let found = edge_width(&picture, &CENTER).unwrap();
            assert_eq!(found.widest, None, "{size:?} {width}");
            let ratio = found.all / width;
            assert!((0.9..1.1).contains(&ratio), "{size:?} {width}: {ratio}");
            assert_eq!(sharpness(&picture, &CENTER), expected, "{size:?} {width}");
        }
    }
}

#[test]
fn a_picture_a_little_larger_than_the_small_ones_is_not_called_blurred_sooner() {
    let at = |long_edge, width| {
        let size = (long_edge, 600);
        Canvas::soft_discs(size, blur_for(width, size)).at(&CENTER)
    };
    assert_eq!(at(2400, 2.2), NotSure);
    assert_eq!(at(3000, 2.2), NotSure);
    assert_eq!(at(3001, 2.2), Blurred);
    assert_eq!(at(2400, 3.0), Blurred);
    assert_eq!(at(2400, 1.0), Sharp);
}

#[test]
fn a_picture_of_another_shape_than_the_photo_is_not_sure() {
    let picture = Canvas::discs((1620, 1080)).picture();
    let judged = |dimensions| of_picture(&picture, dimensions, &CENTER);
    assert_eq!(judged((8192, 5464)), Sharp);
    assert_eq!(judged((1620, 1080)), Sharp);
    // Black bars or a crop: the focus point is elsewhere in it.
    assert_eq!(judged((8192, 6144)), NotSure);
    assert_eq!(judged((8192, 4608)), NotSure);
    assert_eq!(judged((5464, 8192)), NotSure);
    assert_eq!(judged((0, 0)), NotSure);
}

#[test]
fn low_contrast_is_no_blur() {
    for size in [SMALL, LARGE] {
        let sharp = Canvas::discs(size);
        assert_eq!(sharp.clone().contrast(0.35).at(&CENTER), Sharp, "{size:?}");
        let soft = Canvas::soft_discs(size, 3.0).contrast(0.6);
        assert_eq!(soft.at(&CENTER), Blurred, "{size:?}");
    }
}

#[test]
fn without_edges_or_a_focus_point_it_is_not_sure() {
    for size in [SMALL, LARGE] {
        let plain = Canvas::plain(size, 120.0);
        assert_eq!(plain.at(&CENTER), NotSure, "{size:?}");
        assert_eq!(plain.with_noise(4.0).at(&CENTER), NotSure, "{size:?}");
        assert_eq!(Canvas::discs(size).at(&[]), NotSure, "{size:?}");
    }
}

#[test]
fn a_blurred_photo_with_noise_is_not_sharp() {
    for size in [SMALL, LARGE] {
        let soft = Canvas::discs(size).defocused(6).with_noise(4.0);
        assert_eq!(soft.at(&CENTER), Blurred, "{size:?}");
    }
}

#[test]
fn a_focus_point_at_the_border_counts() {
    for size in [SMALL, LARGE] {
        let sharp = Canvas::discs(size);
        let soft = Canvas::soft_discs(size, 4.0);
        for point in [at(0.0, 0.0), at(1.0, 1.0), at(0.0, 0.5), at(1.0, 0.0)] {
            assert_eq!(sharp.at(&[point]), Sharp, "{size:?} {point:?}");
            assert_eq!(soft.at(&[point]), Blurred, "{size:?} {point:?}");
        }
    }
}

#[test]
fn a_large_picture_without_fine_detail_is_looked_at_smaller() {
    // Too soft for the first look, which sees no gradients above its limit.
    let soft = Canvas::soft_discs(LARGE, 9.0).contrast(0.3);
    assert_eq!(soft.at(&CENTER), Blurred);
}

#[test]
fn strange_pictures_do_no_harm() {
    // Smaller than what the limits are known for.
    assert_eq!(Canvas::discs((1200, 400)).at(&CENTER), NotSure);
    for size in [(0, 0), (1, 1), (4096, 1), (1, 4096), (4096, 5)] {
        assert_eq!(Canvas::plain(size, 9.0).at(&CENTER), NotSure, "{size:?}");
    }
    let sharp = Canvas::discs(SMALL);
    sharp.at(&[at(f32::NAN, 7.0)]);
    sharp.at(&[at(-3.0, f32::INFINITY)]);
}

#[test]
fn an_upright_picture_is_measured_like_one_on_its_side() {
    let sharp = Canvas::discs(SMALL);
    assert_eq!(sharp.columns().at(&CENTER), Sharp);
    assert_eq!(
        Canvas::soft_discs(SMALL, 3.0).columns().at(&CENTER),
        Blurred
    );
}
