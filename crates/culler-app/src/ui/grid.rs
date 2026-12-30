//! The thumbnails. Only the rows on screen are laid out, and one on each side.

use std::ops::Range;

use culler_core::{Photo, PhotoId};
use culler_develop::{Badge, badge};
use culler_xmp::{Label, Rating};
use eframe::egui::emath::GuiRounding;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, Id, Painter, Pos2, Rect, Response, Role, ScrollArea,
    Sense, Stroke, StrokeKind, TextureHandle, Ui, Vec2, WidgetInfo, pos2, vec2,
};

use super::marks;
use crate::app::CullerApp;
use crate::command::Command;
use crate::library::Size;
use crate::settings::THUMBNAIL_SIZES;
use crate::theme;

/// Around all cells and between them.
const GAP: f32 = 6.0;
/// Between the edge of a cell and what is in it.
const PADDING: f32 = 7.0;
/// Height of an image, compared to its greatest width.
const IMAGE_SHAPE: f32 = 0.8;
const NAME_ROW: f32 = 22.0;
const MARK_ROW: f32 = 18.0;
/// Width that one star can be clicked in.
const STAR: f32 = 16.0;

/// Room for two columns of the smallest thumbnails.
pub fn least_width(ui: &Ui) -> f32 {
    let bar = ui.spacing().scroll.allocated_width();
    bar + GAP + 2.0 * (THUMBNAIL_SIZES.start() + GAP)
}

/// Where the cells are, relative to the top left corner of all of them.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Layout {
    columns: usize,
    cell: Vec2,
}

impl Layout {
    /// As many cells of at least `wanted` as fit in `width`. They share what is
    /// left over.
    fn new(width: f32, wanted: f32) -> Self {
        let room = (width - GAP).max(1.0);
        let columns = ((room / (wanted + GAP)).floor() as usize).max(1);
        let width = (room / columns as f32 - GAP).max(1.0);
        let image = (width - 2.0 * PADDING).max(1.0) * IMAGE_SHAPE;
        let height = (image + 2.0 * PADDING + NAME_ROW + MARK_ROW).round();
        Self {
            columns,
            cell: vec2(width, height),
        }
    }

    fn row_height(&self) -> f32 {
        self.cell.y + GAP
    }

    fn row_top(&self, index: usize) -> f32 {
        GAP + (index / self.columns) as f32 * self.row_height()
    }

    fn rect(&self, index: usize) -> Rect {
        let left = GAP + (index % self.columns) as f32 * (self.cell.x + GAP);
        Rect::from_min_size(pos2(left, self.row_top(index)), self.cell)
    }

    fn height(&self, count: usize) -> f32 {
        GAP + count.div_ceil(self.columns) as f32 * self.row_height()
    }

    /// The photos in the rows that touch the part from `top` to `bottom`, and
    /// in `more` rows before and after.
    fn photos(&self, top: f32, bottom: f32, more: usize, count: usize) -> Range<usize> {
        let row = |y: f32| ((y - GAP) / self.row_height()).max(0.0) as usize;
        let first = row(top).saturating_sub(more);
        let end = row(bottom) + 1 + more;
        let start = (first * self.columns).min(count);
        start..(end * self.columns).clamp(start, count)
    }
}

#[derive(Default)]
pub struct GridState {
    layout: Option<Layout>,
    offset: f32,
    image_pixels: f32,
    /// The photos on screen, and how far from the top each is.
    on_screen: Vec<(PhotoId, f32)>,
    hovered: Option<PhotoId>,
    is_other_list: bool,
    wants_top: bool,
    wants_focus: bool,
}

impl GridState {
    pub fn columns(&self) -> usize {
        self.layout.map_or(1, |layout| layout.columns)
    }

    /// The long side of a thumbnail in physical pixels.
    pub fn image_pixels(&self) -> f32 {
        self.image_pixels
    }

    /// To be called when the visible list has changed.
    pub fn list_changed(&mut self) {
        self.is_other_list = true;
    }

    /// Scrolls no further than needed to show the focused photo.
    pub fn reveal_focus(&mut self) {
        self.wants_focus = true;
    }

    /// After a new filter or order: shows the focused photo, or the first ones.
    pub fn start_over(&mut self, focused: Option<PhotoId>) {
        match focused {
            Some(_) => self.wants_focus = true,
            None => self.wants_top = true,
        }
    }

    /// Where to scroll to, if anywhere. When photos come, go or change places,
    /// the one that the user is looking at stays where it is on screen: the one
    /// under the pointer, else the focused one, else the first that is not cut
    /// off.
    fn target(
        &mut self,
        layout: Layout,
        shown: &[PhotoId],
        focused: Option<PhotoId>,
        height: f32,
    ) -> Option<f32> {
        let row_top = |id: PhotoId| {
            let index = shown.iter().position(|&other| other == id)?;
            Some(layout.row_top(index))
        };
        let mut offset = self.offset;
        if self.is_other_list || self.layout.is_some_and(|before| before != layout) {
            let seen = |id: PhotoId| self.on_screen.iter().find(|(other, _)| *other == id);
            let looked_at = self.hovered.and_then(seen).or(focused.and_then(seen));
            // At the very top, new photos may push the first ones away.
            let is_whole = |(_, y): &&(PhotoId, f32)| *y >= 0.0;
            let whole = self.on_screen.iter().filter(is_whole);
            let others = whole.chain(&self.on_screen).filter(|_| offset > 0.0);
            let anchor = looked_at
                .into_iter()
                .chain(others)
                .find_map(|&(id, y)| Some(row_top(id)? - y));
            offset = anchor.unwrap_or(offset);
        }
        if std::mem::take(&mut self.wants_top) {
            offset = 0.0;
        }
        if std::mem::take(&mut self.wants_focus)
            && let Some(top) = focused.and_then(row_top)
        {
            let lowest = top + layout.row_height() - height;
            offset = offset.max(lowest).min(top - GAP);
        }
        self.is_other_list = false;
        self.layout = Some(layout);
        let greatest = (layout.height(shown.len()) - height).max(0.0);
        let offset = offset.clamp(0.0, greatest);
        (offset != self.offset).then_some(offset)
    }
}

enum Action {
    Select(PhotoId, egui::Modifiers),
    Open(PhotoId),
    /// A click on a star or on the cross of a photo, which says to rate so.
    Rate(PhotoId, Rating),
}

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    let bar = ui.spacing().scroll.allocated_width();
    let layout = Layout::new(ui.available_width() - bar, app.settings.thumbnail_size);
    let height = ui.available_height();
    let image = layout.cell.x - 2.0 * PADDING;
    app.grid.image_pixels = image * ui.pixels_per_point();
    let shown = app.selection.visible().to_vec();
    let focused = app.selection.focused();

    let mut area = ScrollArea::vertical().auto_shrink(false);
    if let Some(offset) = app.grid.target(layout, &shown, focused, height) {
        area = area.vertical_scroll_offset(offset);
    }
    let mut action = None;
    let output = area.show_viewport(ui, |ui, view| {
        let (top, bottom) = (view.top().max(0.0), view.top().max(0.0) + height);
        let size = vec2(ui.available_width(), layout.height(shown.len()));
        let (all, _) = ui.allocate_exact_size(size, Sense::hover());

        let on_screen = layout.photos(top, bottom, 0, shown.len());
        let screen = (height / layout.row_height()).ceil() as usize;
        let around = layout.photos(top, bottom, screen, shown.len());
        // First what comes next when scrolling down.
        let near = (on_screen.end..around.end).chain(around.start..on_screen.start);
        let near: Vec<_> = near.map(|index| shown[index]).collect();
        let visible = &shown[on_screen.clone()];
        app.library.set_priority(focused, visible, &near);

        app.grid.on_screen.clear();
        app.grid.hovered = None;
        for index in layout.photos(top, bottom, 1, shown.len()) {
            let id = shown[index];
            let rect = layout.rect(index).translate(all.min.to_vec2());
            if on_screen.contains(&index) {
                app.grid.on_screen.push((id, layout.row_top(index) - top));
                if ui.rect_contains_pointer(rect) {
                    app.grid.hovered = Some(id);
                }
            }
            show_cell(ui, app, id, rect, &mut action);
        }
    });
    app.grid.offset = output.state.clamped_offset().y;

    match action {
        Some(Action::Select(id, modifiers)) => app.click(id, modifiers),
        Some(Action::Open(id)) => {
            app.click(id, egui::Modifiers::NONE);
            app.run(Command::ToggleLoupe);
        }
        Some(Action::Rate(id, rating)) => app.rate_by_click(id, rating),
        None => {}
    }
}

/// What a cell says, for assistive technology.
fn describe(photo: &Photo, name: &str) -> String {
    let mut text = name.to_owned();
    match photo.xmp.rating {
        Some(Rating::Rejected) => text.push_str(", rejected"),
        Some(Rating::Stars(1)) => text.push_str(", 1 star"),
        Some(Rating::Stars(stars @ 2..)) => text.push_str(&format!(", {stars} stars")),
        _ => {}
    }
    if let Some(label) = &photo.xmp.label {
        text.push_str(&format!(", label {}", theme::label_name(label)));
    }
    if photo.problem.is_some() {
        text.push_str(", cannot be shown");
    }
    text
}

fn show_cell(
    ui: &mut Ui,
    app: &mut CullerApp,
    id: PhotoId,
    rect: Rect,
    action: &mut Option<Action>,
) {
    // Even off screen, so that it is there when scrolled to.
    let texture = app
        .textures
        .get(ui.ctx(), &mut app.library, id, Size::Grid, app.look);
    // Gone since the grid was last sorted.
    let Some(photo) = app.photo(id) else {
        return;
    };
    let is_selected = app.selection.contains(id);
    let is_focused = app.selection.focused() == Some(id);
    let is_hovered = ui.rect_contains_pointer(rect);
    let is_rejected = photo.xmp.rating == Some(Rating::Rejected);
    let name = crate::tree::name(&photo.primary);

    // Not reached with Tab: the arrow keys move between photos.
    let mut response = ui.interact(rect, Id::unique(("photo", id)), Sense::CLICK);
    response.widget_info(|| {
        let text = describe(photo, &name);
        WidgetInfo::selected(Role::ListBoxOption, true, is_selected, text)
    });
    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    paint_plate(painter, rect, is_selected, is_focused, is_hovered);
    let inside = rect.shrink(PADDING);
    let below = NAME_ROW + MARK_ROW;
    let mut image_area = inside;
    image_area.max.y -= below;
    if let Some(texture) = &texture {
        let image = fit(texture.resolution_vec2(), image_area);
        let light = if is_rejected { 80 } else { 255 };
        paint_image(painter, texture, image, Color32::from_gray(light));
    } else {
        let shape = fit(vec2(3.0, 2.0), image_area);
        painter.rect_filled(shape, CornerRadius::ZERO, theme::PLACEHOLDER);
    }
    if let Some(problem) = &photo.problem {
        let center = image_area.center();
        marks::warning(painter, center - vec2(0.0, 10.0), 9.0, theme::WEAK_TEXT);
        painter.text(
            center + vec2(0.0, 12.0),
            Align2::CENTER_CENTER,
            "Cannot be shown",
            theme::small(),
            theme::WEAK_TEXT,
        );
        response = response.on_hover_text(problem);
    }

    let row = Rect::from_min_max(pos2(inside.left(), image_area.bottom()), inside.max);
    let (name_row, mark_row) = row.split_top_bottom_at_y(row.top() + NAME_ROW);
    show_name(ui, photo, &name, name_row, id, is_hovered);
    let clicked = show_marks(ui, app, photo, mark_row, is_hovered);

    if let Some(rating) = clicked {
        *action = Some(Action::Rate(id, rating));
    } else if response.double_clicked() {
        *action = Some(Action::Open(id));
    } else if response.clicked() {
        *action = Some(Action::Select(id, ui.input(|input| input.modifiers)));
    }
}

/// A selected cell is lighter and has a thin line around it. The focused one
/// has a thick line.
fn paint_plate(
    painter: &Painter,
    rect: Rect,
    is_selected: bool,
    is_focused: bool,
    is_hovered: bool,
) {
    let radius = CornerRadius::same(4);
    let fill = match (is_selected, is_hovered) {
        (true, _) => theme::SELECTED,
        (false, true) => theme::HOVERED,
        (false, false) => return,
    };
    painter.rect_filled(rect, radius, fill);
    if is_selected {
        let width = if is_focused { 3.0 } else { 1.0 };
        let stroke = Stroke::new(width, theme::ACCENT);
        painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    }
}

/// The name, and at the right end marks for what the photo is.
fn show_name(ui: &Ui, photo: &Photo, name: &str, row: Rect, id: PhotoId, is_hovered: bool) {
    let mut right = row.right();
    let mut mark = |ui: &Ui, text: &str, draw: &dyn Fn(&Painter, Pos2)| {
        let area = Rect::from_min_max(pos2(right - 16.0, row.top()), pos2(right, row.bottom()));
        draw(ui.painter(), area.center());
        right -= 17.0;
        if is_hovered {
            tip(ui, area, Id::unique(("mark", id, text)), text);
        }
    };
    if let Some(problem) = &photo.sidecar_problem {
        mark(ui, problem, &|painter, at| {
            marks::warning(painter, at, 5.5, theme::TEXT);
        });
    }
    let badge = badge(photo.xmp.develop.as_ref());
    if badge != Badge::None {
        let is_partial = badge == Badge::Partial;
        let text = if is_partial {
            "Edited (partial)"
        } else {
            "Edited (approx.)"
        };
        mark(ui, text, &|painter, at| {
            marks::edited(painter, at, 5.5, theme::WEAK_TEXT, is_partial);
        });
    }
    if !photo.paired.is_empty() {
        let names: Vec<_> = photo
            .paired
            .iter()
            .map(|path| crate::tree::name(path))
            .collect();
        let text = format!("Rated together with {}", names.join(", "));
        mark(ui, &text, &|painter, at| {
            marks::pair(painter, at, 5.5, theme::WEAK_TEXT);
        });
    }
    let font = theme::small();
    let shown = marks::shorten(ui, name, &font, right - row.left() - 2.0);
    if is_hovered && shown != name {
        let area = Rect::from_min_max(row.min, pos2(right, row.bottom()));
        tip(ui, area, Id::unique(("name", id)), name);
    }
    ui.painter().text(
        row.left_center(),
        Align2::LEFT_CENTER,
        shown,
        font,
        theme::TEXT,
    );
}

fn tip(ui: &Ui, area: Rect, id: Id, text: &str) {
    ui.interact(area, id, Sense::hover()).on_hover_text(text);
}

/// The stars, the cross and the label. Under the pointer, all of them show and
/// can be clicked: the result is the rating that was clicked, for all photos
/// that the tooltip speaks of.
fn show_marks(
    ui: &Ui,
    app: &CullerApp,
    photo: &Photo,
    row: Rect,
    is_hovered: bool,
) -> Option<Rating> {
    let id = photo.id;
    let painter = ui.painter();
    if let Some(label) = &photo.xmp.label {
        let size = vec2(20.0, 10.0);
        let center = pos2(row.right() - size.x / 2.0, row.center().y);
        let swatch = Rect::from_center_size(center, size);
        marks::label(painter, swatch, label);
        if is_hovered {
            let text = match label {
                Label::Other(name) => format!("Label “{name}”"),
                label => format!("{} label", theme::label_name(label)),
            };
            tip(ui, swatch.expand(3.0), Id::unique(("label", id)), &text);
        }
    }

    let stars = match photo.xmp.rating {
        Some(Rating::Stars(stars)) => stars,
        _ => 0,
    };
    let is_rejected = photo.xmp.rating == Some(Rating::Rejected);
    // Five stars, then the cross.
    const CROSS: u8 = 6;
    let area = |place: u8| {
        let place = place - 1;
        let left = row.left() - 1.5 + f32::from(place) * STAR;
        Rect::from_min_size(pos2(left, row.top()), vec2(STAR, row.height()))
    };
    let targets = match is_hovered {
        true => app.targets_of_click(id),
        false => Vec::new(),
    };
    let many =
        (targets.len() > 1).then(|| format!("{} photos", super::status::count(targets.len())));
    let mut clicked = None;
    let mut target = |place: u8, mark: Rating| -> Option<Response> {
        let id = Id::unique(("rate", id, place));
        let response = is_hovered.then(|| ui.interact(area(place), id, Sense::CLICK))?;
        let rating = app.or_clear(&targets, mark);
        let text = mark_text(mark, rating, many.as_deref());
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &text));
        // The second click of a double click would take back the first, or if
        // that moved the photos, change another one.
        if response.clicked() && !response.double_clicked() && !response.triple_clicked() {
            clicked = Some(rating);
        }
        Some(response.on_hover_text(text))
    };

    let cross = target(CROSS, Rating::Rejected);
    let is_pointed_at =
        |response: &Option<Response>| response.as_ref().is_some_and(Response::hovered);
    let color = match (is_rejected, is_pointed_at(&cross)) {
        (true, _) => Some(theme::TEXT),
        (false, true) => Some(theme::WEAK_TEXT),
        (false, false) => is_hovered.then_some(theme::FAINT),
    };
    if let Some(color) = color {
        let width = if is_rejected { 2.0 } else { 1.3 };
        marks::cross(
            painter,
            area(CROSS).center(),
            6.0,
            Stroke::new(width, color),
        );
    }

    let places = (1..=5).map(|star| is_pointed_at(&target(star, Rating::Stars(star))));
    let pointed_at = (1..=5u8).zip(places.collect::<Vec<_>>());
    let pointed_at = pointed_at
        .filter(|(_, is)| *is)
        .map(|(star, _)| star)
        .next_back();
    for star in 1..=5 {
        let center = area(star).center();
        if star <= stars {
            marks::star(painter, center, 6.5, theme::TEXT);
        } else if pointed_at.is_some_and(|last| star <= last) {
            marks::star(painter, center, 6.5, theme::FAINT);
        } else if is_hovered {
            marks::empty_star(painter, center, 6.5, theme::FAINT);
        }
    }
    clicked
}

/// What a click on the mark for `mark` does, if it gives `rating` to one photo
/// or to `many`.
fn mark_text(mark: Rating, rating: Rating, many: Option<&str>) -> String {
    let photos = |word: &str| many.map_or(String::new(), |many| format!("{word}{many}"));
    match (mark, rating) {
        (Rating::Rejected, Rating::Rejected) => format!("Reject{} (X)", photos(" ")),
        (Rating::Rejected, _) => format!("Take back rejection{} (X)", photos(" of ")),
        (_, Rating::Stars(stars @ 1..)) => {
            let ending = if stars == 1 { "" } else { "s" };
            format!("{stars} star{ending}{} ({stars})", photos(" for "))
        }
        _ => format!("Clear rating{} (0)", photos(" of ")),
    }
}

/// The largest rectangle of the shape of `size` in the middle of `area`.
pub fn fit(size: Vec2, area: Rect) -> Rect {
    let scale = (area.width() / size.x).min(area.height() / size.y);
    Rect::from_center_size(area.center(), size * scale)
}

pub fn paint_image(painter: &Painter, texture: &TextureHandle, rect: Rect, light: Color32) {
    let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
    let rect = rect.round_to_pixels(painter.pixels_per_point());
    painter.image(texture.id(), rect, whole, light);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(numbers: impl IntoIterator<Item = u32>) -> Vec<PhotoId> {
        numbers.into_iter().map(PhotoId).collect()
    }

    const LAYOUT: Layout = Layout {
        columns: 4,
        cell: vec2(100.0, 94.0),
    };

    #[test]
    fn cells_fill_the_width() {
        for width in [80.0, 300.0, 640.0, 1500.0, 3000.0] {
            let layout = Layout::new(width, 200.0);
            let last = layout.rect(layout.columns - 1);
            assert!((last.right() + GAP - width).abs() < 0.01 || width < 200.0);
            assert!(layout.columns == 1 || layout.cell.x >= 200.0);
        }
    }

    #[test]
    fn only_rows_that_touch_the_screen_are_found() {
        // Rows start at 6, 106, 206 and so on.
        assert_eq!(LAYOUT.photos(0.0, 250.0, 0, 6000), 0..12);
        assert_eq!(LAYOUT.photos(0.0, 250.0, 1, 6000), 0..16);
        assert_eq!(LAYOUT.photos(1010.0, 1250.0, 0, 6000), 40..52);
        assert_eq!(LAYOUT.photos(1010.0, 1250.0, 1, 6000), 36..56);
        assert_eq!(LAYOUT.photos(0.0, 250.0, 1, 5), 0..5);
        assert_eq!(LAYOUT.photos(900.0, 950.0, 1, 5), 5..5);
        assert_eq!(LAYOUT.height(6), 206.0);
    }

    /// A grid of 40 photos, scrolled to `offset`, 300 points high.
    fn scrolled(offset: f32) -> GridState {
        let screen = LAYOUT.photos(offset, offset + 300.0, 0, 40);
        GridState {
            layout: Some(LAYOUT),
            offset,
            on_screen: screen
                .map(|i| (PhotoId(i as u32), LAYOUT.row_top(i) - offset))
                .collect(),
            is_other_list: true,
            ..GridState::default()
        }
    }

    #[test]
    fn what_the_user_looks_at_stays_in_place_when_photos_are_added() {
        // Two more rows before all others.
        let shown = ids((100..108).chain(0..40));
        let target = |grid: &mut GridState, focused| grid.target(LAYOUT, &shown, focused, 300.0);
        assert_eq!(target(&mut scrolled(250.0), None), Some(450.0));
        assert_eq!(target(&mut scrolled(250.0), Some(PhotoId(13))), Some(450.0));
        // At the top, the new ones are shown, unless there is something to keep.
        assert_eq!(target(&mut scrolled(0.0), None), None);
        assert_eq!(target(&mut scrolled(0.0), Some(PhotoId(2))), Some(200.0));
        let mut grid = scrolled(0.0);
        grid.hovered = Some(PhotoId(1));
        assert_eq!(target(&mut grid, None), Some(200.0));
        // Once is enough.
        grid.offset = 200.0;
        assert_eq!(target(&mut grid, None), None);
    }

    #[test]
    fn the_photo_under_the_pointer_counts_most() {
        // 9 and 14 change places, two rows apart.
        let mut shown = ids(0..40);
        shown.swap(9, 14);
        let mut grid = scrolled(200.0);
        assert_eq!(
            grid.target(LAYOUT, &shown, Some(PhotoId(9)), 300.0),
            Some(300.0)
        );
        grid = scrolled(200.0);
        grid.hovered = Some(PhotoId(14));
        assert_eq!(
            grid.target(LAYOUT, &shown, Some(PhotoId(9)), 300.0),
            Some(100.0)
        );
        // One that is gone cannot stay: the next one does.
        grid = scrolled(200.0);
        let shown = ids((0..8).chain(12..40));
        assert_eq!(
            grid.target(LAYOUT, &shown, Some(PhotoId(9)), 300.0),
            Some(100.0)
        );
    }

    #[test]
    fn the_focus_is_brought_into_view_and_no_further() {
        let shown = ids(0..40);
        let reveal = |offset, focused| {
            let mut grid = scrolled(offset);
            grid.is_other_list = false;
            grid.reveal_focus();
            grid.target(LAYOUT, &shown, Some(PhotoId(focused)), 300.0)
        };
        assert_eq!(reveal(200.0, 13), None);
        assert_eq!(reveal(200.0, 20), Some(306.0));
        assert_eq!(reveal(200.0, 4), Some(100.0));
        assert_eq!(reveal(200.0, 0), Some(0.0));
        assert_eq!(reveal(200.0, 39), Some(706.0));
    }

    #[test]
    fn another_thumbnail_size_keeps_the_place() {
        let mut grid = scrolled(500.0);
        grid.is_other_list = false;
        let wider = Layout {
            columns: 2,
            cell: vec2(200.0, 194.0),
        };
        // Photo 20 was first, 6 below the top. It is in row 10 now.
        let target = grid.target(wider, &ids(0..40), None, 300.0);
        assert_eq!(target, Some(2000.0));
    }
}
