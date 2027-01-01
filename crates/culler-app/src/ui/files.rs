//! The window for moving, copying and the Trash, and its entries in the menu of a
//! photo.

use culler_core::PhotoId;
use eframe::egui::{
    Button, Frame, Id, Key, Label, Modal, RadioButton, Response, RichText, Sense, Ui, vec2,
};

use super::status::{self, count, plural};
use super::{marks, message, photo_menu};
use crate::app::CullerApp;
use crate::app::files::{FileDialog, Stage, What, sizes};
use crate::command::Command;
use crate::files::How;
use crate::theme;
use crate::words::{own, trash};

const WIDTH: f32 = 460.0;
/// More lines about photos that cannot go are scrolled.
const ROWS: usize = 4;

/// For so many seconds, the button for the Trash takes no click: it could be the
/// second one of a double click, or be meant for what was there before.
const PAUSE: f64 = 0.4;

/// What the user has decided.
enum Decision {
    Cancel,
    Start,
    AddNumbers,
    ChooseFolder,
}

pub fn entries(ui: &mut Ui, app: &mut CullerApp, photos: &[PhotoId]) {
    ui.add_enabled_ui(!photos.is_empty(), |ui| {
        for (text, how) in [("Move to…", How::Move), ("Copy to…", How::Copy)] {
            if ui.button(text).clicked() {
                app.open_transfer(photos.to_vec(), how);
            }
        }
        let button = Button::new(own("Move to Trash…"));
        let button = photo_menu::with_keys(button, &Command::Trash, app);
        if ui.add(button).clicked() {
            app.open_trash(photos.to_vec());
        }
    });
    let rejects = app.rejects().count();
    let text = match rejects {
        0 => own("Move rejects to Trash…").to_owned(),
        some => format!("Move {} to {}…", plural(some, "reject"), trash()),
    };
    let button = ui.add_enabled(rejects > 0, Button::new(text));
    let button = button
        .on_hover_text("All rejected photos of this folder, whichever are selected")
        .on_disabled_hover_text("No photo of this folder is rejected.");
    if button.clicked() {
        app.open_trash_rejects();
    }
}

pub fn show(ui: &Ui, app: &mut CullerApp) {
    // It comes back once the other question is answered.
    if app.quit.is_open() {
        return;
    }
    let Some(mut dialog) = app.files.dialog.take() else {
        return;
    };
    if !app.renew_file_dialog(&mut dialog) {
        return;
    }
    app.files.dialog = Some(dialog);
    if !app.files.is_asking() {
        // Until then, it is ready or has to say something.
        ui.ctx().request_repaint_after_secs(0.05);
        return;
    }
    let Some(mut dialog) = app.files.dialog.take() else {
        return;
    };
    let was_seen = std::mem::replace(&mut dialog.is_seen, true);
    let frame = Frame::popup(ui.style()).inner_margin(18);
    let modal = Modal::new(Id::unique("move or trash photos")).frame(frame);
    let shown = modal.show(ui.ctx(), |ui| contents(ui, app, &mut dialog));
    if shown.inner.is_some() {
        app.note_closed(ui.ctx());
    }
    let is_escape = was_seen && ui.input(|input| input.key_pressed(Key::Escape));
    match shown.inner.or(is_escape.then_some(Decision::Cancel)) {
        None => {}
        Some(Decision::Cancel) => return,
        Some(Decision::Start) => {
            if app.start_files(&mut dialog) {
                return;
            }
            ui.ctx().request_repaint();
        }
        Some(Decision::AddNumbers) => {
            dialog.add_numbers();
            ui.ctx().request_repaint();
        }
        Some(Decision::ChooseFolder) => app.choose_target(&dialog),
    }
    app.files.dialog = Some(dialog);
}

/// What the question says about photos that are marked as read-only and go
/// to the Recycle Bin all the same.
fn protected(photos: usize) -> Option<String> {
    match photos {
        0 => None,
        1 => Some("1 of them is marked as read-only. It goes as well.".to_owned()),
        many => Some(format!(
            "{} of them are marked as read-only. They go as well.",
            count(many)
        )),
    }
}

fn weak(ui: &mut Ui, text: impl Into<String>) {
    let text = RichText::new(text.into()).color(theme::WEAK_TEXT);
    ui.add(Label::new(text).wrap());
}

fn warning(ui: &mut Ui, text: &str) {
    ui.horizontal_top(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(14.0, 16.0), Sense::hover());
        marks::warning(ui.painter(), rect.center(), 6.0, theme::WARNING);
        let text = RichText::new(text).color(theme::WARNING);
        ui.add(Label::new(text).wrap());
    });
}

fn contents(ui: &mut Ui, app: &CullerApp, dialog: &mut FileDialog) -> Option<Decision> {
    ui.set_width(WIDTH);
    ui.spacing_mut().item_spacing.y = 8.0;
    ui.add(Label::new(RichText::new(dialog.title()).heading()).wrap());
    which_photos(ui, dialog);
    let mut decision = None;
    if !dialog.what.is_trash() {
        ui.horizontal(|ui| {
            ui.label("To");
            let text = match &dialog.to {
                Some(_) => "Choose another folder…",
                None => "Choose the folder…",
            };
            if let Some(to) = &dialog.to {
                let name = format!("“{}”", crate::tree::name(to));
                let room = ui.available_width() - 170.0;
                ui.scope(|ui| {
                    ui.set_max_width(room);
                    let name = Label::new(RichText::new(name).strong()).truncate();
                    ui.add(name).on_hover_text(to.display().to_string());
                });
            }
            if ui.button(text).clicked() {
                decision = Some(Decision::ChooseFolder);
            }
        });
    }
    about(ui, app, dialog);
    let is_about_rejects = dialog.what == What::TrashRejects;
    if is_about_rejects {
        hidden(ui, dialog);
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        decision = decision.take().or(buttons(ui, app, dialog));
        if is_about_rejects {
            hidden_button(ui, dialog);
        }
    });
    decision
}

/// From where, how many files, and the choices.
fn which_photos(ui: &mut Ui, dialog: &mut FileDialog) {
    if let Some((chosen, all)) = dialog.choice() {
        let chosen = match chosen {
            1 => "The selected photo".to_owned(),
            many => format!("The {} selected photos", count(many)),
        };
        let place = match dialog.is_filtered {
            true => "that the filter shows",
            false => "that are shown",
        };
        let all = format!("All {} {place}", plural(all, "photo"));
        for (takes_all, text) in [(false, chosen), (true, all)] {
            let is_it = dialog.takes_all == takes_all;
            if ui.add(RadioButton::new(is_it, text)).clicked() && !is_it {
                dialog.takes_all = takes_all;
                dialog.choices_changed();
            }
        }
    }
    let sources = dialog.sources();
    if !sources.is_empty() {
        let mut text = match &dialog.about.name {
            Some(name) => format!("“{name}” from {sources}."),
            None => format!("From {sources}."),
        };
        if let Some(prepared) = dialog.prepared().filter(|_| !dialog.has_clashes()) {
            let (photos, files) = sizes(&prepared.plan);
            if files > photos {
                text += &format!(
                    " With paired files and sidecars, that is {} files.",
                    count(files)
                );
            }
        }
        weak(ui, text);
    }
    if dialog.unknown > 0 {
        let photos = plural(dialog.unknown, "photo");
        let text = format!("{photos} had not been read yet. There may be rejects among them.");
        warning(ui, &text);
    }
    if dialog.what != What::TrashRejects {
        hidden(ui, dialog);
        hidden_button(ui, dialog);
    }
}

fn hidden(ui: &mut Ui, dialog: &FileDialog) {
    let hidden = dialog.scope().hidden.len();
    if hidden == 0 {
        return;
    }
    let is_one = hidden == 1;
    let number = count(hidden);
    let text = match (dialog.what, dialog.includes_hidden, is_one) {
        (What::TrashRejects, true, true) => {
            "1 of them is not shown now: the filter, the search or a closed stack hides it.".into()
        }
        (What::TrashRejects, true, false) => format!(
            "{number} of them are not shown now: the filter, the search or closed stacks \
             hide them."
        ),
        (What::TrashRejects, false, true) => "1 more is not shown now and stays here.".into(),
        (What::TrashRejects, false, false) => {
            format!("{number} more are not shown now and stay here.")
        }
        (_, false, true) if dialog.is_copy() => {
            "1 more is hidden in a closed stack and is not copied.".into()
        }
        (_, false, false) if dialog.is_copy() => {
            format!("{number} more are hidden in closed stacks and are not copied.")
        }
        (_, false, true) => "1 more is hidden in a closed stack and stays here.".into(),
        (_, false, false) => format!("{number} more are hidden in closed stacks and stay here."),
        (_, true, true) => "This includes 1 that is hidden in a closed stack.".into(),
        (_, true, false) => format!("This includes {number} that are hidden in closed stacks."),
    };
    // Those go although the user does not see them.
    match dialog.what == What::TrashRejects && dialog.includes_hidden {
        true => warning(ui, &text),
        false => weak(ui, text),
    }
}

/// Takes the hidden ones in, or leaves them out.
fn hidden_button(ui: &mut Ui, dialog: &mut FileDialog) {
    let hidden = dialog.scope().hidden.len();
    // Without them, nothing would be left.
    if hidden == 0 || dialog.is_all_hidden() {
        return;
    }
    let button = match (dialog.includes_hidden, hidden == 1) {
        (false, true) => "Include it",
        (false, false) => "Include them",
        (true, true) => "Leave it out",
        (true, false) => "Leave them out",
    };
    if ui.button(button).clicked() {
        dialog.includes_hidden = !dialog.includes_hidden;
        dialog.choices_changed();
    }
}

/// What the user has to know before it starts.
fn about(ui: &mut Ui, app: &CullerApp, dialog: &FileDialog) {
    let about = &dialog.about;
    let to = dialog.to.as_deref().map(crate::tree::name);
    let to = to.unwrap_or_default();
    match &dialog.stage {
        Stage::Refused(problem) => return warning(ui, &message::in_place(app, problem)),
        Stage::Saving if dialog.to.is_none() && !dialog.what.is_trash() => return,
        Stage::Saving if app.library.pending_saves() > 0 => {
            return weak(ui, "Saving the ratings…");
        }
        Stage::Saving | Stage::Checking => return weak(ui, "Looking at the files…"),
        Stage::Ready(prepared) => {
            let plan = &prepared.plan;
            // Those whose name is taken can still go.
            let has_clashes = dialog.has_clashes();
            let others = plan.skipped.iter();
            let others = others.filter(|skipped| !(has_clashes && skipped.is_clash()));
            let lines = others.map(|skipped| {
                let name = crate::tree::name(&skipped.photo);
                format!("{name}: {}", skipped.reason)
            });
            let lines: Vec<String> = lines.collect();
            if has_clashes {
                let text = match prepared.clashes {
                    1 => format!("1 photo has a name that is already taken in “{to}”."),
                    many => format!(
                        "{} photos have a name that is already taken in “{to}”.",
                        count(many)
                    ),
                };
                warning(ui, &text);
            }
            if let Some(text) = protected(prepared.protected) {
                warning(ui, &text);
            }
            if !lines.is_empty() {
                let verb = if dialog.is_copy() { "copied" } else { "moved" };
                let photos = plural(lines.len(), "photo");
                warning(ui, &format!("{photos} cannot be {verb}:"));
                status::list(ui, "cannot go", &lines, ROWS);
            }
        }
    }
    if !app.can_start(dialog) && about.unread > 0 {
        let photos = plural(about.unread, "photo");
        weak(ui, format!("{photos} still to be read first…"));
    }
    if about.from_lightroom > 0 {
        let (photos, them) = match about.from_lightroom {
            1 => ("1 of these photos has".to_owned(), "it"),
            many => (format!("{} of these photos have", count(many)), "them"),
        };
        let text = format!(
            "{photos} been in Lightroom. Lightroom Classic will report {them} as missing until \
             you locate {them} there."
        );
        warning(ui, &text);
    }
    if about.uncorrected > 0 {
        let text = match about.uncorrected {
            1 if dialog.is_copy() => "The copy does not get the corrected time: the clock \
                                      correction belongs to the folder of the photo."
                .to_owned(),
            many if dialog.is_copy() => format!(
                "{} copies do not get the corrected time: the clock correction belongs to the \
                 folder of the photos.",
                count(many)
            ),
            1 => "1 photo loses its corrected time: the clock correction belongs to the folder \
                  it is in."
                .to_owned(),
            many => format!(
                "{} photos lose their corrected time: the clock correction belongs to the \
                 folder they are in.",
                count(many)
            ),
        };
        warning(ui, &text);
    }
    if about.recorrected > 0 {
        let gets = match about.recorrected {
            1 => "1 photo gets".to_owned(),
            many => format!("{} photos get", count(many)),
        };
        let text = format!("{gets} another capture time, by the clock correction of “{to}”.");
        warning(ui, &text);
    }
}

fn buttons(ui: &mut Ui, app: &CullerApp, dialog: &mut FileDialog) -> Option<Decision> {
    // The first one stays where it is, whatever comes beside it.
    let close = match dialog.stage {
        Stage::Refused(_) => "Close",
        _ => "Cancel",
    };
    let mut decision = ui.button(close).clicked().then_some(Decision::Cancel);
    let needs_folder = dialog.to.is_none() && !dialog.what.is_trash();
    if needs_folder || matches!(dialog.stage, Stage::Refused(_)) {
        return decision;
    }
    let mut can_start = app.can_start(dialog);
    if !can_start {
        dialog.ready_at = None;
    } else if dialog.what.is_trash() {
        let now = ui.input(|input| input.time);
        let left = PAUSE - (now - *dialog.ready_at.get_or_insert(now));
        if left > 0.0 {
            ui.ctx().request_repaint_after_secs(left as f32);
        }
        can_start = left <= 0.0;
    }
    // The second click of a double-click is no answer to a question.
    let is_clicked = |button: Response| status::is_clicked(&button);
    if dialog.has_clashes() {
        let prepared = dialog.prepared()?;
        let text = format!("Skip {}", plural(prepared.clashes, "photo"));
        if !prepared.plan.units.is_empty() && is_clicked(ui.add_enabled(can_start, main(&text))) {
            decision = Some(Decision::Start);
        }
        let is_read = dialog.about.unread == 0 || can_start;
        let button = ui.add_enabled(is_read, main("Add a number"));
        let tip = "The other photos keep their name, and these get one with a number";
        if is_clicked(button.on_hover_text(tip)) {
            decision = Some(Decision::AddNumbers);
        }
        return decision;
    }
    let photos = match dialog.prepared() {
        Some(prepared) if can_start => sizes(&prepared.plan).0,
        _ => dialog.count(),
    };
    let text = match dialog.what {
        What::Transfer(_) if dialog.is_copy() => format!("Copy {}", plural(photos, "photo")),
        What::Transfer(_) => format!("Move {}", plural(photos, "photo")),
        What::Trash | What::TrashRejects => own("Move to Trash").to_owned(),
    };
    if is_clicked(ui.add_enabled(can_start, main(&text))) {
        decision = Some(Decision::Start);
    }
    decision
}

fn main(text: &str) -> Button<'_> {
    Button::new(RichText::new(text).strong())
}
