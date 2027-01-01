//! The menu of the selected photos, or of the one under the pointer. It opens on
//! right click and from a button.

use culler_core::PhotoId;
use eframe::egui::containers::menu::{MenuConfig, SubMenuButton};
use eframe::egui::{
    Button, Frame, Id, Key, Label, Modal, Popup, PopupCloseBehavior, Response, RichText,
    ScrollArea, Stroke, TextWrapMode, Ui, vec2,
};

use super::status::{count, plural};
use super::{burst, clocks, compare, files, marks, rename};
use crate::app::CullerApp;
use crate::app::open_in::App;
use crate::command::Command;
use crate::theme;
use crate::words::said;

/// How many apps are in view at most. The others are reached by scrolling.
const ROWS: f32 = 10.0;
const LIST_WIDTH: f32 = 230.0;

/// Opens the menu on a right click on a photo. `photos` tells which ones it is
/// about. That can take long, and this is called for each photo in each frame.
pub fn on_right_click(
    response: &Response,
    app: &mut CullerApp,
    photos: impl FnOnce(&CullerApp) -> Vec<PhotoId>,
) {
    if response.secondary_clicked() {
        app.begin_photo_menu(photos(app));
    }
    show(Popup::context_menu(response), app, false);
}

/// The same on the large photo, where the numbers on it can be chosen too.
pub fn on_large_photo(
    response: &Response,
    app: &mut CullerApp,
    photos: impl FnOnce(&CullerApp) -> Vec<PhotoId>,
) {
    if response.secondary_clicked() {
        app.begin_photo_menu(photos(app));
    }
    show(Popup::context_menu(response), app, true);
}

/// The button with the same menu, for the photo that is shown, for all that are
/// compared, or for the selected ones.
pub fn button(ui: &mut Ui, app: &mut CullerApp) {
    let name = "Open in another app, and more";
    let button = marks::button(ui, vec2(28.0, 22.0), name, false, |painter, at, color| {
        marks::hand_over(painter, at, Stroke::new(1.4, color));
    });
    if button.clicked() {
        // After a click, a key is for the photos again.
        button.surrender_focus();
        app.begin_photo_menu(app.photos_for_menu());
    }
    show(Popup::menu(&button), app, false);
}

fn show(popup: Popup<'_>, app: &mut CullerApp, has_counters: bool) {
    let (id, ctx) = (popup.get_id(), popup.ctx().clone());
    let shown = popup.show(|ui| {
        app.update_photo_menu();
        let menu = &app.open_in.menu;
        if menu.photos.is_empty() && !menu.is_without {
            return ui.close();
        }
        contents(ui, app, has_counters);
    });
    let is_closed = shown.is_some() && !Popup::is_id_open(&ctx, id);
    // A click beside it is dealt with already.
    if is_closed && !app.is_dismissing {
        app.note_closed(&ctx);
    }
}

fn contents(ui: &mut Ui, app: &mut CullerApp, has_counters: bool) {
    let photos = app.open_in.menu.photos.clone();
    let left_out = app.left_out(&photos);
    let text = match photos.len() {
        0 => "No photo selected".to_owned(),
        many => format!("{}{left_out}", plural(many, "photo")),
    };
    ui.add(Label::new(RichText::new(text).small().color(theme::WEAK_TEXT)).extend());

    ui.add_enabled_ui(!photos.is_empty(), |ui| {
        SubMenuButton::new("Open in")
            .config(stays_open())
            .ui(ui, |ui| apps(ui, app));
        if ui.button(said("Show in Finder")).clicked() {
            app.show_in_finder();
        }
        compare::entry(ui, app, &photos);
        ui.separator();
        names(ui, app, &photos);
        ui.separator();
        rename::entry(ui, app, &photos);
        clocks::same_moment(ui, app, &photos);
    });
    if has_counters {
        ui.separator();
        SubMenuButton::new("Counters")
            .config(stays_open())
            .ui(ui, |ui| burst::options(ui, app));
    }
    ui.separator();
    files::entries(ui, app, &photos);
}

/// For menus in which more than one thing may be clicked.
pub fn stays_open() -> MenuConfig {
    MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside)
}

/// The apps that open the photos.
fn apps(ui: &mut Ui, app: &mut CullerApp) {
    ui.set_width(LIST_WIDTH);
    let row = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
    let height = ROWS * row;
    // What is found later moves nothing.
    let shrinks = !app.open_in.menu.has_waited;
    let mut chosen = None;
    ScrollArea::vertical()
        .max_height(height)
        .auto_shrink([false, shrinks])
        .show(ui, |ui| {
            let weak = |ui: &mut Ui, text: &str| {
                let text = RichText::new(text).color(theme::WEAK_TEXT);
                ui.add(Label::new(text).wrap());
            };
            let Some(apps) = &app.open_in.menu.apps else {
                return weak(ui, "Looking for apps…");
            };
            let default = apps.default.iter().map(|app| (app, " (default)"));
            let plain = |app| (app, "");
            let groups = [
                default.collect::<Vec<_>>(),
                apps.recent.iter().map(plain).collect(),
                apps.others.iter().map(plain).collect(),
            ];
            let mut is_first = true;
            for group in groups.iter().filter(|group| !group.is_empty()) {
                if !std::mem::take(&mut is_first) {
                    ui.separator();
                }
                for (app, note) in group {
                    if entry(ui, app, note).clicked() {
                        chosen = Some(app.path.clone());
                    }
                }
            }
            if is_first {
                weak(ui, "No app was found that opens all of these photos.");
            }
        });
    ui.separator();
    if ui.button("Other…").clicked() {
        app.choose_other_app();
        ui.close();
    }
    if let Some(chosen) = chosen {
        app.open_in_app(chosen);
        ui.close();
    }
}

fn entry(ui: &mut Ui, app: &App, note: &str) -> Response {
    let text = format!("{}{note}", app.name);
    ui.add(Button::new(text).wrap_mode(TextWrapMode::Truncate))
}

/// `button` with the keys of `command`, if they do the same to the same photos.
/// Whoever learns them here must not change others with them.
pub fn with_keys<'a>(button: Button<'a>, command: &Command, app: &CullerApp) -> Button<'a> {
    let keys = match command {
        Command::ToggleCompare => "C",
        Command::CopyNames => "Shift+Cmd+C",
        Command::Rename => "Shift+Cmd+R",
        Command::Trash => "Cmd+Backspace",
        _ => return button,
    };
    match app.acts_on_menu(command) {
        true => button.shortcut_text(said(keys)),
        false => button,
    }
}

fn names(ui: &mut Ui, app: &mut CullerApp, photos: &[PhotoId]) {
    let names = match photos.len() {
        0 => "Copy names".to_owned(),
        1 => "Copy name".to_owned(),
        many => format!("Copy {} names", count(many)),
    };
    let without = match photos.len() {
        1 => "Copy name without extension".to_owned(),
        _ => format!("{names} without extensions"),
    };
    for (text, with_extensions) in [(names, true), (without, false)] {
        let is_usual = app.settings.copies_extensions == with_extensions;
        let mut button = Button::new(text);
        if is_usual {
            button = with_keys(button, &Command::CopyNames, app);
        }
        if ui.add(button).clicked() {
            // For the next time with the keys.
            app.settings.copies_extensions = with_extensions;
            app.copy_names(photos, with_extensions);
        }
    }
}

/// Asks before very many photos are opened.
pub fn question(ui: &Ui, app: &mut CullerApp) {
    // It comes back once the other question is answered.
    if app.quit.is_open() {
        return;
    }
    let Some(mut question) = app.open_in.question.take() else {
        return;
    };
    let was_seen = std::mem::replace(&mut question.is_seen, true);
    let frame = Frame::popup(ui.style()).inner_margin(18);
    let modal = Modal::new(Id::unique("open many photos")).frame(frame);
    let answer = modal.show(ui.ctx(), |ui| {
        ui.set_width(340.0);
        ui.add(Label::new(RichText::new(question.text()).heading()).wrap());
        ui.add_space(8.0);
        let mut answer = None;
        ui.horizontal(|ui| {
            if ui.button(RichText::new("Open").strong()).clicked() {
                answer = Some(true);
            }
            if ui.button("Cancel").clicked() {
                answer = Some(false);
            }
        });
        answer
    });
    if answer.inner.is_some() {
        app.note_closed(ui.ctx());
    }
    let is_escape = was_seen && ui.input(|input| input.key_pressed(Key::Escape));
    match answer.inner.or(is_escape.then_some(false)) {
        None => app.open_in.question = Some(question),
        Some(true) => app.open_many(question),
        Some(false) => {}
    }
}
