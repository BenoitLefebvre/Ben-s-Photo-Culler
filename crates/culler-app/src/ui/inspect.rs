//! Marks over a photo: where the camera focused, and what is pure white or pure
//! black. And the histogram.

use culler_core::PhotoId;
use culler_image::FocusArea;
use eframe::egui::{
    Color32, CornerRadius, Frame, Label, Margin, Mesh, Painter, Panel, Rect, RichText, Role, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, pos2, vec2,
};

use crate::app::{CullerApp, Mode, why_no_focus};
use crate::command::Command;
use crate::exposure::{BARS, Found};
use crate::library::{Focus, Origin, Size};
use crate::theme;

const HISTOGRAM: f32 = 56.0;

/// Draws all marks that are on over `rect`, where all of the photo is drawn.
/// `sizes` are the images that they may be for: first the one drawn, then others
/// that will do until that one has been looked at.
pub fn marks(
    ui: &Ui,
    app: &mut CullerApp,
    painter: &Painter,
    id: PhotoId,
    sizes: &[Size],
    rect: Rect,
) {
    if app.inspection.shows_warnings {
        for &size in sizes {
            if let Some(image) = app.library.current_image(id, size, app.look) {
                let exposures = &mut app.inspection.exposures;
                if exposures.paint(ui.ctx(), painter, &image, rect) {
                    break;
                }
            }
        }
    }
    // Else what is drawn is from before a change of the crop.
    let is_current = |&size: &Size| app.library.current_image(id, size, app.look).is_some();
    if app.inspection.shows_focus
        && sizes.iter().any(is_current)
        && let Focus::At(areas) = app.library.focus(id)
    {
        for area in &areas {
            focus_mark(painter, area, rect);
        }
    }
}

fn focus_mark(painter: &Painter, area: &FocusArea, photo: Rect) {
    let center = photo.min + pos2(area.x, area.y).to_vec2() * photo.size();
    // Some cameras record a point only, and in a small image an area is hardly
    // more.
    let least = (photo.size().min_elem() * 0.06).clamp(8.0, 28.0);
    let size = (vec2(area.width, area.height) * photo.size()).max(Vec2::splat(least));
    let place = Rect::from_center_size(center, size);
    let width = if photo.width() < 300.0 { 1.0 } else { 2.0 };
    let dark = Stroke::new(width + 2.0, Color32::from_black_alpha(150));
    for stroke in [dark, Stroke::new(width, theme::FOCUS)] {
        painter.rect_stroke(place, CornerRadius::same(1), stroke, StrokeKind::Middle);
    }
}

/// What is added to the name of a photo, for those who hear it.
pub fn suffix(app: &CullerApp, id: PhotoId) -> &'static str {
    let is_marked = app.inspection.shows_focus && matches!(app.library.focus(id), Focus::At(_));
    if is_marked {
        ", focus point marked"
    } else {
        ""
    }
}

/// In the upper left corner of the photo, what the marks mean, and why there are
/// none. Nothing if no marks are on.
pub fn legend(ui: &mut Ui, app: &CullerApp, id: PhotoId, drawn: Size, rect: Rect) {
    let focus = app.inspection.shows_focus.then(|| app.library.focus(id));
    let reason = focus.as_ref().and_then(why_no_focus);
    if reason.is_none() && !app.inspection.shows_warnings {
        return;
    }
    let width = (rect.width() - 40.0).clamp(80.0, 420.0);
    let corner = rect.min + vec2(10.0, 10.0);
    let place = Rect::from_min_size(corner, vec2(width, rect.height()));
    ui.scope_builder(UiBuilder::new().max_rect(place), |ui| {
        let frame = Frame::new()
            .fill(theme::PANEL.gamma_multiply(0.9))
            .corner_radius(CornerRadius::same(4))
            .inner_margin(Margin::symmetric(8, 5));
        frame.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            if app.inspection.shows_warnings {
                ui.horizontal(colors);
                let text = match app.library.origin(id, drawn, app.look) {
                    Some(Origin::CameraJpeg) => {
                        "This is the camera’s JPEG. The RAW data may still have detail there."
                    }
                    Some(Origin::RawData) => "These are the RAW data.",
                    Some(Origin::File) | None => "",
                };
                if !text.is_empty() {
                    line(ui, text);
                }
            }
            if let Some(reason) = reason {
                line(ui, reason);
            }
        });
    });
}

/// Not to be selected: a click there is for the photo.
fn line(ui: &mut Ui, text: &str) {
    ui.add(
        Label::new(RichText::new(text).small())
            .wrap()
            .selectable(false),
    );
}

fn colors(ui: &mut Ui) {
    for (color, text) in [
        (theme::PURE_WHITE, "Pure white"),
        (theme::PURE_BLACK, "Pure black"),
    ] {
        let (rect, _) = ui.allocate_exact_size(vec2(10.0, 14.0), Sense::hover());
        let square = Rect::from_center_size(rect.center(), Vec2::splat(10.0));
        ui.painter().rect_filled(square, 2.0, color);
        ui.add(Label::new(RichText::new(text).small()).selectable(false));
    }
}

/// A line above the grid while the warnings are on.
pub fn note(ui: &mut Ui, app: &mut CullerApp) {
    let bar = Frame::new()
        .fill(theme::SELECTED)
        .inner_margin(Margin::symmetric(12, 4));
    Panel::top("warnings").frame(bar).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            colors(ui);
            line(
                ui,
                "For RAW photos, this is usually the camera’s JPEG, not the RAW data.",
            );
            let button = ui.button("Hide warnings");
            if button.on_hover_text("Stop marking them (W)").clicked() {
                app.run(Command::ToggleWarnings);
            }
        });
    });
}

/// How bright the pixels of the photo are, as shown. It has its height also as
/// long as that is not known.
pub fn histogram(ui: &mut Ui, app: &mut CullerApp, id: PhotoId) {
    let sizes: &[Size] = match app.mode {
        Mode::Loupe if app.loupe.shows_full => &[Size::Full, Size::Large, Size::Grid],
        Mode::Loupe => &[Size::Large, Size::Grid],
        // The image of the loupe may be in memory or not. It would give slightly
        // other bars.
        Mode::Grid => &[Size::Grid],
    };
    let mut known = None;
    for &size in sizes {
        if let Some(image) = app.library.current_image(id, size, app.look)
            && let Some(found) = app.inspection.exposures.get(&image)
        {
            known = app
                .library
                .origin(id, size, app.look)
                .map(|origin| (found, origin));
            break;
        }
    }
    let title = match &known {
        Some((_, Origin::CameraJpeg)) => "Histogram: camera’s JPEG",
        Some((_, Origin::RawData)) => "Histogram: RAW data",
        Some((_, Origin::File)) | None => "Histogram",
    };
    ui.add_space(6.0);
    ui.label(RichText::new(title).small().color(theme::WEAK_TEXT));
    let size = vec2(ui.available_width(), HISTOGRAM);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, 3.0, theme::GRID);
    let Some((found, origin)) = known else {
        let text = "Histogram of no photo yet";
        response.widget_info(|| WidgetInfo::labeled(Role::Image, true, text));
        return;
    };
    bars(ui.painter(), &found, rect.shrink2(vec2(3.0, 3.0)));
    let shares = format!(
        "{} pure white, {} pure black",
        share(found.white),
        share(found.black)
    );
    let name = format!("Histogram: {shares}");
    response.widget_info(|| WidgetInfo::labeled(Role::Image, true, &name));
    let of = match origin {
        Origin::CameraJpeg => {
            "Counted in the camera’s JPEG, which is what you see. The RAW data may still have \
             detail where this is pure white or black."
        }
        Origin::RawData => "Counted in the picture made from the RAW data.",
        Origin::File => "Counted in the picture as shown.",
    };
    response.on_hover_text(format!("{shares}\n{of}"));
}

fn share(part: f32) -> String {
    let percent = part * 100.0;
    match percent {
        0.0 => "0%".into(),
        ..0.1 => "under 0.1%".into(),
        ..10.0 => format!("{}%", (percent * 10.0).round() / 10.0),
        _ => format!("{percent:.0}%"),
    }
}

/// Gray where all three channels reach, and a quiet color where one or two do.
fn bars(painter: &Painter, found: &Found, rect: Rect) {
    const HIGH: f32 = 138.0;
    const LOW: f32 = 98.0;
    let mut mesh = Mesh::default();
    let width = rect.width() / BARS as f32;
    for (bar, heights) in found.bars.iter().enumerate() {
        let left = rect.left() + bar as f32 * width;
        let mut from = 0.0;
        while let Some(to) = heights
            .iter()
            .copied()
            .filter(|&h| h > from)
            .reduce(f32::min)
        {
            let [r, g, b] = heights.map(|height| if height > from { HIGH } else { LOW });
            let color = Color32::from_rgb(r as u8, g as u8, b as u8);
            let part = Rect::from_min_max(
                pos2(left, rect.bottom() - to * rect.height()),
                pos2(left + width, rect.bottom() - from * rect.height()),
            );
            mesh.add_colored_rect(part, color);
            from = to;
        }
    }
    painter.add(mesh);
}
