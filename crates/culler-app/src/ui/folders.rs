//! The left panel: three tabs, each with a tree of folders.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Key, Label, LayerId, Order, Pos2, Rect,
    Response, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo,
    pos2, vec2,
};

use eframe::egui::style::ScrollAnimation;

use super::{drag, icon, marks, new_folder};
use crate::app::CullerApp;
use crate::app::drag::first_release;
use crate::app::new_folder::{NewFolders, Place};
use crate::theme;
use crate::tree::{Absence, Row, Tab};
use crate::words::said;

const ROW: f32 = 22.0;
const INDENT: f32 = 14.0;
/// How far a favorite has to be pulled to be moved. As far as for egui a press
/// can move and still be a click.
const PULL: f32 = 6.0;
/// How near to its top and bottom the list scrolls while something is held
/// there, and by how much in a second.
const EDGE: f32 = 1.5 * ROW;
const SPEED: f32 = 16.0 * ROW;
const NOT_CONNECTED: &str = "Not connected";
const TABS: [(Tab, &str); 3] = [
    (Tab::Favorites, "Favorites"),
    (Tab::Places, "Places"),
    (Tab::Volumes, "Volumes"),
];
const NO_FAVORITES: &str = "No favorites yet. Drag a folder here from Finder, or point at a \
    folder in another tab and click its star.";

struct Moving {
    favorite: PathBuf,
    /// Where it was pressed, and where its row was.
    pressed: Pos2,
    row: Rect,
    /// A press may also be long without going anywhere.
    is_pulled: bool,
}

/// What the panel keeps from one frame to the next.
#[derive(Default)]
pub struct PanelState {
    /// How far each tab is scrolled down.
    offsets: HashMap<Tab, f32>,
    /// Which list was shown in the last frame, and how high it was.
    seen: (Tab, f32),
    /// A folder to bring into view once it is listed, below the first one.
    scroll_to: Option<(PathBuf, PathBuf)>,
    /// The favorite that is being dragged to another place.
    moving: Option<Moving>,
    /// Where something from another app is over the window, or was dropped.
    pub drag_at: Option<Pos2>,
    /// What was dropped in this frame.
    pub dropped: Vec<PathBuf>,
}

impl PanelState {
    /// Brings `folder` into view, in the tree that begins at `root`.
    pub fn scroll_to(&mut self, root: PathBuf, folder: PathBuf) {
        self.scroll_to = Some((root, folder));
    }

    /// Whether Esc is for the favorite being dragged. One that was let go while
    /// the panel was hidden is dropped only when the panel is drawn again.
    pub fn takes_escape(&self, ctx: &egui::Context) -> bool {
        self.moving.is_some() && ctx.input(|input| input.pointer.any_down())
    }

    /// Where to scroll to in the list of `tab`, which is `height` high, if
    /// anywhere.
    fn target(&mut self, tab: Tab, rows: &[Row], height: f32) -> Option<f32> {
        let (root, folder) = self.scroll_to.as_ref()?;
        let is =
            |row: &Row, wanted: &Path| matches!(row, Row::Folder { path, .. } if path == wanted);
        let is_root = |row: &&Row| matches!(row, Row::Folder { depth: 0, .. }) && is(row, root);
        let start = rows.iter().position(|row| is_root(&row))?;
        let at = start + rows[start..].iter().position(|row| is(row, folder))?;
        self.scroll_to = None;
        let top = at as f32 * ROW;
        let greatest = (rows.len() as f32 * ROW - height).max(0.0);
        // Not at the very edge, so that it can be seen among its neighbors.
        let least = (top + 3.0 * ROW - height).clamp(0.0, greatest);
        let most = (top - 2.0 * ROW).clamp(0.0, greatest);
        let offset = self.offsets.get(&tab).copied().unwrap_or_default();
        let is_seen = offset <= top && top + ROW <= offset + height;
        (!is_seen).then_some(match offset > top {
            true => most,
            false => least,
        })
    }

    /// Where to scroll to so that `folder` does not go out of view when the list
    /// gets lower. It is `height` high now.
    fn keep(&mut self, tab: Tab, rows: &[Row], height: f32, folder: &Path) -> Option<f32> {
        let (other, before) = std::mem::replace(&mut self.seen, (tab, height));
        if height >= before || other != tab {
            return None;
        }
        let offset = self.offsets.get(&tab).copied().unwrap_or_default();
        let tops = rows.iter().enumerate().filter_map(|(at, row)| match row {
            Row::Folder { path, .. } if path == folder => Some(at as f32 * ROW),
            _ => None,
        });
        // A row that is a little cut at the end counts as in view.
        let mut seen = tops.filter(|top| offset <= *top && top + ROW / 2.0 <= offset + before);
        let least = seen.next()? + ROW - height;
        (offset < least).then_some(least)
    }
}

enum Action {
    Open(PathBuf),
    Expand(PathBuf, bool),
    Pin(PathBuf),
    Locate(PathBuf),
    /// Makes a folder in the second one, in the tree of the first.
    New(PathBuf, PathBuf),
    /// Down, if true.
    Shift(PathBuf, bool),
}

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    let panel = ui.max_rect();
    ui.spacing_mut().item_spacing.y = 0.0;
    let favorites_tab = tabs(ui, app);
    include_subfolders(ui, app);
    let tab = app.settings.tab;
    if tab == Tab::Favorites {
        add_current(ui, app);
    }
    if tab == Tab::Favorites && app.settings.favorites.is_empty() {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Frame::new().inner_margin(12.0).show(ui, |ui| {
                ui.add(
                    Label::new(RichText::new(said(NO_FAVORITES)).color(theme::WEAK_TEXT)).wrap(),
                );
            });
        });
    } else {
        tree(ui, app);
    }
    take_drop(ui, app, panel, favorites_tab);
    // After a click on a tab or a star, too.
    app.watch_favorites();
}

/// Returns where the first tab is.
fn tabs(ui: &mut Ui, app: &mut CullerApp) -> Rect {
    const HEIGHT: f32 = 30.0;
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
    ui.painter()
        .rect_filled(bar, CornerRadius::ZERO, theme::GRID);
    let font = theme::body();
    let texts = TABS.map(|(_, name)| {
        let painter = ui.painter();
        painter.layout_no_wrap(name.to_owned(), font.clone(), Color32::PLACEHOLDER)
    });
    // Longer names get more room, and all the same space around them.
    let used: f32 = texts.iter().map(|text| text.size().x).sum();
    let space = ((bar.width() - used) / TABS.len() as f32).max(0.0);
    let mut left = bar.left();
    let mut first = bar;
    for ((tab, name), text) in TABS.into_iter().zip(texts) {
        let width = text.size().x + space;
        let rect = Rect::from_min_size(pos2(left, bar.top()), vec2(width, HEIGHT));
        left += width;
        let is_current = app.settings.tab == tab;
        let response = ui.interact(rect, ui.scope_id().with(name), Sense::click());
        response.widget_info(|| WidgetInfo::selected(Role::Tab, true, is_current, name));
        if response.clicked() {
            app.settings.tab = tab;
        }
        let menu = egui::Popup::context_menu(&response);
        let shown = menu.show(|ui| new_folder::entry_for_open(ui, app));
        if shown.is_some_and(|shown| shown.inner) {
            app.note_closed(ui.ctx());
            app.new_folder_in_tab(tab);
        }
        let painter = ui.painter();
        let color = match (is_current, response.hovered()) {
            (true, _) => theme::TEXT,
            (false, true) => Color32::WHITE,
            (false, false) => theme::WEAK_TEXT,
        };
        if is_current {
            painter.rect_filled(rect, CornerRadius::ZERO, theme::PANEL);
            let line = Rect::from_min_size(rect.min, vec2(width, 2.0));
            painter.rect_filled(line, CornerRadius::ZERO, theme::ACCENT);
        }
        painter.galley(rect.center() - text.size() / 2.0, text, color);
        marks::focus_ring(ui, rect, &response);
        if tab == Tab::Favorites {
            first = rect;
        }
    }
    first
}

fn include_subfolders(ui: &mut Ui, app: &mut CullerApp) {
    let mut include = app.settings.include_subfolders;
    let toggle = ui
        .horizontal(|ui| {
            ui.set_height(30.0);
            ui.add_space(10.0);
            ui.checkbox(&mut include, "Include subfolders")
        })
        .inner
        .on_hover_text("Also show the photos in the folders inside the open one");
    if toggle.changed() {
        app.settings.include_subfolders = include;
        if let Some(folder) = app.settings.last_folder.clone() {
            app.open(folder);
        }
    }
}

fn add_current(ui: &mut Ui, app: &mut CullerApp) {
    let folder = app.settings.last_folder.clone();
    let is_favorite = folder.as_deref().is_some_and(|open| app.is_favorite(open));
    let text = match is_favorite {
        // Without the word folder, which could sound like deleting it. It has to
        // fit in the narrowest panel.
        true => "Remove favorite",
        false => "Add current folder",
    };
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        let button = ui.add_enabled(folder.is_some(), egui::Button::new(text));
        if let Some(folder) = folder
            && is_single_click(&button)
        {
            app.toggle_favorite(&folder);
        }
    });
    ui.add_space(6.0);
}

/// The second click of a double click would take back what the first did, or do
/// it to what has taken the place of the first.
fn is_single_click(response: &Response) -> bool {
    response.clicked() && !response.double_clicked() && !response.triple_clicked()
}

fn tree(ui: &mut Ui, app: &mut CullerApp) {
    let tab = app.settings.tab;
    let rows = app.tree.rows(tab, &app.settings.favorites);
    let mut action = None;
    let mut area = ScrollArea::vertical().id_salt(tab).auto_shrink(false);
    let height = ui.available_height();
    let open = app.settings.last_folder.as_deref();
    let kept = open.and_then(|open| app.panel.keep(tab, &rows, height, open));
    if let Some(offset) = app.panel.target(tab, &rows, height).or(kept) {
        area = area.vertical_scroll_offset(offset);
    }
    let output = area.show_rows(ui, ROW, rows.len(), |ui, range| {
        let top = ui.max_rect().top() - range.start as f32 * ROW;
        let mut root = rows[..range.start].iter().rev().find_map(top_folder);
        for row in &rows[range] {
            root = top_folder(row).or(root);
            show_row(ui, app, root, row, &mut action);
        }
        move_favorite(ui, app, &rows, top);
        if let Some(at) = app.drag.at() {
            scroll_near_edge(ui, at, reach(ui, app));
        }
    });
    let offset = output.state.clamped_offset().y;
    app.panel.offsets.insert(tab, offset);
    match action.filter(|_| !app.is_dismissing) {
        Some(Action::Open(path)) => app.open(path),
        Some(Action::Expand(path, is_open)) => app.tree.set_open(&path, is_open),
        Some(Action::Pin(path)) => app.toggle_favorite(&path),
        Some(Action::Locate(path)) => app.locate_favorite(path),
        Some(Action::New(root, parent)) => {
            app.note_closed(ui.ctx());
            app.new_folder_in_row(root, parent);
        }
        Some(Action::Shift(path, is_down)) => app.shift_favorite(&path, is_down),
        None => {}
    }
}

/// The path of `row`, if it is at the top of the tree.
fn top_folder(row: &Row) -> Option<&Path> {
    match row {
        Row::Folder { path, depth: 0, .. } => Some(path),
        _ => None,
    }
}

/// Shows where the favorite being dragged would go, and moves it there when it
/// is let go. `top` is where the first row is.
fn move_favorite(ui: &mut Ui, app: &mut CullerApp, rows: &[Row], top: f32) {
    let Some(mut moving) = app.panel.moving.take() else {
        return;
    };
    let is_it = |row: &&Row| top_folder(row) == Some(&moving.favorite);
    let Some(row) = rows.iter().find(is_it) else {
        return;
    };
    if app.settings.tab != Tab::Favorites {
        return;
    }
    let (pointer, is_down, is_canceled) = ui.input(|input| {
        let is_canceled = input.key_pressed(Key::Escape);
        let pointer = &input.pointer;
        match first_release(input) {
            Some((at, _)) => (Some(at), false, is_canceled),
            None => (pointer.latest_pos(), pointer.any_down(), is_canceled),
        }
    });
    let room = ui.clip_rect();
    // Else the favorite would go somewhere without ever having been seen there.
    moving.is_pulled |= is_down && pointer.is_some_and(|at| at.distance(moving.pressed) > PULL);
    if !moving.is_pulled {
        app.panel.moving = (is_down && !is_canceled).then_some(moving);
        return;
    }
    // Below the pointer, where the line for its place never crosses it.
    let held = pointer.map(|at| {
        let left = moving.row.left() + at.x - moving.pressed.x;
        Rect::from_min_size(pos2(left, at.y + ROW * 0.6), moving.row.size())
    });
    let reach = reach(ui, app);
    let pointer = pointer.filter(|at| reach.contains(*at));
    let place = pointer.map(|at| {
        let starts = rows.iter().enumerate();
        let starts = starts.filter(|(_, row)| matches!(row, Row::Folder { depth: 0, .. }));
        let mut starts: Vec<_> = starts.map(|(index, _)| index as f32 * ROW).collect();
        starts.push(rows.len() as f32 * ROW);
        let place = place_at(&starts, at.y - top);
        (place, top + starts[place])
    });
    if is_canceled || !is_down {
        if let Some((place, _)) = place.filter(|_| !is_canceled) {
            move_to(&mut app.settings.favorites, &moving.favorite, place);
        }
        return;
    }
    app.panel.moving = Some(moving);
    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    // Above everything, also outside the panel.
    let layer = LayerId::new(Order::Tooltip, ui.scope_id().with("held"));
    let line = ui.max_rect().x_range().shrink(6.0);
    let mut above = ui.new_child(UiBuilder::new().layer_id(layer));
    above.set_clip_rect(ui.ctx().content_rect());
    if let Some(held) = held {
        show_held(&mut above, app, held, row);
    }
    if let Some((_, y)) = place {
        let y = y.clamp(room.top() + 1.0, room.bottom() - 1.0);
        let stroke = Stroke::new(2.0, theme::ACCENT);
        above.painter().hline(line, y, stroke);
    }
    if let Some(at) = pointer {
        scroll_near_edge(ui, at, reach);
    }
}

/// Where what is held is still for the list: also a little above and below it, but
/// not on the filters.
fn reach(ui: &Ui, app: &CullerApp) -> Rect {
    let room = ui.clip_rect().expand2(vec2(0.0, ROW));
    match app.has_more_filters() {
        true => room.with_max_y(room.bottom() - ROW),
        false => room,
    }
}

/// Scrolls the list while something is held at its top or bottom.
fn scroll_near_edge(ui: &Ui, at: Pos2, reach: Rect) {
    let room = ui.clip_rect();
    if !reach.contains(at) {
        return;
    }
    let part = pull_at(at.y, room.top(), room.bottom());
    if part != 0.0 {
        let time = ui.input(|input| input.stable_dt.min(0.1));
        let delta = vec2(0.0, -part * SPEED * time);
        ui.scroll_with_delta_animation(delta, ScrollAnimation::none());
        ui.ctx().request_repaint();
    }
}

/// How fast the list is to scroll for a pointer at `y`: from -1, up, to 1.
fn pull_at(y: f32, top: f32, bottom: f32) -> f32 {
    let up = (top + EDGE - y) / EDGE;
    let down = (y - bottom + EDGE) / EDGE;
    down.clamp(0.0, 1.0) - up.clamp(0.0, 1.0)
}

/// A dim copy of the row that is being dragged.
fn show_held(ui: &mut Ui, app: &mut CullerApp, rect: Rect, row: &Row) {
    let Some(folder) = Folder::of(row, None, rect) else {
        return;
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(4), theme::SELECTED);
    ui.set_opacity(0.8);
    show_icon(ui, app, rect, &folder);
    show_names(ui, rect, &folder, rect.right() - 8.0);
}

/// Before which item something let go at `y` goes. The items begin at `starts`,
/// and the last one of these is the end of all.
fn place_at(starts: &[f32], y: f32) -> usize {
    let middles = starts.windows(2).map(|ends| (ends[0] + ends[1]) / 2.0);
    middles.take_while(|middle| *middle < y).count()
}

/// Moves `item` before the one that is now at `place`.
fn move_to<T: PartialEq>(list: &mut Vec<T>, item: &T, place: usize) {
    if let Some(from) = list.iter().position(|other| other == item) {
        let item = list.remove(from);
        let place = if from < place { place - 1 } else { place };
        list.insert(place.min(list.len()), item);
    }
}

/// Adds folders dropped on the favorites, or on their tab from another one.
fn take_drop(ui: &Ui, app: &mut CullerApp, panel: Rect, favorites_tab: Rect) {
    let Some(at) = app.panel.drag_at else {
        return;
    };
    let is_current = app.settings.tab == Tab::Favorites;
    let target = if is_current { panel } else { favorites_tab };
    if !target.contains(at) {
        return;
    }
    let dropped = std::mem::take(&mut app.panel.dropped);
    if dropped.is_empty() {
        let stroke = Stroke::new(2.0, theme::ACCENT);
        let painter = ui.painter();
        painter.rect_stroke(target, CornerRadius::same(3), stroke, StrokeKind::Inside);
    } else {
        app.settings.tab = Tab::Favorites;
        app.tree.check_dropped(dropped);
    }
}

/// The menu of a folder on right click. True if it is to be added to the
/// favorites or removed from them.
pub fn menu(response: &Response, folder: &Path, is_favorite: bool) -> bool {
    let shown = egui::Popup::context_menu(response).show(|ui| {
        let is_clicked = ui.button(favorite_text(is_favorite)).clicked();
        copy_path(ui, folder);
        is_clicked
    });
    shown.is_some_and(|shown| shown.inner)
}

/// The menu of a row.
fn row_menu(
    response: &Response,
    folder: &Folder<'_>,
    is_favorite: bool,
    new_folders: &mut NewFolders,
) -> Option<Action> {
    let shown = egui::Popup::context_menu(response).show(|ui| {
        let new = new_folder_in(ui, folder, new_folders);
        let is_clicked = ui.button(favorite_text(is_favorite)).clicked();
        copy_path(ui, folder.path);
        new.or(is_clicked.then(|| Action::Pin(folder.path.to_owned())))
    });
    shown.and_then(|shown| shown.inner)
}

fn new_folder_in(ui: &mut Ui, folder: &Folder<'_>, new_folders: &mut NewFolders) -> Option<Action> {
    let why_not = folder.absence.map(Absence::text);
    let is_clicked = new_folder::entry(ui, new_folders, "New folder", Some(folder.path), why_not);
    let root = folder.root.unwrap_or(folder.path);
    is_clicked.then(|| Action::New(root.to_owned(), folder.path.to_owned()))
}

/// The menu of a favorite in its own tab.
fn favorite_menu(
    response: &Response,
    folder: &Folder<'_>,
    new_folders: &mut NewFolders,
    favorites: &[PathBuf],
) -> Option<Action> {
    let shown = egui::Popup::context_menu(response).show(|ui| {
        let path = || folder.path.to_owned();
        let mut action = None;
        if folder.absence == Some(Absence::Folder) && ui.button("Locate folder…").clicked() {
            action = Some(Action::Locate(path()));
        }
        action = new_folder_in(ui, folder, new_folders).or(action);
        if ui.button(favorite_text(true)).clicked() {
            action = Some(Action::Pin(path()));
        }
        let ends = [favorites.first(), favorites.last()];
        for (text, end, is_down) in [("Move up", ends[0], false), ("Move down", ends[1], true)] {
            let can_move = end.is_some_and(|end| end != folder.path);
            let button = ui.add_enabled(can_move, egui::Button::new(text));
            if button.clicked() {
                action = Some(Action::Shift(path(), is_down));
            }
        }
        copy_path(ui, folder.path);
        action
    });
    shown.and_then(|shown| shown.inner)
}

pub fn copy_path(ui: &mut Ui, folder: &Path) {
    if ui.button("Copy path").clicked() {
        ui.copy_text(folder.to_string_lossy().into_owned());
    }
}

fn favorite_text(is_favorite: bool) -> &'static str {
    match is_favorite {
        true => "Remove from favorites",
        false => "Add to favorites",
    }
}

fn show_row(
    ui: &mut Ui,
    app: &mut CullerApp,
    root: Option<&Path>,
    row: &Row,
    action: &mut Option<Action>,
) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    match row {
        Row::Note { text, depth } => {
            let left = left_of(rect, *depth);
            let room = Rect::from_min_max(pos2(left, rect.top()), rect.max - vec2(6.0, 0.0));
            let label = RichText::new(text).small().color(theme::WEAK_TEXT);
            ui.put(room, Label::new(label).truncate());
            response.on_hover_text(text);
        }
        Row::Folder { .. } => {
            if let Some(folder) = Folder::of(row, root, rect) {
                show_folder(ui, app, rect, &folder, action);
            }
        }
    }
}

/// Where the icon is. The arrow is before it.
fn left_of(rect: Rect, depth: usize) -> f32 {
    // Deep folders still show a part of their name.
    let indent = (depth as f32 * INDENT).min(rect.width() * 0.4);
    rect.left() + 22.0 + indent
}

#[derive(Clone, Copy)]
struct Folder<'a> {
    path: &'a Path,
    /// The one at the top of the tree that it is in.
    root: Option<&'a Path>,
    name: &'a str,
    parent: Option<&'a str>,
    is_top: bool,
    is_open: bool,
    can_open: bool,
    absence: Option<Absence>,
    left: f32,
}

impl<'a> Folder<'a> {
    /// `None` if `row`, which is at `rect`, is not one.
    fn of(row: &'a Row, root: Option<&'a Path>, rect: Rect) -> Option<Self> {
        let Row::Folder {
            path,
            name,
            parent,
            depth,
            is_open,
            can_open,
            absence,
        } = row
        else {
            return None;
        };
        Some(Self {
            path,
            root,
            name,
            parent: parent.as_deref(),
            is_top: *depth == 0,
            is_open: *is_open,
            can_open: *can_open,
            absence: *absence,
            left: left_of(rect, *depth),
        })
    }
}

/// The icon, with an X if the folder is not there though its drive is.
fn show_icon(ui: &Ui, app: &mut CullerApp, rect: Rect, folder: &Folder<'_>) {
    let middle = pos2(folder.left + icon::SMALL / 2.0, rect.center().y);
    let is_gone = folder.absence.is_some();
    icon::show(ui, app, folder.path, middle, icon::SMALL, is_gone);
    if folder.absence == Some(Absence::Folder) {
        marks::missing(ui.painter(), middle, icon::SMALL);
    }
}

/// Says at the right of the row that the drive is not connected, unless the
/// star `has_pin` is there. The name gets the same room in both cases, so that
/// it stays as it is under the pointer. Returns where that ends.
fn show_note(ui: &Ui, rect: Rect, folder: &Folder<'_>, has_pin: bool) -> f32 {
    let painter = ui.painter();
    let layout = |text: &str, font| {
        let text = text.to_owned();
        painter.layout_no_wrap(text, font, theme::WEAK_TEXT)
    };
    let note = layout(NOT_CONNECTED, theme::small());
    let right = rect.right() - 8.0;
    let left = right - note.size().x;
    let name = layout(folder.name, theme::body()).size().x;
    let parent = folder.parent.map_or(0.0, |parent| {
        layout(&format!("in {parent}"), theme::small()).size().x + 8.0
    });
    if name_start(folder) + name + parent + 10.0 <= left {
        if !has_pin {
            let at = pos2(left, rect.center().y - note.size().y / 2.0);
            painter.galley(at, note, theme::WEAK_TEXT);
        }
        return left - 10.0;
    }
    if !has_pin {
        let at = pos2(rect.right() - 14.0, rect.center().y);
        marks::unplugged(painter, at, theme::WEAK_TEXT);
    }
    rect.right() - 26.0
}

fn name_start(folder: &Folder<'_>) -> f32 {
    folder.left + icon::SMALL + 6.0
}

fn show_folder(
    ui: &mut Ui,
    app: &mut CullerApp,
    rect: Rect,
    folder: &Folder<'_>,
    action: &mut Option<Action>,
) {
    let coming = app.new_folder.name_of(folder.path).map(str::to_owned);
    let name = coming.as_deref().unwrap_or(folder.name);
    let folder = &Folder { name, ..*folder };
    let path = folder.path;
    let is_selected = app.settings.last_folder.as_deref() == Some(path);
    let is_pinned = app.is_favorite(path);
    let moving = app.panel.moving.as_ref().filter(|moving| moving.is_pulled);
    let is_moving = moving.is_some_and(|moving| moving.favorite == path) && folder.is_top;
    let is_hovered = ui.rect_contains_pointer(rect) && moving.is_none() && !app.drag.is_on();
    let can_move = folder.is_top && app.settings.tab == Tab::Favorites;

    let sense = match can_move {
        true => Sense::click_and_drag(),
        false => Sense::click(),
    };
    // By what it is, not where: rows can move while a menu is open or a button is
    // down. Among the favorites, a folder can also be inside another one.
    let id = ui.scope_id().with((folder.root, path));
    let response = ui.interact(rect, id, sense);
    response.widget_info(|| {
        let text = match folder.absence {
            Some(absence) => format!("{name}: {}", absence.text()),
            None => name.to_owned(),
        };
        WidgetInfo::selected(Role::ListBoxOption, true, is_selected, text)
    });
    if can_move && response.drag_started_by(egui::PointerButton::Primary) {
        let pressed = ui.input(|input| input.pointer.press_origin());
        app.panel.moving = pressed.map(|pressed| Moving {
            favorite: path.to_owned(),
            pressed,
            row: rect,
            is_pulled: false,
        });
    }
    if can_move && response.hovered() && app.settings.favorites.len() > 1 {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
    let fill = match (is_selected, is_hovered || is_moving) {
        (true, _) => Some(theme::SELECTED),
        (false, true) => Some(theme::HOVERED),
        (false, false) => None,
    };
    if let Some(fill) = fill {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
    }
    if is_selected {
        let bar = Rect::from_min_size(rect.min, vec2(3.0, rect.height()));
        ui.painter()
            .rect_filled(bar, CornerRadius::ZERO, theme::ACCENT);
    }
    marks::focus_ring(ui, rect, &response);
    let is_target = app.drag_over(ui, rect, path, folder.absence);
    if is_target == Some(true) {
        drag::mark_target(ui.painter(), rect);
    }
    // Also the one that the photos are in, for what is below it.
    if is_target.is_some()
        && folder.can_open
        && !folder.is_open
        && folder.absence.is_none()
        && app.drag.has_rested(ui.ctx(), folder.root, path)
    {
        app.tree.set_open(path, true);
    }

    show_icon(ui, app, rect, folder);
    if let Some(root) = folder.root
        && !folder.is_top
        && app
            .new_folder
            .is_field_at(&Place::Row { root: root.into() }, path)
    {
        let start = pos2(name_start(folder) - 4.0, rect.top() + 1.0);
        let place = Rect::from_min_max(start, rect.max - vec2(5.0, 1.0));
        return new_folder::field(ui, app, place, theme::body());
    }
    let has_pin = is_hovered || response.has_focus();
    let right = match folder.absence {
        Some(Absence::Drive) => show_note(ui, rect, folder, has_pin),
        _ => rect.right() - if has_pin { 26.0 } else { 8.0 },
    };
    let is_short = show_names(ui, rect, folder, right);

    if folder.can_open {
        let center = pos2(folder.left - 10.0, rect.center().y);
        let area = Rect::from_center_size(center, vec2(20.0, ROW));
        let arrow = ui.interact(area, id.with("arrow"), Sense::CLICK);
        let verb = if folder.is_open { "Close" } else { "Open" };
        arrow.widget_info(|| {
            WidgetInfo::labeled(Role::Button, true, format!("{verb} the folder {name}"))
        });
        let color = if arrow.hovered() {
            Color32::WHITE
        } else {
            theme::WEAK_TEXT
        };
        marks::chevron(ui.painter(), center, folder.is_open, color);
        if arrow.clicked() {
            *action = Some(Action::Expand(path.to_owned(), !folder.is_open));
        }
    }
    if has_pin {
        let center = pos2(rect.right() - 14.0, rect.center().y);
        let area = Rect::from_center_size(center, vec2(22.0, ROW));
        let pin = ui.interact(area, id.with("pin"), Sense::CLICK);
        let text = favorite_text(is_pinned);
        pin.widget_info(|| WidgetInfo::labeled(Role::Button, true, text));
        let color = if pin.hovered() {
            Color32::WHITE
        } else {
            theme::WEAK_TEXT
        };
        marks::pin(ui.painter(), center, is_pinned, color);
        if is_single_click(&pin.on_hover_text(text)) {
            *action = Some(Action::Pin(path.to_owned()));
        }
    }
    if can_move {
        let favorites = &app.settings.favorites;
        let chosen = favorite_menu(&response, folder, &mut app.new_folder, favorites);
        *action = chosen.or(action.take());
    } else {
        let chosen = row_menu(&response, folder, is_pinned, &mut app.new_folder);
        *action = chosen.or(action.take());
    }
    if response.double_clicked() && folder.can_open {
        *action = Some(Action::Expand(path.to_owned(), !folder.is_open));
    } else if response.clicked() && !is_selected && folder.absence.is_none() {
        *action = Some(Action::Open(path.to_owned()));
    }
    let is_favorite = app.settings.tab == Tab::Favorites && folder.is_top;
    let mut tip = Vec::new();
    if let Some(absence) = folder.absence {
        tip.push(absence.text().to_owned());
    }
    if is_favorite || folder.absence.is_some() {
        tip.push(path.to_string_lossy().into_owned());
    } else if is_short {
        tip.push(name.to_owned());
    }
    if !tip.is_empty() {
        response.on_hover_text(tip.join("\n"));
    }
}

/// Shows the name, and if there is one, the parent after it, up to `right`.
/// Returns whether the name had to be shortened.
fn show_names(ui: &Ui, rect: Rect, folder: &Folder<'_>, right: f32) -> bool {
    let left = name_start(folder);
    let room = (right - left).max(0.0);
    let (name_color, parent_color) = match folder.absence {
        Some(_) => (theme::DIMMED, theme::DIMMED),
        None => (theme::TEXT, theme::WEAK_TEXT),
    };
    let font = theme::body();
    let at = pos2(left, rect.center().y);
    let show = |at, text: String, font, color| {
        let painter = ui.painter();
        painter.text(at, Align2::LEFT_CENTER, text, font, color)
    };
    // The parent is there to tell two apart, so it gets some room in any case.
    let parent = folder.parent.map(|parent| {
        let text = format!("in {parent}");
        marks::shorten(ui, &text, &theme::small(), room * 0.45)
    });
    let width = |text: &String| {
        let painter = ui.painter();
        let text = painter.layout_no_wrap(text.clone(), theme::small(), parent_color);
        text.size().x + 8.0
    };
    let name_room = room - parent.as_ref().map_or(0.0, width);
    let shown = marks::shorten(ui, folder.name, &font, name_room);
    let is_short = shown != folder.name;
    let name = show(at, shown, font, name_color);
    if let Some(parent) = parent {
        let at = pos2(name.right() + 8.0, at.y + 0.5);
        show(at, parent, theme::small(), parent_color);
    }
    is_short
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_favorite_goes_where_it_is_let_go() {
        // Three rows, the second one with two more below it.
        let starts = [0.0, 22.0, 88.0, 110.0];
        for (y, place) in [
            (-5.0, 0),
            (10.0, 0),
            (12.0, 1),
            (50.0, 1),
            (60.0, 2),
            (500.0, 3),
        ] {
            assert_eq!(place_at(&starts, y), place, "{y}");
        }
        let moved = |item, place| {
            let mut list = vec!['a', 'b', 'c', 'd'];
            move_to(&mut list, &item, place);
            String::from_iter(list)
        };
        assert_eq!(moved('a', 0), "abcd");
        assert_eq!(moved('a', 1), "abcd");
        assert_eq!(moved('a', 2), "bacd");
        assert_eq!(moved('a', 4), "bcda");
        assert_eq!(moved('d', 0), "dabc");
        assert_eq!(moved('x', 0), "abcd");
    }

    #[test]
    fn the_list_scrolls_near_its_ends() {
        let pull = |y| pull_at(y, 100.0, 500.0);
        assert_eq!((pull(300.0), pull(100.0), pull(500.0)), (0.0, -1.0, 1.0));
        assert_eq!((pull(90.0), pull(510.0)), (-1.0, 1.0));
        assert!((-1.0..0.0).contains(&pull(110.0)) && pull(490.0) < 1.0);
    }

    #[test]
    fn the_opened_folder_is_brought_into_view() {
        let row = |path: String, depth| Row::Folder {
            name: path.clone(),
            path: path.into(),
            parent: None,
            depth,
            is_open: false,
            can_open: true,
            absence: None,
        };
        // The same folder below two others.
        let mut rows = vec![row("/a".into(), 0), row("/a/x".into(), 1)];
        rows.extend((0..50).map(|i| row(format!("/a/{i}"), 1)));
        rows.extend([row("/a/b".into(), 0), row("/a/x".into(), 1)]);
        let mut panel = PanelState::default();
        assert_eq!(panel.target(Tab::Places, &rows, 220.0), None);
        panel.scroll_to("/a".into(), "/a/x".into());
        assert_eq!(
            panel.target(Tab::Places, &rows, 220.0),
            None,
            "it is in view"
        );
        panel.scroll_to("/a/b".into(), "/a/x".into());
        let end = rows.len() as f32 * ROW - 220.0;
        assert_eq!(panel.target(Tab::Places, &rows, 220.0), Some(end));
        assert_eq!(
            panel.target(Tab::Places, &rows, 220.0),
            None,
            "once is enough"
        );
        panel.offsets.insert(Tab::Places, end);
        panel.scroll_to("/a".into(), "/a/10".into());
        assert_eq!(panel.target(Tab::Places, &rows, 220.0), Some(10.0 * ROW));
        // One that is not listed yet is waited for.
        panel.scroll_to("/a".into(), "/a/new".into());
        assert_eq!(panel.target(Tab::Places, &rows, 220.0), None);
        rows.insert(1, row("/a/new".into(), 1));
        assert_eq!(panel.target(Tab::Places, &rows, 220.0), Some(0.0));
    }
}
