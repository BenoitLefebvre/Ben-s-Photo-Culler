//! What offers to make a folder, and the field for its name.

use std::path::Path;

use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::text_edit::TextEditState;
use eframe::egui::{
    Align2, Area, Button, Context, EventFilter, FontId, Frame, Id, Key, Label, Margin, Order,
    Popup, Rect, RichText, Sense, Stroke, TextEdit, Ui, UiBuilder, pos2, vec2,
};

use super::marks;
use crate::app::CullerApp;
use crate::app::new_folder::{NewFolders, field_id};
use crate::theme;

const NEW_FOLDER: &str = "New folder";
/// How wide the explanation below the field can be, and how much room it needs.
const PROBLEM: (f32, f32) = (230.0, 60.0);

/// The entry of a menu that makes a folder in `parent`. `why_not` says why that
/// is impossible, if that is known already. True if it was clicked.
pub fn entry(
    ui: &mut Ui,
    folders: &mut NewFolders,
    text: &str,
    parent: Option<&Path>,
    why_not: Option<&str>,
) -> bool {
    let why_not = match (parent, why_not) {
        (None, _) => Some("No folder is open."),
        (Some(_), Some(why_not)) => Some(why_not),
        (Some(parent), None) => folders.why_not(ui.ctx(), parent),
    };
    let entry = ui.add_enabled(why_not.is_none(), Button::new(text));
    match why_not {
        Some(why_not) => {
            entry.on_disabled_hover_text(why_not);
            false
        }
        None => entry.clicked(),
    }
}

/// The entry for the open folder, in the menu of a tab.
pub fn entry_for_open(ui: &mut Ui, app: &mut CullerApp) -> bool {
    let open = app.settings.last_folder.clone();
    let text = open.as_deref().map_or(NEW_FOLDER.to_owned(), |open| {
        let name = crate::tree::name(open);
        let name = marks::shorten(ui, &name, &theme::body(), 160.0);
        format!("{NEW_FOLDER} in “{name}”")
    });
    let absence = open.as_deref().and_then(|open| app.tree.absence(open));
    let why_not = absence.map(|absence| absence.text());
    entry(ui, &mut app.new_folder, &text, open.as_deref(), why_not)
}

/// The menu of all in `room` that is not a photo or a folder. To be called
/// before those are drawn: they take the clicks on them.
pub fn on_empty_space(ui: &Ui, app: &mut CullerApp, room: Rect) {
    if !app.can_make_tile() {
        return;
    }
    let id = Id::unique("empty part of the grid");
    let response = ui.interact(room, id, Sense::CLICK);
    let open = app.settings.last_folder.clone();
    let absence = open.as_deref().and_then(|open| app.tree.absence(open));
    let why_not = absence.map(|absence| absence.text());
    let shown = Popup::context_menu(&response).show(|ui| {
        let folders = &mut app.new_folder;
        entry(ui, folders, NEW_FOLDER, open.as_deref(), why_not)
    });
    if shown.is_some_and(|shown| shown.inner) {
        app.note_closed(ui.ctx());
        app.new_folder_in_grid();
    }
}

/// The field for the name of the folder that was just made, in `rect`.
pub fn field(ui: &mut Ui, app: &mut CullerApp, rect: Rect, font: FontId) {
    let Some(naming) = &mut app.new_folder.naming else {
        return;
    };
    let id = field_id();
    if naming.wants_focus && ui.input(|input| input.pointer.any_click()) {
        // The click in the menu would take the keyboard away again.
        ui.ctx().request_repaint();
    } else if std::mem::take(&mut naming.wants_focus) {
        ui.memory_mut(|memory| memory.request_focus(id));
        if std::mem::take(&mut naming.is_new) {
            select_all(ui.ctx(), id, &naming.name);
        }
    }
    let has_keyboard = naming.can_type() && ui.memory(|memory| memory.has_focus(id));
    let field = TextEdit::singleline(&mut naming.name)
        .id(id)
        .font(font)
        .margin(Margin::symmetric(3, 1))
        .desired_width(f32::INFINITY)
        // Else it is a little too high beside the icon.
        .align(Align2::LEFT_CENTER)
        // Else egui takes the keyboard away at Escape and Tab before the letters
        // typed just before have arrived.
        .event_filter(EventFilter {
            horizontal_arrows: true,
            vertical_arrows: true,
            tab: true,
            escape: true,
        });
    // The rows and tiles after it stay where they are, however high it is.
    let mut above = ui.new_child(UiBuilder::new().max_rect(rect));
    above.spacing_mut().interact_size.y = rect.height();
    let response = above.put(rect, field);
    ui.ctx()
        .accesskit_node_builder(id, |node| node.set_label("Name of the new folder"));
    naming.is_drawn(response.rect, ui.input(|input| input.time));
    if response.changed() {
        naming.problem = None;
    }
    if let Some(problem) = &naming.problem {
        explain(ui.ctx(), response.rect, problem);
    }
    if !has_keyboard {
        return;
    }
    let is_pressed = |key| ui.input(|input| input.key_pressed(key));
    if is_pressed(Key::Escape) {
        response.surrender_focus();
        app.new_folder.naming = None;
    } else if is_pressed(Key::Enter) {
        app.take_folder_name(false);
        // Pressing Enter took it away.
        let naming = app.new_folder.naming.as_ref();
        if naming.is_some_and(|naming| naming.can_type()) {
            response.request_focus();
        }
    }
}

fn select_all(ctx: &Context, id: Id, text: &str) {
    let mut state = TextEditState::load(ctx, id).unwrap_or_default();
    let all = CCursorRange::two(CCursor::default(), CCursor::new(text.chars().count()));
    state.cursor.set_char_range(Some(all));
    state.store(ctx, id);
}

/// Says below the field, or above it at the bottom of the window, what is wrong
/// with the name.
fn explain(ctx: &Context, field: Rect, problem: &str) {
    let (width, height) = PROBLEM;
    let window = ctx.content_rect();
    let is_below = field.bottom() + height <= window.bottom();
    let (pivot, y) = match is_below {
        true => (Align2::LEFT_TOP, field.bottom() + 3.0),
        false => (Align2::LEFT_BOTTOM, field.top() - 3.0),
    };
    Area::new(Id::unique("problem with the new name"))
        .order(Order::Tooltip)
        .pivot(pivot)
        .fixed_pos(pos2(field.left(), y))
        .interactable(false)
        .show(ctx, |ui| {
            let frame = Frame::new()
                .fill(theme::SELECTED)
                .stroke(Stroke::new(1.0, theme::WARNING))
                .corner_radius(3)
                .inner_margin(Margin::symmetric(8, 5));
            frame.show(ui, |ui| {
                ui.set_max_size(vec2(width, height));
                let text = RichText::new(problem).color(theme::TEXT);
                ui.add(Label::new(text).wrap());
            });
        });
}
