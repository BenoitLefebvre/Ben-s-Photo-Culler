//! In the black bar: the button for a newer version, and the version number with
//! its menu about updates.

use eframe::egui::{
    Color32, CornerRadius, FontId, Label, Popup, PopupCloseBehavior, RectAlign, Role, Sense, Style,
    Ui, WidgetInfo, vec2,
};

use super::{filter_bar, marks};
use crate::app::CullerApp;
use crate::quit::Quit;
use crate::title_bar::HEIGHT;
use crate::update::State;

const VERSION_SIZE: f32 = 14.0;
/// Of both buttons.
const BUTTON: f32 = 30.0;
/// Left and right of the text on the button for a newer version.
const PADDING: f32 = 10.0;
/// How far the version number can be clicked beside its text.
const AROUND: f32 = 6.0;
const MENU: f32 = 280.0;
/// Not reached with Tab, as all of the bar. A drag that begins on a button is not for
/// the bar below it.
const SENSE: Sense = Sense::CLICK.union(Sense::DRAG);

/// The button for a newer version, if there is one.
pub fn button(ui: &mut Ui, app: &CullerApp, scale: f32) {
    let Some(newer) = app.updates.newer() else {
        return;
    };
    let name = format!("Update to {}", newer.version);
    let font = FontId::proportional(VERSION_SIZE * scale);
    let text = ui
        .painter()
        .layout_no_wrap(name.clone(), font, Color32::PLACEHOLDER);
    let size = vec2(text.size().x + 2.0 * PADDING * scale, BUTTON * scale);
    let (place, button) = ui.allocate_exact_size(size, SENSE);
    button.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
    let look = ui.style().interact(&button);
    let radius = CornerRadius::same(3);
    ui.painter().rect_filled(place, radius, look.weak_bg_fill);
    let at = place.center() - text.size() / 2.0;
    ui.painter().galley(at, text, look.text_color());
    marks::focus_ring(ui, place, &button);
    let button = button.on_hover_text("Open the download page in the browser");
    let is_second = button.double_clicked() || button.triple_clicked();
    if filter_bar::is_clicked(app, &button) && !is_second && app.quit == Quit::No {
        (app.open_page)(&newer.page);
    }
}

/// The version number. Nothing but the pointer on it shows that it is a button.
pub fn version(ui: &mut Ui, app: &mut CullerApp, number: &str, scale: f32) {
    let font = FontId::proportional(VERSION_SIZE * scale);
    let color = Color32::WHITE.gamma_multiply(0.8);
    let text = ui
        .painter()
        .layout_no_wrap(format!("v{number}"), font, color);
    let (place, _) = ui.allocate_exact_size(text.size(), Sense::hover());
    let around = vec2(AROUND * scale, (BUTTON * scale - place.height()) / 2.0);
    let whole = place.expand2(around);
    let id = ui.scope_id().with("version");
    let button = ui.interact(whole, id, SENSE);
    let name = format!("Version {number}");
    marks::finish_button(ui, whole, &button, &name, false, |painter, _, _| {
        painter.galley(place.min, text, color);
    });
    let button = button.on_hover_text("Version and updates");
    let menu_id = Popup::default_response_id(&button);
    let was_open = Popup::is_id_open(ui.ctx(), menu_id);
    if app.quit == Quit::No {
        // Below the bar.
        let gap = (HEIGHT - BUTTON) / 2.0 * scale;
        Popup::menu(&button)
            .align(RectAlign::BOTTOM_END)
            .gap(gap)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| menu(ui, app));
    }
    if was_open && !Popup::is_id_open(ui.ctx(), menu_id) {
        app.updates.forget_answer();
    }
    // After a click, a key is for the photos again.
    filter_bar::is_clicked(app, &button);
}

fn menu(ui: &mut Ui, app: &mut CullerApp) {
    // egui can be zoomed so far that the window has no room for it.
    let room = ui.ctx().content_rect().width() - 32.0;
    let scale = (room / MENU).min(1.0);
    shrink(ui.style_mut(), scale);
    ui.set_width(MENU * scale);
    let mut is_on = app.settings.check_for_updates;
    let text = "Check for updates when the app opens";
    if ui.checkbox(&mut is_on, text).changed() {
        app.settings.check_for_updates = is_on;
        if !is_on {
            app.updates.turn_off();
        }
    }
    ui.separator();
    ui.horizontal(|ui| {
        if ui.button("Check now").clicked() {
            app.updates.check();
        }
        let answer = match app.updates.state() {
            State::Nothing => return,
            State::Checking => "Checking…".to_owned(),
            State::Latest => "You have the latest version.".to_owned(),
            State::Available(release) => format!("{} is available.", release.version),
            State::Failed => "Could not check for updates.".to_owned(),
        };
        // Whatever the version is, the menu keeps its width.
        ui.add(Label::new(answer).truncate());
    });
}

fn shrink(style: &mut Style, scale: f32) {
    for font in style.text_styles.values_mut() {
        font.size *= scale;
    }
    let spacing = &mut style.spacing;
    for size in [
        &mut spacing.item_spacing,
        &mut spacing.button_padding,
        &mut spacing.interact_size,
    ] {
        *size *= scale;
    }
    for width in [
        &mut spacing.icon_width,
        &mut spacing.icon_width_inner,
        &mut spacing.icon_spacing,
    ] {
        *width *= scale;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use eframe::egui::{self, Rect, pos2};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use crate::app::CullerApp;
    use crate::app::tests::config_in;
    use crate::title_bar::TitleBar;
    use crate::ui::name_bar;

    /// The bar alone, in the smallest window, and as far as egui can be zoomed.
    #[test]
    fn the_bar_and_its_menu_fit_at_the_largest_zoom() {
        const ZOOM: f32 = 5.0;
        let folder = tempfile::tempdir().unwrap();
        let mut config = config_in(folder.path());
        config.fetch_release =
            Arc::new(|answered| answered(Some(br#"{"tag_name": "v100.100.100"}"#.to_vec())));
        let mut app = CullerApp::new(&egui::Context::default(), config);
        app.title_bar = TitleBar {
            buttons_end: 79.0,
            ..TitleBar::default()
        }
        .at_zoom(ZOOM);
        app.updates.check();
        app.updates.poll();
        let size = egui::vec2(900.0, 600.0) / ZOOM;
        let mut harness = Harness::builder()
            .with_size(size)
            .with_pixels_per_point(ZOOM)
            .build_ui(|ui| {
                crate::theme::apply(ui.ctx());
                let whole = ui.ctx().content_rect();
                let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(whole));
                name_bar::show(&mut ui, &mut app);
            });
        harness.get_by_label_contains("Version ").click();
        harness.run();
        let whole = Rect::from_min_size(pos2(0.0, 0.0), size);
        let bar = whole.with_max_y(52.0 / ZOOM);
        for (name, area) in [
            ("Update to v100.100.100", bar),
            ("Keyboard shortcuts (?)", bar),
            ("Check for updates when the app opens", whole),
            ("Check now", whole),
            ("v100.100.100 is available.", whole),
        ] {
            let place = harness.get_by_label(name).rect();
            assert!(area.contains_rect(place), "{name}: {place:?}");
            assert!(place.height() < 24.0, "{name} is on one line: {place:?}");
        }
    }
}
