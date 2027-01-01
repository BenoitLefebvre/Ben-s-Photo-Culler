//! Two to four photos side by side: where each goes, and one zoom for them all.
//! Nothing here draws.

use std::cmp::Reverse;

use eframe::egui::{Rect, Vec2, pos2, vec2};

use crate::zoom::{View, Zoom};

/// How many photos can be compared.
pub const COUNTS: std::ops::RangeInclusive<usize> = 2..=4;
/// Sizes that differ by less are the same.
const SAME: f32 = 1.001;
/// Between two photos.
const GAP: f32 = 6.0;
/// The line with the name below each.
pub const CAPTION: f32 = 24.0;
/// The frame around each, which marks the focused one.
pub const FRAME: f32 = 3.0;

/// The part of a place that is for the photo itself.
pub fn image_area(place: Rect) -> Rect {
    let inside = place.shrink(FRAME.min(place.size().min_elem() / 2.0));
    let bottom = (inside.bottom() - CAPTION).max(inside.top());
    Rect::from_min_max(inside.min, pos2(inside.right(), bottom))
}

/// Which photos of these `sizes` get all of their pixels: as many as there is
/// memory for, the focused one first, and that one always. `room` is what may be
/// held of images, and `most` what they may take together with the work of decoding
/// one of them, which is `each` byte for each of its pixels.
pub fn sharp(
    sizes: &[Vec2],
    focused: Option<usize>,
    room: f32,
    (most, each): (f32, f32),
) -> Vec<bool> {
    let pixels = |size: Vec2| size.x * size.y;
    let mut order: Vec<_> = (0..sizes.len()).collect();
    order.sort_by_key(|&at| Some(at) != focused);
    let mut is_sharp = vec![false; sizes.len()];
    let (mut held, mut largest) = (0.0, 0.0_f32);
    for at in order {
        held += pixels(sizes[at]) * 3.0;
        largest = largest.max(pixels(sizes[at]));
        // The largest may be the last to be decoded.
        let with_work = held + largest * (each - 3.0);
        is_sharp[at] = (held <= room && with_work <= most) || Some(at) == focused;
    }
    is_sharp
}

/// A place in `area` for each photo, in the order of `shapes`, their sizes. Of
/// all ways to put them in rows or in columns, it is the one that shows the
/// smallest photo largest. If several do, it is the one with the least difference
/// between the photos, as they are easier to compare at one size.
pub fn arrange(area: Rect, shapes: &[Vec2]) -> Vec<Rect> {
    let area = Rect::from_min_size(area.min, area.size().max(Vec2::ZERO));
    let mut best: Option<(f32, f32, Vec<Rect>)> = None;
    for lines in divisions(shapes.len()) {
        for are_rows in [true, false] {
            for is_even in [true, false] {
                let places = lay_out(area, shapes, &lines, are_rows, is_even);
                let shown = |(place, shape): (&Rect, &Vec2)| {
                    let room = image_area(*place).size();
                    let scale = (room / shape.max(Vec2::splat(1.0))).min_elem();
                    shape.x * shape.y * scale * scale
                };
                let sizes = || places.iter().zip(shapes).map(shown);
                let smallest = sizes().fold(f32::INFINITY, f32::min);
                let largest = sizes().fold(0.0, f32::max);
                let is_better = best.as_ref().is_none_or(|(least, most, _)| {
                    let is_as_good = smallest > least / SAME;
                    smallest > least * SAME || (is_as_good && largest < most / SAME)
                });
                if is_better {
                    best = Some((smallest, largest, places));
                }
            }
        }
    }
    best.map_or(Vec::new(), |(_, _, places)| places)
}

/// All ways to divide `count` photos into lines, each as the numbers of photos.
/// The most regular ones come first, with a shorter line at the end.
fn divisions(count: usize) -> Vec<Vec<usize>> {
    fn add(left: usize, line: &mut Vec<usize>, all: &mut Vec<Vec<usize>>) {
        if left == 0 {
            all.push(line.clone());
        }
        for next in 1..=left {
            line.push(next);
            add(left - next, line, all);
            line.pop();
        }
    }
    let mut all = Vec::new();
    add(count, &mut Vec::new(), &mut all);
    let empty = |lines: &[usize]| {
        lines
            .iter()
            .max()
            .map_or(0, |most| most * lines.len() - count)
    };
    all.sort_by_key(|lines| (empty(lines), Reverse(lines.clone())));
    all
}

/// The photos in lines, which are rows or columns of equal thickness. Either all
/// places are equal, so that a shorter line has an empty end, or those in one line
/// parts that let all of them be equally large.
fn lay_out(
    area: Rect,
    shapes: &[Vec2],
    lines: &[usize],
    are_rows: bool,
    is_even: bool,
) -> Vec<Rect> {
    let place = |along: (f32, f32), across: (f32, f32)| {
        let (start, size) = match are_rows {
            true => (vec2(along.0, across.0), vec2(along.1, across.1)),
            false => (vec2(across.0, along.0), vec2(across.1, along.1)),
        };
        Rect::from_min_size(area.min + start, size)
    };
    let (length, depth) = match are_rows {
        true => (area.width(), area.height()),
        false => (area.height(), area.width()),
    };
    let longest = lines.iter().copied().max().unwrap_or(0);
    let mut places = Vec::new();
    let mut rest = shapes;
    for (across, &count) in parts(depth, &vec![1.0; lines.len()]).zip(lines) {
        let (line, after) = rest.split_at(count);
        rest = after;
        let weights = match is_even {
            true => vec![1.0; longest],
            false => (line.iter())
                .map(|shape| match are_rows {
                    true => (shape.x / shape.y.max(1.0)).sqrt(),
                    false => (shape.y / shape.x.max(1.0)).sqrt(),
                })
                .collect(),
        };
        let line = parts(length, &weights).take(count);
        places.extend(line.map(|along| place(along, across)));
    }
    places
}

/// Divides `length` in proportion to `weights`, with gaps between. Each part is
/// its start and its length.
fn parts(length: f32, weights: &[f32]) -> impl Iterator<Item = (f32, f32)> {
    let gaps = GAP * weights.len().saturating_sub(1) as f32;
    let room = (length - gaps).max(0.0);
    let sum: f32 = weights.iter().sum();
    let mut start = 0.0;
    weights.iter().map(move |weight| {
        let part = (start, room * weight / sum);
        start += part.1 + GAP;
        part
    })
}

/// How wide the parts of the line below a photo are, each with the space beside it.
/// The zoom and the rating can be short.
pub struct Widths {
    pub name: f32,
    pub zoom: [f32; 2],
    pub rating: [f32; 2],
    pub label: f32,
}

/// What there is room for in that line.
#[derive(Debug, PartialEq)]
pub struct Line {
    /// How much there is for the name.
    pub name: f32,
    pub has_zoom: bool,
    pub is_zoom_short: bool,
    pub is_rating_short: bool,
}

/// Below this, the end of a name cannot be told from that of another.
const LEAST_NAME: f32 = 90.0;

/// Shortens the zoom, then the rating, until there is room for the whole name. If
/// that is not enough, the name is shortened, and at last the zoom left out.
pub fn fit_line(width: f32, widths: &Widths) -> Line {
    let line = |has_zoom: bool, zoom: usize, rating: usize| {
        let zoom_width = if has_zoom { widths.zoom[zoom] } else { 0.0 };
        let name = width - widths.label - widths.rating[rating] - zoom_width;
        Line {
            name: name.max(0.0),
            has_zoom,
            is_zoom_short: zoom == 1,
            is_rating_short: rating == 1,
        }
    };
    let mut lines = [(0, 0), (1, 0), (1, 1)].map(|(zoom, rating)| line(true, zoom, rating));
    let shortest = lines.len() - 1;
    if let Some(whole) = lines.iter().position(|line| line.name >= widths.name) {
        lines.swap(0, whole);
    } else if lines[shortest].name >= LEAST_NAME.min(widths.name) {
        lines.swap(0, shortest);
    } else {
        return line(false, 1, 1);
    }
    let [first, ..] = lines;
    first
}

/// The zoom of all photos together. They may have different sizes, so it is
/// relative to each of them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shared {
    /// How many times larger than when the whole photo is shown.
    times: f32,
    /// What is in the middle, as fractions of the width and the height.
    center: Vec2,
}

impl Default for Shared {
    fn default() -> Self {
        Self::FIT
    }
}

impl Shared {
    pub const FIT: Self = Self {
        times: 1.0,
        center: Vec2::splat(0.5),
    };

    /// A photo with this zoom, see [`View::new`].
    pub fn view(&self, size: Vec2, area: Rect, pixels_per_point: f32) -> View {
        let whole = View::new(size, area, pixels_per_point, Zoom::FIT);
        if self.times <= 1.0 {
            return whole;
        }
        let zoom = Zoom::new(whole.factor() * self.times, self.center);
        View::new(size, area, pixels_per_point, zoom)
    }

    /// The zoom of all once that of one photo has gone from `before` to `after`.
    pub fn followed(&self, before: &View, after: &View) -> Self {
        if after.is_fit() {
            return Self::FIT;
        }
        // One that is at its limit is smaller than the others would allow.
        let is_moved = !before.is_fit() && before.factor() == after.factor();
        Self {
            times: match is_moved {
                true => self.times,
                false => after.factor() / after.fit(),
            },
            center: after.center(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::jobs::{FULL_RAW, MOST_FOR_FULL};
    use eframe::egui::{Pos2, pos2};

    use super::*;
    use crate::zoom::{DefaultZoom, GREATEST};

    const WIDE: Vec2 = vec2(6000.0, 4000.0);
    const TALL: Vec2 = vec2(4000.0, 6000.0);

    fn area(width: f32, height: f32) -> Rect {
        Rect::from_min_size(pos2(100.0, 50.0), vec2(width, height))
    }

    /// The least area that a photo gets.
    fn smallest(places: &[Rect], shapes: &[Vec2]) -> f32 {
        let shown = places.iter().zip(shapes).map(|(place, shape)| {
            let view = View::new(*shape, image_area(*place), 1.0, Zoom::FIT);
            view.rect().area()
        });
        shown.fold(f32::INFINITY, f32::min)
    }

    fn check(area: Rect, shapes: &[Vec2]) -> Vec<Rect> {
        let places = arrange(area, shapes);
        assert_eq!(places.len(), shapes.len());
        for (at, place) in places.iter().enumerate() {
            assert!(area.expand(0.1).contains_rect(*place), "{place:?}");
            assert!(place.is_positive());
            for other in &places[at + 1..] {
                assert!(!place.shrink(0.1).intersects(*other), "{places:?}");
                // In the order of the grid: to the right or below.
                let is_after = other.left() > place.left() || other.top() > place.top();
                assert!(is_after, "{places:?}");
            }
        }
        places
    }

    /// The app keeps below 4 GB with this.
    #[test]
    fn as_many_photos_are_sharp_as_there_is_memory_to_decode() {
        let work = (MOST_FOR_FULL as f32, FULL_RAW as f32);
        let count = |width: f32, height: f32, count| {
            let sizes = vec![vec2(width, height); count];
            let is_sharp = sharp(&sizes, Some(count - 1), 1.37e9, work);
            assert!(is_sharp[count - 1]);
            is_sharp.iter().filter(|is| **is).count()
        };
        assert_eq!(count(8192.0, 5464.0, 4), 4);
        assert_eq!(count(11_648.0, 8736.0, 4), 4);
        // 150 megapixels: 0.9 GB for two, and 1.65 GB more to decode the second.
        assert_eq!(count(14_204.0, 10_652.0, 2), 2);
        assert_eq!(count(14_204.0, 10_652.0, 3), 2);
        assert_eq!(count(14_204.0, 10_652.0, 4), 2);
    }

    #[test]
    fn two_landscape_photos_lie_above_each_other_in_a_tall_area_and_beside_in_a_wide_one() {
        let places = check(area(600.0, 900.0), &[WIDE; 2]);
        assert_eq!(places[0].x_range(), places[1].x_range());
        assert!(places[1].top() > places[0].bottom());
        let places = check(area(1200.0, 500.0), &[WIDE; 2]);
        assert_eq!(places[0].y_range(), places[1].y_range());
        assert!(places[1].left() > places[0].right());
        // Portrait photos lie beside each other much longer.
        let places = check(area(900.0, 800.0), &[TALL; 2]);
        assert_eq!(places[0].y_range(), places[1].y_range());
    }

    #[test]
    fn four_photos_form_a_square_and_equal_ones_get_equal_room() {
        for shape in [WIDE, TALL] {
            let places = check(area(900.0, 800.0), &[shape; 4]);
            assert_eq!(places[0].y_range(), places[1].y_range());
            assert_eq!(places[0].x_range(), places[2].x_range());
            assert_eq!(places[1].x_range(), places[3].x_range());
            for place in &places {
                assert!((place.size() - places[0].size()).length() < 0.1);
            }
        }
        let places = check(area(1800.0, 500.0), &[TALL; 4]);
        assert!(places.iter().all(|place| place.top() == places[0].top()));
    }

    #[test]
    fn three_photos_of_a_burst_are_equally_large() {
        for shape in [WIDE, TALL] {
            for (width, height) in [(720.0, 590.0), (900.0, 1200.0), (1500.0, 500.0)] {
                let places = check(area(width, height), &[shape; 3]);
                for place in &places {
                    let difference = (place.size() - places[0].size()).length();
                    assert!(difference < 0.1, "{places:?}");
                }
            }
        }
    }

    #[test]
    fn photos_of_other_shapes_are_shown_as_large_as_possible() {
        let (width, height) = (1000.0, 700.0);
        // Half of the space each would leave the landscape photo small.
        let shapes = [TALL, WIDE];
        let places = check(area(width, height), &shapes);
        let half = vec2((width - GAP) / 2.0, height);
        let halves = [
            Rect::from_min_size(pos2(0.0, 0.0), half),
            Rect::from_min_size(pos2(half.x + GAP, 0.0), half),
        ];
        assert!(smallest(&places, &shapes) > 1.2 * smallest(&halves, &shapes));

        let shapes = [WIDE, TALL, vec2(9000.0, 3000.0), vec2(3000.0, 3000.0)];
        for count in COUNTS {
            for (width, height) in [(600.0, 400.0), (1700.0, 1100.0), (500.0, 1200.0)] {
                check(area(width, height), &shapes[..count]);
            }
        }
    }

    #[test]
    fn too_little_room_is_no_reason_to_fail() {
        for size in [vec2(0.0, 0.0), vec2(20.0, 10.0), vec2(-5.0, 30.0)] {
            let places = arrange(Rect::from_min_size(Pos2::ZERO, size), &[WIDE, TALL, WIDE]);
            assert_eq!(places.len(), 3);
            for place in places {
                assert!(place.is_finite() && !image_area(place).is_negative());
            }
        }
        assert!(arrange(area(100.0, 100.0), &[]).is_empty());
    }

    #[test]
    fn a_long_name_goes_before_the_zoom_and_the_stars_but_no_part_overlaps() {
        let widths = |name| Widths {
            name,
            zoom: [58.0, 40.0],
            rating: [56.0, 28.0],
            label: 26.0,
        };
        let shown = |line: Line| (line.has_zoom, line.is_zoom_short, line.is_rating_short);
        for (width, name, expected) in [
            (300.0, 100.0, (true, false, false)),
            (230.0, 100.0, (true, true, false)),
            (200.0, 100.0, (true, true, true)),
            // There is no room for all of it in any way.
            (190.0, 250.0, (true, true, true)),
            (170.0, 250.0, (false, true, true)),
            (170.0, 60.0, (true, true, true)),
        ] {
            let line = fit_line(width, &widths(name));
            let zoom = [58.0, 40.0][usize::from(line.is_zoom_short)];
            let rating = [56.0, 28.0][usize::from(line.is_rating_short)];
            let others = 26.0 + rating + if line.has_zoom { zoom } else { 0.0 };
            assert_eq!(line.name + others, width);
            assert!(line.name >= LEAST_NAME.min(name), "{line:?}");
            assert_eq!(shown(line), expected, "{width} {name}");
        }
        assert_eq!(fit_line(20.0, &widths(100.0)).name, 0.0);
    }

    /// Photos of other sizes and orientations in places of other shapes.
    fn others() -> [(Vec2, Rect); 4] {
        [
            (WIDE, area(600.0, 500.0)),
            (TALL, area(600.0, 500.0)),
            (vec2(3000.0, 2000.0), area(300.0, 700.0)),
            (vec2(11000.0, 8000.0), area(900.0, 200.0)),
        ]
    }

    #[test]
    fn at_first_each_photo_is_shown_whole() {
        for (size, area) in others() {
            assert!(Shared::FIT.view(size, area, 2.0).is_fit());
        }
    }

    #[test]
    fn one_point_is_in_the_middle_of_all_whichever_is_moved() {
        for (moved, (size, place)) in others().into_iter().enumerate() {
            let whole = Shared::FIT.view(size, place, 2.0);
            let at = whole.rect().lerp_inside(vec2(0.4, 0.7));
            let near = View::new(size, place, 2.0, whole.zoomed(1.0, at));
            let shared = Shared::FIT.followed(&whole, &near);
            // Far beyond the edge, where it stops.
            let panned = View::new(size, place, 2.0, near.panned(vec2(5000.0, 10.0)));
            let shared_later = shared.followed(&near, &panned);
            assert_ne!(shared, shared_later);
            for (shared, first) in [(shared, near), (shared_later, panned)] {
                for (size, area) in others() {
                    let view = shared.view(size, area, 2.0);
                    let difference = (view.center() - first.center()).length();
                    assert!(difference < 1e-3, "{moved}: {view:?} {first:?}");
                    let times = |view: &View| view.rect().width() / whole_width(view);
                    assert!((times(&view) / times(&first) - 1.0).abs() < 1e-3);
                }
                let same = shared.view(size, place, 2.0);
                assert!((same.factor() - 1.0).abs() < 1e-5);
            }
            let out = View::new(size, place, 2.0, Zoom::FIT);
            assert_eq!(shared.followed(&near, &out), Shared::FIT);
        }
    }

    fn whole_width(view: &View) -> f32 {
        let (size, area) = (view.size(), view.area());
        View::new(size, area, 2.0, Zoom::FIT).rect().width()
    }

    #[test]
    fn a_photo_that_can_be_no_larger_keeps_the_others_as_they_are_when_moved() {
        let place = area(600.0, 500.0);
        let (large, small) = (vec2(12000.0, 8000.0), vec2(1200.0, 800.0));
        let whole = Shared::FIT.view(large, place, 1.0);
        let near = View::new(large, place, 1.0, whole.zoomed(GREATEST, place.center()));
        let shared = Shared::FIT.followed(&whole, &near);
        let before = shared.view(small, place, 1.0);
        assert_eq!(before.factor(), GREATEST);
        let after = View::new(small, place, 1.0, before.panned(vec2(300.0, 0.0)));
        let moved = shared.followed(&before, &after);
        assert!(moved.view(large, place, 1.0).factor() > GREATEST * 0.999);
        assert_ne!(moved, shared);
    }

    #[test]
    fn the_default_zoom_is_that_of_the_photo_it_was_asked_for() {
        let [(size, place), (other, other_place), ..] = others();
        let whole = Shared::FIT.view(size, place, 1.0);
        let zoom = whole.toggled(DefaultZoom::Actual, place.center());
        let near = View::new(size, place, 1.0, zoom.unwrap());
        let shared = Shared::FIT.followed(&whole, &near);
        assert!((shared.view(size, place, 1.0).factor() - 1.0).abs() < 1e-5);
        assert!((shared.view(other, other_place, 1.0).factor() - 1.0).abs() > 0.1);
    }
}
