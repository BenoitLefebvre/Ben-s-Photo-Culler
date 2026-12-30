//! The left panel: the tree of folders.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align2, CornerRadius, Rect, RichText, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2, vec2,
};

use super::marks;
use crate::app::CullerApp;
use crate::theme;
use crate::tree::Row;

const ROW: f32 = 22.0;
const INDENT: f32 = 14.0;

enum Action {
    Open(PathBuf),
    Expand(PathBuf, bool),
    Pin(PathBuf),
}

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    let mut include = app.settings.include_subfolders;
    let toggle = ui
        .horizontal(|ui| {
            ui.set_height(30.0);
            ui.add_space(10.0);
            ui.checkbox(&mut include, "Include subfolders")
        })
        .inner
        .on_hover_text("Also show the photos in the folders inside the selected one");
    if toggle.changed() {
        app.settings.include_subfolders = include;
        if let Some(folder) = app.settings.last_folder.clone() {
            app.open(folder);
        }
    }

    let rows = app.tree.rows(&app.settings.favorites);
    let mut action = None;
    ui.spacing_mut().item_spacing.y = 0.0;
    ScrollArea::vertical()
        .auto_shrink(false)
        .show_rows(ui, ROW, rows.len(), |ui, range| {
            for index in range {
                show_row(ui, app, index, &rows[index], &mut action);
            }
        });
    match action {
        Some(Action::Open(path)) => app.open(path),
        Some(Action::Expand(path, is_open)) => app.tree.set_open(&path, is_open),
        Some(Action::Pin(path)) => {
            let favorites = &mut app.settings.favorites;
            match favorites.iter().position(|other| *other == path) {
                Some(index) => {
                    favorites.remove(index);
                }
                None => favorites.push(path),
            }
        }
        None => {}
    }
}

fn show_row(ui: &mut Ui, app: &CullerApp, index: usize, row: &Row, action: &mut Option<Action>) {
    let size = vec2(ui.available_width(), ROW);
    match row {
        Row::Section(title) => {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let at = pos2(rect.left() + 10.0, rect.bottom() - 4.0);
            let painter = ui.painter();
            painter.text(
                at,
                Align2::LEFT_BOTTOM,
                title,
                theme::small(),
                theme::WEAK_TEXT,
            );
        }
        Row::Note { text, depth } => {
            let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
            let left = left_of(rect, *depth);
            let room = Rect::from_min_max(pos2(left, rect.top()), rect.max - vec2(6.0, 0.0));
            let label = RichText::new(text).small().color(theme::WEAK_TEXT);
            ui.put(room, egui::Label::new(label).truncate());
            response.on_hover_text(text);
        }
        Row::Folder {
            path,
            name,
            depth,
            is_open,
            can_open,
        } => {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let folder = Folder {
                path,
                name,
                is_open: *is_open,
                can_open: *can_open,
                left: left_of(rect, *depth),
            };
            show_folder(ui, app, index, rect, &folder, action);
        }
    }
}

/// Where the name starts. The arrow is before it.
fn left_of(rect: Rect, depth: usize) -> f32 {
    // Deep folders still show a part of their name.
    let indent = (depth as f32 * INDENT).min(rect.width() * 0.45);
    rect.left() + 24.0 + indent
}

struct Folder<'a> {
    path: &'a Path,
    name: &'a str,
    is_open: bool,
    can_open: bool,
    left: f32,
}

fn show_folder(
    ui: &mut Ui,
    app: &CullerApp,
    index: usize,
    rect: Rect,
    folder: &Folder<'_>,
    action: &mut Option<Action>,
) {
    let Folder { path, name, .. } = *folder;
    let is_selected = app.settings.last_folder.as_deref() == Some(path);
    let is_pinned = app.settings.favorites.iter().any(|other| other == path);
    let is_hovered = ui.rect_contains_pointer(rect);

    let response = ui.interact(rect, ui.scope_id().with(("folder", index)), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::ListBoxOption, true, is_selected, name));
    let fill = match (is_selected, is_hovered) {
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

    let has_pin = is_hovered || response.has_focus();
    let right = rect.right() - if has_pin { 26.0 } else { 8.0 };
    let font = theme::body();
    let shown = marks::shorten(ui, name, &font, right - folder.left);
    let is_short = shown != name;
    let at = pos2(folder.left, rect.center().y);
    ui.painter()
        .text(at, Align2::LEFT_CENTER, shown, font, theme::TEXT);

    if folder.can_open {
        let center = pos2(folder.left - 11.0, rect.center().y);
        let area = Rect::from_center_size(center, vec2(20.0, ROW));
        let arrow = ui.interact(area, ui.scope_id().with(("arrow", index)), Sense::CLICK);
        let verb = if folder.is_open { "Close" } else { "Open" };
        arrow.widget_info(|| {
            WidgetInfo::labeled(Role::Button, true, format!("{verb} the folder {name}"))
        });
        let color = if arrow.hovered() {
            egui::Color32::WHITE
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
        let pin = ui.interact(area, ui.scope_id().with(("pin", index)), Sense::CLICK);
        let text = if is_pinned {
            "Remove from favorites"
        } else {
            "Add to favorites"
        };
        pin.widget_info(|| WidgetInfo::labeled(Role::Button, true, text));
        let color = if pin.hovered() {
            egui::Color32::WHITE
        } else {
            theme::WEAK_TEXT
        };
        marks::pin(ui.painter(), center, is_pinned, color);
        if pin.on_hover_text(text).clicked() {
            *action = Some(Action::Pin(path.to_owned()));
        }
    }
    if response.double_clicked() && folder.can_open {
        *action = Some(Action::Expand(path.to_owned(), !folder.is_open));
    } else if response.clicked() && !is_selected {
        *action = Some(Action::Open(path.to_owned()));
    }
    if is_short {
        response.on_hover_text(name);
    }
}
