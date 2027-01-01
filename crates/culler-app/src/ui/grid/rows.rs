//! Where pictures go that stand close together: in rows of one height, each as wide as
//! its own shape. Nothing here knows about photos or the window.

use std::ops::Range;

use eframe::egui::{Rect, Vec2, pos2, vec2};

/// Between pictures, between rows, and around all of them.
pub const GAP: f32 = 4.0;
/// Room for the marks that stand on a picture. A narrower one is in the middle of it.
pub const LEAST: f32 = 60.0;
/// The shape of a photo that is not known yet.
pub const USUAL: f32 = 1.5;
/// How much higher than wanted a row can get so that it fills the width.
const STRETCH: f32 = 1.5;
/// A folder: its icon, and its name beside it.
const FOLDER: Vec2 = vec2(170.0, 38.0);

#[derive(Debug, Clone, Copy, PartialEq)]
struct Row {
    top: f32,
    first: usize,
}

/// The place of each cell, relative to the top left corner of all of them. The filmstrip
/// is one row that scrolls sideways. For it, each picture is a row of its own here, and
/// what is called top and height is left and width.
#[derive(Debug, Default, PartialEq)]
pub struct Rows {
    places: Vec<Rect>,
    rows: Vec<Row>,
    end: f32,
}

impl Rows {
    /// Rows about `wanted` high that fill `width`, for pictures of these shapes (width by
    /// height). The folders stand in rows of their own before them.
    pub fn new(width: f32, wanted: f32, folders: usize, shapes: &[f32]) -> Self {
        let mut rows = Self {
            places: Vec::with_capacity(folders + shapes.len()),
            rows: Vec::new(),
            end: GAP,
        };
        let space = (width - 2.0 * GAP).max(1.0);
        rows.add_folders(space, folders);
        let mut at = 0;
        while at < shapes.len() {
            let (count, height) = next_row(space, wanted, &shapes[at..]);
            rows.add(space, height, &shapes[at..at + count]);
            at += count;
        }
        rows
    }

    /// One row of this `height`, in which no picture is wider than `most`.
    pub fn strip(height: f32, most: f32, shapes: &[f32]) -> Self {
        let mut rows = Self {
            end: GAP,
            ..Self::default()
        };
        for shape in shapes {
            let width = (shape * height).min(most).max(LEAST).round();
            rows.begin();
            let place = Rect::from_min_size(pos2(GAP, rows.end), vec2(height, width));
            rows.places.push(place);
            rows.end += width + GAP;
        }
        rows
    }

    fn begin(&mut self) {
        self.rows.push(Row {
            top: self.end,
            first: self.places.len(),
        });
    }

    fn add_folders(&mut self, space: f32, count: usize) {
        let columns = (((space + GAP) / (FOLDER.x + GAP)).floor() as usize).max(1);
        let width = ((space + GAP) / columns as f32 - GAP).max(1.0);
        for index in 0..count {
            let column = index % columns;
            if column == 0 {
                self.begin();
            }
            let left = GAP + column as f32 * (width + GAP);
            let size = vec2(width, FOLDER.y);
            self.places
                .push(Rect::from_min_size(pos2(left, self.end), size));
            if column + 1 == columns || index + 1 == count {
                self.end += FOLDER.y + GAP;
            }
        }
    }

    /// If `height` is that of a full row, it ends exactly where the others end.
    fn add(&mut self, space: f32, height: f32, shapes: &[f32]) {
        self.begin();
        let gaps = (shapes.len() - 1) as f32 * GAP;
        let widths = shapes.iter().map(|shape| (shape * height).max(LEAST));
        let sum: f32 = widths.clone().sum();
        // More than rounding only if all of them are too narrow.
        let is_full = sum + gaps > space - 0.5;
        let scale = if is_full { (space - gaps) / sum } else { 1.0 };
        let rounded = height.round().max(1.0);
        let mut left = GAP;
        for width in widths {
            // Whole points, so that the gaps between them look the same.
            let right = left + width * scale;
            let from = pos2(left.round(), self.end);
            let to = pos2(right.round().min(GAP + space), self.end + rounded);
            self.places.push(Rect::from_min_max(from, to));
            left = right + GAP;
        }
        if let Some(last) = self.places.last_mut().filter(|_| is_full) {
            last.max.x = GAP + space;
        }
        self.end += rounded + GAP;
    }

    pub fn len(&self) -> usize {
        self.places.len()
    }

    pub fn rect(&self, index: usize) -> Rect {
        self.places[index]
    }

    /// Of all rows, with the gaps around them.
    pub fn height(&self) -> f32 {
        self.end
    }

    fn row_at(&self, y: f32) -> usize {
        let after = self.rows.partition_point(|row| row.top <= y);
        after.saturating_sub(1)
    }

    fn row_of(&self, index: usize) -> usize {
        let after = self.rows.partition_point(|row| row.first <= index);
        after.saturating_sub(1)
    }

    fn cells_in(&self, rows: Range<usize>) -> Range<usize> {
        let first = |row: usize| self.rows.get(row).map_or(self.len(), |row| row.first);
        first(rows.start)..first(rows.end)
    }

    /// The cells in the rows that touch the part from `top` to `bottom`, and in `more`
    /// rows before and after.
    pub fn cells(&self, top: f32, bottom: f32, more: usize) -> Range<usize> {
        let first = self.row_at(top).saturating_sub(more);
        self.cells_in(first..self.row_at(bottom) + 1 + more)
    }

    pub fn middle(&self, index: usize) -> f32 {
        self.places[index].center().x
    }

    /// The cell `dy` rows further that is nearest to `x`. It stops at the ends.
    pub fn beside(&self, from: usize, dy: isize, x: f32) -> usize {
        let row = self.row_of(from);
        let last = self.rows.len().saturating_sub(1);
        let to = row.saturating_add_signed(dy).min(last);
        if to == row {
            return from;
        }
        let away = |index: &usize| {
            let place = self.places[*index].x_range();
            (place.min - x).max(x - place.max).max(0.0)
        };
        let cells = self.cells_in(to..to + 1);
        cells
            .min_by(|a, b| away(a).total_cmp(&away(b)))
            .unwrap_or(from)
    }
}

/// How many of `shapes` go into the next row, and how high that is.
fn next_row(space: f32, wanted: f32, shapes: &[f32]) -> (usize, f32) {
    let is_wide = |shape: f32| shape * wanted >= space;
    if is_wide(shapes[0]) {
        return (1, space / shapes[0]);
    }
    let mut width = -GAP;
    for (count, &shape) in shapes.iter().enumerate() {
        if is_wide(shape) {
            // It gets a row of its own, so this one is short.
            let height = height_of(space, wanted, &shapes[..count]);
            let is_near = height <= STRETCH * wanted;
            return (count, if is_near { height } else { wanted });
        }
        width += (shape * wanted).max(LEAST) + GAP;
        if width < space {
            continue;
        }
        let with = height_of(space, wanted, &shapes[..=count]);
        if count > 0 {
            let without = height_of(space, wanted, &shapes[..count]);
            if without / wanted < wanted / with {
                return (count, without);
            }
        }
        return (count + 1, with);
    }
    (shapes.len(), wanted)
}

/// The height at which these pictures fill `space`.
fn height_of(space: f32, wanted: f32, shapes: &[f32]) -> f32 {
    let space = space - (shapes.len() - 1) as f32 * GAP;
    let mut height = f32::INFINITY;
    loop {
        // The lower the row, the more of them get more room than their shape has.
        let is_narrow = |shape: &&f32| **shape * height < LEAST;
        let narrow = shapes.iter().filter(is_narrow).count();
        let sum: f32 = shapes.iter().filter(|shape| !is_narrow(shape)).sum();
        if sum == 0.0 {
            let has_room = narrow as f32 * LEAST <= space;
            return if has_room { height.min(wanted) } else { 1.0 };
        }
        let next = ((space - narrow as f32 * LEAST) / sum).max(1.0);
        if next >= height {
            return height;
        }
        height = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: f32 = 1000.0;

    /// The cells of each row, from the top.
    fn rows_of(rows: &Rows) -> Vec<Vec<Rect>> {
        let all = 0..rows.rows.len();
        all.map(|row| {
            rows.cells_in(row..row + 1)
                .map(|index| rows.rect(index))
                .collect()
        })
        .collect()
    }

    /// Wide, tall, square and now and then very wide or very tall ones.
    fn mixed(count: usize) -> Vec<f32> {
        let shapes = [1.5, 1.5, 0.667, 1.0, 1.778, 1.5, 0.8, 1.333, 1.5];
        let all = (0..count).map(|n| match n % 37 {
            20 => 7.5,
            30 => 0.2,
            _ => shapes[n * 7 % shapes.len()],
        });
        all.collect()
    }

    #[test]
    fn full_rows_fill_the_width_and_the_last_one_keeps_its_height() {
        for width in [300.0, 640.0, 1000.0, 1431.5, 3000.0] {
            for wanted in [91.0, 140.0, 294.0] {
                let shapes = mixed(200);
                let laid = Rows::new(width, wanted, 0, &shapes);
                assert_eq!(laid.len(), 200);
                let rows = rows_of(&laid);
                let (last, full) = rows.split_last().unwrap();
                let mut top = GAP;
                let mut index = 0;
                for row in full {
                    let end = row.last().unwrap().right();
                    // One before a very wide picture can be short.
                    let next = shapes[index + row.len()];
                    let is_cut = next * wanted >= width - 2.0 * GAP;
                    assert!(end == width - GAP || (is_cut && end < width), "{end}");
                    for (n, place) in row.iter().enumerate() {
                        let shape = shapes[index + n];
                        assert_eq!((place.top(), place.height()), (top, row[0].height()));
                        let expected = (shape * place.height()).max(LEAST);
                        let tolerance = 1.6 + shape * 0.5;
                        assert!((place.width() - expected).abs() < tolerance, "{place:?}");
                    }
                    for pair in row.windows(2) {
                        assert_eq!(pair[1].left() - pair[0].right(), GAP);
                    }
                    top += row[0].height() + GAP;
                    index += row.len();
                }
                if last.last().unwrap().right() < width - GAP {
                    assert_eq!(last[0].height(), wanted.round());
                }
                assert_eq!(last[0].top(), top);
                assert_eq!(laid.height(), top + last[0].height() + GAP);
            }
        }
    }

    #[test]
    fn rows_are_about_as_high_as_wanted() {
        let shapes: Vec<_> = mixed(300)
            .into_iter()
            .filter(|shape| *shape < 7.0)
            .collect();
        for wanted in [91.0, 140.0, 200.0] {
            let rows = rows_of(&Rows::new(WIDTH, wanted, 0, &shapes));
            for row in &rows {
                let part = row[0].height() / wanted;
                assert!((0.75..1.35).contains(&part), "{part}");
            }
        }
    }

    #[test]
    fn a_panorama_has_a_lower_row_for_itself() {
        let rows = rows_of(&Rows::new(WIDTH, 140.0, 0, &[1.5, 1.5, 10.0, 1.5]));
        let sizes: Vec<_> = rows.iter().map(|row| (row.len(), row[0].size())).collect();
        assert_eq!(sizes[0], (2, vec2(210.0, 140.0)), "far too few to fill it");
        assert_eq!(sizes[1], (1, vec2(992.0, 99.0)));
        assert_eq!(sizes[2], (1, vec2(210.0, 140.0)));
    }

    #[test]
    fn a_narrow_picture_has_room_for_its_marks() {
        let rows = Rows::new(WIDTH, 140.0, 0, &[1.5, 0.1, 1.5]);
        assert_eq!(rows.rect(1).width(), LEAST);
        // Also if there is nothing else.
        let rows = Rows::new(WIDTH, 100.0, 0, &[0.1; 40]);
        assert!(rows.places.iter().all(|place| place.width() >= LEAST - 1.0));
        assert_eq!(rows_of(&rows)[0].last().unwrap().right(), WIDTH - GAP);
    }

    #[test]
    fn folders_have_rows_of_their_own_before_the_photos() {
        let rows = Rows::new(WIDTH, 140.0, 7, &[1.5; 3]);
        let rows = rows_of(&rows);
        let counts: Vec<_> = rows.iter().map(Vec::len).collect();
        assert_eq!(counts, [5, 2, 3]);
        assert_eq!(rows[0][4].right(), WIDTH - GAP);
        assert_eq!(rows[1][0].size(), rows[0][0].size());
        assert_eq!(rows[2][0].top(), GAP + 2.0 * (FOLDER.y + GAP));
    }

    #[test]
    fn only_rows_that_touch_the_screen_are_found() {
        let rows = Rows::new(WIDTH, 140.0, 0, &mixed(200));
        let all = rows_of(&rows);
        let (top, bottom) = (all[5][0].top() + 10.0, all[8][0].top() + 1.0);
        let before = |row: usize| all[..row].iter().map(Vec::len).sum::<usize>();
        assert_eq!(rows.cells(top, bottom, 0), before(5)..before(9));
        assert_eq!(rows.cells(top, bottom, 1), before(4)..before(10));
        assert_eq!(rows.cells(0.0, 10.0, 0), 0..before(1));
        assert_eq!(rows.cells(9e6, 9e6, 0), before(all.len() - 1)..200);
        assert_eq!(Rows::default().cells(0.0, 500.0, 1), 0..0);
    }

    #[test]
    fn up_and_down_go_to_the_nearest_and_back() {
        let rows = Rows::new(WIDTH, 140.0, 3, &mixed(200));
        for from in 0..rows.len() {
            let x = rows.middle(from);
            for dy in [-3, -1, 1, 3] {
                let to = rows.beside(from, dy, x);
                let (from_row, to_row) = (rows.row_of(from), rows.row_of(to));
                let last = rows.rows.len() - 1;
                let expected = from_row.saturating_add_signed(dy).min(last);
                assert_eq!(to_row, expected);
                if to_row == from_row {
                    assert_eq!(to, from, "at the ends it stays");
                } else if expected as isize - from_row as isize == dy {
                    assert_eq!(rows.beside(to, -dy, x), from);
                }
            }
        }
    }

    #[test]
    fn the_strip_is_one_row() {
        let rows = Rows::strip(100.0, 600.0, &[1.5, 0.667, 0.1, 12.0]);
        let along: Vec<_> = (0..4)
            .map(|n| (rows.rect(n).top(), rows.rect(n).height()))
            .collect();
        let expected = [(4.0, 150.0), (158.0, 67.0), (229.0, 60.0), (293.0, 600.0)];
        assert_eq!(along, expected);
        assert_eq!(rows.height(), 897.0);
        assert_eq!(rows.cells(160.0, 230.0, 0), 1..3);
    }

    #[test]
    #[ignore = "measures, for a release build"]
    fn ten_thousand_photos_are_laid_out_quickly() {
        let shapes = mixed(10_000);
        let start = std::time::Instant::now();
        let rounds = 100;
        for _ in 0..rounds {
            std::hint::black_box(Rows::new(1000.0, 91.0, 5, std::hint::black_box(&shapes)));
        }
        let each = start.elapsed() / rounds;
        println!("laid out in {each:?}");
        assert!(each < std::time::Duration::from_millis(2));
    }
}
