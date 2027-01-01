//! The thumbnails. Only the rows on screen are laid out, and one on each side.

mod arrange;
mod rows;
pub mod strip;
mod tight;

use std::ops::Range;
use std::path::PathBuf;

use culler_core::{Photo, PhotoId, StackId};
use culler_develop::{Badge, badge};
use culler_xmp::{Label, Rating};
use eframe::egui::emath::GuiRounding;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, Id, Painter, Pos2, Rect, Response, Role, ScrollArea,
    Sense, Stroke, StrokeKind, TextureHandle, Ui, Vec2, WidgetInfo, pos2, vec2,
};

use super::{inspect, marks, photo_menu, plate, stacks, tile};
use crate::app::{Cell, CullerApp};
use crate::library::Size;
use crate::settings::THUMBNAIL_SIZES;
use crate::theme;
use arrange::{Arrangement, Form, Shapes};

/// Around all cells and between them.
const GAP: f32 = 6.0;
/// Between the edge of a cell and what is in it.
const PADDING: f32 = 7.0;
/// The same if there are only pictures. The thick line around the focused cell is
/// still beside its picture.
const BARE_GAP: f32 = 2.0;
const BARE_PADDING: f32 = 5.0;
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
    gap: f32,
}

impl Layout {
    /// As many cells of at least `wanted` as fit in `width`. They share what is
    /// left over. If `is_bare`, they have only pictures.
    fn new(width: f32, wanted: f32, is_bare: bool) -> Self {
        let (gap, padding, rows) = measures(is_bare);
        let room = (width - gap).max(1.0);
        let columns = ((room / (wanted + gap)).floor() as usize).max(1);
        let width = (room / columns as f32 - gap).max(1.0);
        let image = (width - 2.0 * padding).max(1.0) * IMAGE_SHAPE;
        let height = (image + 2.0 * padding + rows).round();
        Self {
            columns,
            cell: vec2(width, height),
            gap,
        }
    }

    fn row_height(&self) -> f32 {
        self.cell.y + self.gap
    }

    fn row_top(&self, index: usize) -> f32 {
        self.gap + (index / self.columns) as f32 * self.row_height()
    }

    fn rect(&self, index: usize) -> Rect {
        let left = self.gap + (index % self.columns) as f32 * (self.cell.x + self.gap);
        Rect::from_min_size(pos2(left, self.row_top(index)), self.cell)
    }

    fn height(&self, count: usize) -> f32 {
        self.gap + count.div_ceil(self.columns) as f32 * self.row_height()
    }

    /// The cells in the rows that touch the part from `top` to `bottom`, and
    /// in `more` rows before and after.
    fn cells(&self, top: f32, bottom: f32, more: usize, count: usize) -> Range<usize> {
        let row = |y: f32| ((y - self.gap) / self.row_height()).max(0.0) as usize;
        let first = row(top).saturating_sub(more);
        let end = row(bottom) + 1 + more;
        let start = (first * self.columns).min(count);
        start..(end * self.columns).clamp(start, count)
    }
}

/// Everything in the grid, in order.
#[derive(Clone, Copy)]
struct Cells<'a> {
    folders: &'a [PathBuf],
    photos: &'a [PhotoId],
}

impl Cells<'_> {
    fn len(&self) -> usize {
        self.folders.len() + self.photos.len()
    }

    fn get(&self, index: usize) -> Cell {
        match self.folders.get(index) {
            Some(folder) => Cell::Folder(folder.clone()),
            None => Cell::Photo(self.photos[index - self.folders.len()]),
        }
    }

    fn position(&self, cell: &Cell) -> Option<usize> {
        match cell {
            Cell::Folder(folder) => self.folders.iter().position(|other| other == folder),
            Cell::Photo(id) => {
                let at = self.photos.iter().position(|other| other == id)?;
                Some(self.folders.len() + at)
            }
        }
    }

    fn photos_in(&self, range: impl Iterator<Item = usize>) -> Vec<PhotoId> {
        let photos = range.filter_map(|index| index.checked_sub(self.folders.len()));
        photos.map(|at| self.photos[at]).collect()
    }
}

#[derive(Default)]
pub struct GridState {
    layout: Option<Arrangement>,
    /// For rows of pictures.
    shapes: Shapes,
    /// Where up and down began, so that they lead back there: the cell they have led
    /// to, and the middle of the first one.
    course: Option<(Cell, f32)>,
    offset: f32,
    /// Where the grid was in the last frame.
    area: Option<Rect>,
    /// Of the part of the grid on screen.
    height: f32,
    /// How much further down to scroll.
    scroll_by: f32,
    image_pixels: f32,
    /// How much of the end of a cell has to be on screen for its marks to be seen.
    marks: f32,
    /// The cells on screen, how far from the top each is, and how high.
    on_screen: Vec<(Cell, f32, f32)>,
    hovered: Option<Cell>,
    is_other_list: bool,
    wants_top: bool,
    wants_focus: bool,
    /// A cell to bring into view as soon as it is there.
    wanted: Option<Cell>,
    /// Where the large photo above the filmstrip was drawn in this frame.
    pub above: Option<Rect>,
}

impl GridState {
    pub fn columns(&self) -> usize {
        match self.layout {
            Some(Arrangement::Equal(layout)) => layout.columns,
            _ => 1,
        }
    }

    /// The long side of a thumbnail in physical pixels.
    pub fn image_pixels(&self) -> f32 {
        self.image_pixels
    }

    /// Whether a photo is on screen with its marks.
    pub fn shows(&self, id: PhotoId) -> bool {
        self.on_screen.iter().any(|(other, y, height)| {
            let end = y + height;
            *other == Cell::Photo(id) && end > self.marks.min(*height) && end <= self.height
        })
    }

    /// Whether any part of `cell` is on screen.
    pub fn shows_part(&self, cell: &Cell) -> bool {
        self.on_screen
            .iter()
            .any(|(other, y, height)| other == cell && y + height > 0.0 && *y < self.height)
    }

    pub fn is_at(&self, place: Pos2) -> bool {
        self.area.is_some_and(|area| area.contains(place))
    }

    /// Keeps the photos in place on screen when the grid begins lower by `height`,
    /// where they can be scrolled as far.
    pub fn scroll_by(&mut self, height: f32) {
        self.scroll_by = height;
    }

    /// To be called when more is known about the photos than before, or something else.
    pub fn shapes_changed(&mut self) {
        self.shapes.may_have_changed();
    }

    /// To be called when the visible list has changed.
    pub fn list_changed(&mut self) {
        self.is_other_list = true;
    }

    /// Before the list changes: from now on, the photo that `front` gives for one
    /// that will be hidden counts as being where that is on screen.
    pub fn stand_in(&mut self, front: impl Fn(PhotoId) -> Option<PhotoId>) {
        // Several may become one. That goes where the pointer is, if on any.
        let is_hovered = |(cell, ..): &(Cell, f32, f32)| Some(cell) == self.hovered.as_ref();
        if let Some(at) = self.on_screen.iter().position(is_hovered) {
            self.on_screen.swap(0, at);
        }
        let on_screen = self.on_screen.iter_mut().map(|(cell, ..)| cell);
        for cell in on_screen.chain(&mut self.hovered) {
            if let Cell::Photo(id) = cell {
                *id = front(*id).unwrap_or(*id);
            }
        }
    }

    /// Scrolls no further than needed to show the focused cell.
    pub fn reveal_focus(&mut self) {
        self.wants_focus = true;
    }

    /// Scrolls no further than needed to show `cell`, once it is in the grid.
    pub fn reveal(&mut self, cell: Cell) {
        self.wanted = Some(cell);
    }

    /// After a new filter or order: shows the focused cell, or the first ones.
    pub fn start_over(&mut self, has_focus: bool) {
        match has_focus {
            true => self.wants_focus = true,
            false => self.wants_top = true,
        }
    }

    /// The first photo on screen, if possible one that is not cut off at the start.
    pub fn first_in_view(&self) -> Option<PhotoId> {
        let photos = || {
            let all = self.on_screen.iter();
            all.filter_map(|(cell, from, _)| match cell {
                Cell::Photo(id) => Some((*id, *from)),
                Cell::Folder(_) => None,
            })
        };
        let whole = photos().find(|(_, from)| *from >= 0.0);
        whole.or(photos().next()).map(|(id, _)| id)
    }

    /// For the other view, whose cells lie in the other direction: the first photo that
    /// was on screen will be the first there too.
    pub fn turn_over(&mut self) {
        let first = self.first_in_view().map(Cell::Photo);
        self.on_screen = first.map(|cell| (cell, GAP, 0.0)).into_iter().collect();
        self.hovered = None;
        self.is_other_list = true;
        self.layout = None;
    }

    /// Where to scroll to, if anywhere. When photos come, go or change places,
    /// the one that the user is looking at stays where it is on screen: the one
    /// under the pointer, else the focused one, else the first that is not cut
    /// off.
    fn target(
        &mut self,
        layout: impl Into<Arrangement>,
        shown: Cells<'_>,
        focused: Option<&Cell>,
        height: f32,
    ) -> Option<f32> {
        let layout = layout.into();
        let is_other = self.layout.as_ref().is_some_and(|before| *before != layout);
        let row_top = |cell: &Cell| Some(layout.row_top(shown.position(cell)?));
        let mut offset = self.offset;
        if self.is_other_list || is_other {
            let seen = |cell: &Cell| self.on_screen.iter().find(|(other, ..)| other == cell);
            let hovered = self.hovered.as_ref().and_then(seen);
            let looked_at = hovered.or(focused.and_then(seen));
            // At the very top, new photos may push the first ones away.
            let is_whole = |(_, y, _): &&(Cell, f32, f32)| *y >= 0.0;
            let whole = self.on_screen.iter().filter(is_whole);
            let others = whole.chain(&self.on_screen).filter(|_| offset > 0.0);
            let anchor = looked_at
                .into_iter()
                .chain(others)
                .find_map(|(cell, y, _)| Some(row_top(cell)? - y));
            offset = anchor.unwrap_or(offset);
            // The rows between that one and the focused photo may be other ones now.
            let was_whole = |(_, y, tall): &&(Cell, f32, f32)| *y >= 0.0 && y + tall <= height;
            if layout.is_tight() && focused.and_then(seen).filter(was_whole).is_some() {
                self.wants_focus = true;
            }
        }
        offset += std::mem::take(&mut self.scroll_by);
        let wants_top = std::mem::take(&mut self.wants_top);
        if wants_top {
            offset = 0.0;
        }
        let wants_focus = std::mem::take(&mut self.wants_focus);
        let place = |cell: &Cell| {
            let index = shown.position(cell)?;
            Some((layout.row_top(index), layout.cell_height(index)))
        };
        let focused = focused.filter(|_| wants_focus).and_then(place);
        let wanted = self.wanted.as_ref().and_then(place);
        if wanted.is_some() {
            self.wanted = None;
        }
        if let Some((top, tall)) = wanted.or(focused) {
            let lowest = top + (tall + layout.gap()) - height;
            offset = offset.max(lowest).min(top - layout.gap());
        }
        self.is_other_list = false;
        let greatest = (layout.height(shown.len()) - height).max(0.0);
        let is_new = self.layout.replace(layout).is_none();
        let offset = offset.clamp(0.0, greatest);
        // At the start, egui may remember an offset from the last folder.
        (offset != self.offset || wants_top || is_new).then_some(offset)
    }
}

pub enum Action {
    Select(PhotoId, egui::Modifiers),
    Open(PhotoId),
    Focus(PathBuf, egui::Modifiers),
    OpenFolder(PathBuf),
    /// A click on a star or on the cross of a photo, which says to rate so.
    Rate(PhotoId, Rating),
    /// A click on the number of a stack.
    Stack(StackId),
}

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    let bar = ui.spacing().scroll.allocated_width();
    let is_bare = app.settings.thumbnails_only;
    let (width, wanted) = (ui.available_width() - bar, app.settings.thumbnail_size);
    let layout = match is_bare {
        true => {
            let wanted = tight::height_for(wanted);
            Arrangement::Tight(app.arrange_pictures(Form::Rows { width, wanted }, ui.ctx()))
        }
        false => Arrangement::Equal(Layout::new(width, wanted, false)),
    };
    let area = ui.available_rect_before_wrap();
    let before = app.grid.area.replace(area);
    if before.is_none_or(|before| before.width() != area.width()) {
        // More rows or fewer, as when a side panel goes.
        app.hold_focus();
    }
    let height = ui.available_height();
    app.grid.height = height;
    app.grid.marks = match &layout {
        Arrangement::Equal(layout) => {
            let image = layout.cell.x - 2.0 * PADDING;
            app.grid.image_pixels = image * ui.pixels_per_point();
            MARK_ROW
        }
        Arrangement::Tight(_) => tight::MARKS,
    };
    let (folders, photos) = (app.tiles.clone(), app.selection.visible().to_vec());
    let shown = Cells {
        folders: &folders,
        photos: &photos,
    };
    let focused = app.focused_cell();
    if (app.grid.course.as_ref()).is_some_and(|(cell, _)| Some(cell) != focused.as_ref()) {
        app.grid.course = None;
    }

    let mut area = ScrollArea::vertical().auto_shrink(false);
    if let Some(offset) = app
        .grid
        .target(layout.clone(), shown, focused.as_ref(), height)
    {
        // Else egui springs back from below where the last row was before.
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
        area = area.vertical_scroll_offset(offset);
    }
    let mut action = None;
    let output = area.show_viewport(ui, |ui, view| {
        let (top, bottom) = (view.top().max(0.0), view.top().max(0.0) + height);
        let size = vec2(ui.available_width(), layout.height(shown.len()));
        let (all, _) = ui.allocate_exact_size(size, Sense::hover());

        let on_screen = layout.cells(top, bottom, 0, shown.len());
        let around = layout.cells_around(top, bottom, shown.len());
        // First what comes next when scrolling down.
        let near = (on_screen.end..around.end).chain(around.start..on_screen.start);
        let near = shown.photos_in(near);
        let visible = shown.photos_in(on_screen.clone());
        let focused = app.selection.focused();
        app.library.set_priority(focused, &visible, &near);

        app.grid.on_screen.clear();
        app.grid.hovered = None;
        let mut largest = 0.0f32;
        for index in layout.cells(top, bottom, 1, shown.len()) {
            let cell = shown.get(index);
            let place = match &layout {
                Arrangement::Equal(layout) => layout.rect(index),
                Arrangement::Tight(rows) => rows.rect(index),
            };
            let rect = place.translate(all.min.to_vec2());
            if on_screen.contains(&index) {
                if ui.rect_contains_pointer(rect) {
                    app.grid.hovered = Some(cell.clone());
                }
                let from_top = layout.row_top(index) - top;
                let seen = (cell.clone(), from_top, layout.cell_height(index));
                app.grid.on_screen.push(seen);
            }
            match cell {
                Cell::Folder(folder) => tile::show(ui, app, &folder, rect, &mut action),
                Cell::Photo(id) if is_bare => {
                    largest = largest.max(place.size().max_elem());
                    tight::show(ui, app, id, rect, &mut action);
                }
                Cell::Photo(id) => show_cell(ui, app, id, rect, false, &mut action),
            }
        }
        if is_bare {
            tight::note_largest(ui, app, largest);
        }
    });
    app.grid.offset = output.state.clamped_offset().y;
    act(app, action);
}

/// Does what a click on a cell was for.
fn act(app: &mut CullerApp, action: Option<Action>) {
    match action.filter(|_| !app.is_dismissing) {
        Some(Action::Select(id, modifiers)) => app.click(id, modifiers),
        Some(Action::Open(_)) if app.stacks.was_clicked_before() => {}
        Some(Action::Open(id)) => app.double_click(Cell::Photo(id)),
        Some(Action::Focus(folder, modifiers)) => app.click_folder(folder, modifiers),
        Some(Action::OpenFolder(folder)) => app.double_click(Cell::Folder(folder)),
        Some(Action::Rate(id, rating)) => app.rate_by_click(id, rating),
        Some(Action::Stack(id)) => app.click_stack(id),
        None => {}
    }
}

/// The gap, the padding, and the height of what is below the image.
fn measures(is_bare: bool) -> (f32, f32, f32) {
    match is_bare {
        true => (BARE_GAP, BARE_PADDING, 0.0),
        false => (GAP, PADDING, NAME_ROW + MARK_ROW),
    }
}

fn padding(is_bare: bool) -> f32 {
    measures(is_bare).1
}

/// Where in the cell `rect` the image and the name go. A folder has its name also
/// where photos have only pictures.
pub fn image_and_name(rect: Rect, is_bare: bool) -> (Rect, Rect) {
    let inside = rect.shrink(padding(is_bare));
    let rows = NAME_ROW + if is_bare { 0.0 } else { MARK_ROW };
    let (image, below) = inside.split_top_bottom_at_y(inside.bottom() - rows);
    let (name, _) = below.split_top_bottom_at_y(below.top() + NAME_ROW);
    (image, name)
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

/// If it `is_bare`, only the picture is shown, with the marks on it.
fn show_cell(
    ui: &mut Ui,
    app: &mut CullerApp,
    id: PhotoId,
    rect: Rect,
    is_bare: bool,
    action: &mut Option<Action>,
) {
    let (gap, ..) = measures(is_bare);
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
    let is_hovered = ui.rect_contains_pointer(rect) && !app.drag.is_on();
    let is_rejected = photo.xmp.rating == Some(Rating::Rejected);
    let name = crate::tree::name(&photo.primary);
    let stack = app.stacks.about(id);

    // Not reached with Tab: the arrow keys move between photos.
    let mut response = ui.interact(rect, Id::unique(("photo", id)), Sense::CLICK);
    response.widget_info(|| {
        let text = describe(photo, &name) + &stacks::describe(stack);
        WidgetInfo::selected(Role::ListBoxOption, true, is_selected, text)
    });
    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    stacks::paint_band(painter, rect, gap, stack);
    paint_ground(painter, rect, is_selected, is_hovered);
    let (mut image_area, name_row) = image_and_name(rect, is_bare);
    if is_bare {
        image_area = rect.shrink(BARE_PADDING);
    }
    let mut picture = fit(vec2(3.0, 2.0), image_area);
    let mut shown_at = None;
    if let Some(texture) = &texture {
        let image = fit(texture.resolution_vec2(), image_area);
        stacks::paint_behind(painter, image, stack);
        let light = if is_rejected { 80 } else { 255 };
        paint_image(painter, texture, image, Color32::from_gray(light));
        shown_at = Some(image);
        picture = image;
    } else {
        stacks::paint_behind(painter, picture, stack);
        painter.rect_filled(picture, CornerRadius::ZERO, theme::PLACEHOLDER);
    }
    // The photos behind a closed stack may reach below it.
    paint_line(painter, rect, is_selected, is_focused);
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
        if !is_bare {
            response = response.on_hover_text(problem);
        }
    }

    let mut clicked = None;
    if is_bare {
        if is_hovered {
            response = response.on_hover_text(plate::tip(photo, &name));
        }
    } else {
        let mark_row =
            Rect::from_min_size(name_row.left_bottom(), vec2(name_row.width(), MARK_ROW));
        show_name(ui, photo, &name, name_row, id, is_hovered);
        clicked = show_marks(ui, app, photo, mark_row, is_hovered);
    }

    if let Some(image) = shown_at {
        let painter = ui
            .painter()
            .with_clip_rect(ui.clip_rect().intersect(image_area));
        inspect::marks(ui, app, &painter, id, &[Size::Grid], image);
    }
    if is_bare && let Some(photo) = app.photo(id) {
        plate::show(ui.painter(), photo, picture, image_area);
    }
    // Over the marks in the photo.
    let has_number = !app.is_strip();
    let is_stack_clicked = has_number && stacks::number(ui, id, &name, image_area, stack);

    let clicked = match stack.filter(|_| is_stack_clicked) {
        Some(stack) => Some(Action::Stack(stack.id)),
        None => clicked.map(|rating| Action::Rate(id, rating)),
    };
    respond(ui, app, id, &response, clicked, action);
}

/// What the cell of a photo does, unless something on it was `clicked`.
fn respond(
    ui: &Ui,
    app: &mut CullerApp,
    id: PhotoId,
    response: &Response,
    clicked: Option<Action>,
    action: &mut Option<Action>,
) {
    if clicked.is_some() {
        *action = clicked;
    } else if response.double_clicked()
        || (response.triple_clicked() && app.was_clicked_before(&Cell::Photo(id)))
    {
        *action = Some(Action::Open(id));
    } else if response.clicked() {
        *action = Some(Action::Select(id, ui.input(|input| input.modifiers)));
    }
    app.note_press(response, id);
    photo_menu::on_right_click(response, app, |app| app.targets_of_click(id));
}

const RADIUS: CornerRadius = CornerRadius::same(4);

/// A selected cell is lighter and has a thin line around it. The focused one
/// has a thick line.
pub fn paint_plate(
    painter: &Painter,
    rect: Rect,
    is_selected: bool,
    is_focused: bool,
    is_hovered: bool,
) {
    paint_ground(painter, rect, is_selected, is_hovered);
    paint_line(painter, rect, is_selected, is_focused);
}

fn paint_ground(painter: &Painter, rect: Rect, is_selected: bool, is_hovered: bool) {
    let fill = match (is_selected, is_hovered) {
        (true, _) => theme::SELECTED,
        (false, true) => theme::HOVERED,
        (false, false) => return,
    };
    painter.rect_filled(rect, RADIUS, fill);
}

fn paint_line(painter: &Painter, rect: Rect, is_selected: bool, is_focused: bool) {
    if is_selected {
        let width = if is_focused { 3.0 } else { 1.0 };
        let stroke = Stroke::new(width, theme::ACCENT);
        painter.rect_stroke(rect, RADIUS, stroke, StrokeKind::Inside);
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
    if let Some(text) = plate::edited(photo) {
        let is_partial = badge(photo.xmp.develop.as_ref()) == Badge::Partial;
        mark(ui, text, &|painter, at| {
            marks::edited(painter, at, 5.5, theme::WEAK_TEXT, is_partial);
        });
    }
    if let Some(text) = plate::pair(photo) {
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

pub fn tip(ui: &Ui, area: Rect, id: Id, text: &str) {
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
    let is_closed = app.stacks.about(id).is_some_and(|stack| !stack.is_open);
    let many = many.or_else(|| is_closed.then(|| "the photo shown".to_owned()));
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
pub fn mark_text(mark: Rating, rating: Rating, many: Option<&str>) -> String {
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
        gap: GAP,
    };

    #[test]
    fn cells_fill_the_width() {
        for width in [80.0, 300.0, 640.0, 1500.0, 3000.0] {
            for is_bare in [false, true] {
                let layout = Layout::new(width, 200.0, is_bare);
                let last = layout.rect(layout.columns - 1);
                assert!((last.right() + layout.gap - width).abs() < 0.01 || width < 200.0);
                assert!(layout.columns == 1 || layout.cell.x >= 200.0);
            }
        }
    }

    #[test]
    fn only_rows_that_touch_the_screen_are_found() {
        // Rows start at 6, 106, 206 and so on.
        assert_eq!(LAYOUT.cells(0.0, 250.0, 0, 6000), 0..12);
        assert_eq!(LAYOUT.cells(0.0, 250.0, 1, 6000), 0..16);
        assert_eq!(LAYOUT.cells(1010.0, 1250.0, 0, 6000), 40..52);
        assert_eq!(LAYOUT.cells(1010.0, 1250.0, 1, 6000), 36..56);
        assert_eq!(LAYOUT.cells(0.0, 250.0, 1, 5), 0..5);
        assert_eq!(LAYOUT.cells(900.0, 950.0, 1, 5), 5..5);
        assert_eq!(LAYOUT.height(6), 206.0);
    }

    fn target(
        grid: &mut GridState,
        layout: Layout,
        photos: &[PhotoId],
        focused: Option<PhotoId>,
    ) -> Option<f32> {
        let folders = &[];
        let focused = focused.map(Cell::Photo);
        grid.target(layout, Cells { folders, photos }, focused.as_ref(), 300.0)
    }

    /// A grid of 40 photos, scrolled to `offset`, 300 points high.
    fn scrolled(offset: f32) -> GridState {
        let screen = LAYOUT.cells(offset, offset + 300.0, 0, 40);
        GridState {
            layout: Some(LAYOUT.into()),
            offset,
            on_screen: screen
                .map(|i| {
                    (
                        Cell::Photo(PhotoId(i as u32)),
                        LAYOUT.row_top(i) - offset,
                        LAYOUT.cell.y,
                    )
                })
                .collect(),
            is_other_list: true,
            ..GridState::default()
        }
    }

    #[test]
    fn what_the_user_looks_at_stays_in_place_when_photos_are_added() {
        // Two more rows before all others.
        let shown = ids((100..108).chain(0..40));
        let target = |grid: &mut GridState, focused| target(grid, LAYOUT, &shown, focused);
        assert_eq!(target(&mut scrolled(250.0), None), Some(450.0));
        assert_eq!(target(&mut scrolled(250.0), Some(PhotoId(13))), Some(450.0));
        // At the top, the new ones are shown, unless there is something to keep.
        assert_eq!(target(&mut scrolled(0.0), None), None);
        assert_eq!(target(&mut scrolled(0.0), Some(PhotoId(2))), Some(200.0));
        let mut grid = scrolled(0.0);
        grid.hovered = Some(Cell::Photo(PhotoId(1)));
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
            target(&mut grid, LAYOUT, &shown, Some(PhotoId(9))),
            Some(300.0)
        );
        grid = scrolled(200.0);
        grid.hovered = Some(Cell::Photo(PhotoId(14)));
        assert_eq!(
            target(&mut grid, LAYOUT, &shown, Some(PhotoId(9))),
            Some(100.0)
        );
        // One that is gone cannot stay: the next one does.
        grid = scrolled(200.0);
        let shown = ids((0..8).chain(12..40));
        assert_eq!(
            target(&mut grid, LAYOUT, &shown, Some(PhotoId(9))),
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
            target(&mut grid, LAYOUT, &shown, Some(PhotoId(focused)))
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
            gap: GAP,
        };
        // Photo 20 was first, 6 below the top. It is in row 10 now.
        let target = target(&mut grid, wider, &ids(0..40), None);
        assert_eq!(target, Some(2000.0));
    }

    #[test]
    fn folders_come_before_the_photos_and_count_as_cells() {
        let folders = ["/p/a", "/p/b", "/p/c", "/p/d", "/p/e"].map(PathBuf::from);
        let photos = ids(0..40);
        let shown = Cells {
            folders: &folders,
            photos: &photos,
        };
        assert_eq!(shown.len(), 45);
        assert_eq!(shown.get(4), Cell::Folder("/p/e".into()));
        assert_eq!(shown.get(5), Cell::Photo(PhotoId(0)));
        for index in [0, 4, 5, 44] {
            assert_eq!(shown.position(&shown.get(index)), Some(index));
        }
        assert_eq!(shown.photos_in(3..7), ids(0..2));
        // Five new folders move the photos by more than a row: 8 was in row 2
        // and is in row 3 now.
        let mut grid = scrolled(200.0);
        let focused = Cell::Photo(PhotoId(8));
        let target = grid.target(LAYOUT, shown, Some(&focused), 300.0);
        assert_eq!(target, Some(300.0));
        grid.offset = 300.0;
        grid.reveal_focus();
        let focused = Cell::Folder("/p/e".into());
        let target = grid.target(LAYOUT, shown, Some(&focused), 300.0);
        assert_eq!(target, Some(100.0));
    }
}
