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
use crate::exposure::{BARS, Bars};
use crate::library::{Focus, Origin, Size};
use crate::theme;

const HISTOGRAM: f32 = 56.0;

/// Where to look for the marks of a photo in the loupe. Those of the image with
/// all pixels are not made, as it would take a second one in memory.
pub const IN_LOUPE: &[Size] = &[Size::Large, Size::Grid];

/// Draws all marks that are on over `rect`, where all of the photo is drawn.
/// `sizes` are the images whose marks will do, the best first.
pub fn marks(
    ui: &Ui,
    app: &mut CullerApp,
    painter: &Painter,
    id: PhotoId,
    sizes: &[Size],
    rect: Rect,
) {
    warnings(ui, app, painter, id, sizes, rect);
    focus(app, painter, id, sizes, rect);
}

/// Colors what is pure white or pure black, if that is on.
pub fn warnings(
    ui: &Ui,
    app: &mut CullerApp,
    painter: &Painter,
    id: PhotoId,
    sizes: &[Size],
    rect: Rect,
) {
    if app.inspection.shows_warnings
        && let Some((marks, _)) = app.library.marks(id, sizes, app.look)
    {
        let textures = &mut app.inspection.marks;
        textures.paint(ui.ctx(), painter, &marks, rect);
    }
}

/// Marks where the camera focused, if that is on.
pub fn focus(app: &mut CullerApp, painter: &Painter, id: PhotoId, sizes: &[Size], rect: Rect) {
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
/// none. Nothing if no marks are on. Where there are several photos, the note above
/// them says what the colors mean.
pub fn legend(ui: &mut Ui, app: &mut CullerApp, id: PhotoId, rect: Rect) {
    let focus = app.inspection.shows_focus.then(|| app.library.focus(id));
    let reason = focus.as_ref().and_then(why_no_focus);
    let shows_colors = app.inspection.shows_warnings && app.mode != Mode::Compare;
    if reason.is_none() && !shows_colors {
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
            if shows_colors {
                ui.horizontal(colors);
                if let Some(text) = source_of_marks(app, id) {
                    line(ui, text);
                }
            }
            if let Some(reason) = reason {
                line(ui, reason);
            }
        });
    });
}

/// `None` if the marks are for the picture as shown.
fn source_of_marks(app: &mut CullerApp, id: PhotoId) -> Option<&'static str> {
    let (_, origin) = app.library.marks(id, IN_LOUPE, app.look)?;
    match origin {
        Origin::CameraJpeg => Some(
            "Pure white and black in the camera’s JPEG, before edits. The RAW data may still \
             have detail there.",
        ),
        Origin::RawData => {
            Some("Pure white and black in the picture made from the RAW data, before edits.")
        }
        Origin::Developed => {
            Some("Pure white and black in the picture developed from RAW, with your edits.")
        }
        Origin::File => {
            let is_edited = app.library.is_edited(id, app.look);
            is_edited.then_some("Pure white and black in the photo, before edits.")
        }
    }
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

/// A line above several photos while the warnings are on.
pub fn note(ui: &mut Ui, app: &mut CullerApp) {
    let bar = Frame::new()
        .fill(theme::SELECTED)
        .inner_margin(Margin::symmetric(12, 4));
    Panel::top("warnings").frame(bar).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            colors(ui);
            line(
                ui,
                "Before edits. For RAW photos, this is usually the camera’s JPEG, not the RAW data. \
                 Photos developed from RAW are judged with your edits.",
            );
            let button = ui.button("Hide warnings");
            if button.on_hover_text("Stop marking them (W)").clicked() {
                app.run(Command::ToggleWarnings);
            }
        });
    });
}

/// The images that may be what the user sees of the photo, the best first.
fn sizes_shown(app: &CullerApp, id: PhotoId) -> &'static [Size] {
    let shows_full = app.loupe.shows_full && app.loupe.photo == Some(id);
    match app.mode {
        Mode::Loupe | Mode::Compare if shows_full => &[Size::Full, Size::Large, Size::Grid],
        Mode::Loupe | Mode::Compare => IN_LOUPE,
        // The image of the loupe may be in memory or not. It would give slightly
        // other bars.
        Mode::Grid => &[Size::Grid],
    }
}

/// What the picture that the user sees was made from.
pub fn origin(app: &CullerApp, id: PhotoId) -> Option<Origin> {
    let mut sizes = sizes_shown(app, id).iter();
    sizes.find_map(|&size| app.library.origin(id, size, app.look))
}

/// How bright the pixels of the photo are, as shown. It has its height also as
/// long as that is not known.
pub fn histogram(ui: &mut Ui, app: &mut CullerApp, id: PhotoId) {
    let sizes = sizes_shown(app, id);
    let known = sizes.iter().find_map(|&size| {
        let image = app.library.current_image(id, size, app.look)?;
        let bars = app.inspection.exposures.get(&image)?;
        Some((bars, app.library.origin(id, size, app.look)?))
    });
    let is_edited = app.library.is_edited(id, app.look);
    let source = match (known.as_ref().map(|(_, origin)| *origin), is_edited) {
        (None, _) => " ",
        (Some(Origin::CameraJpeg), false) => "Camera’s JPEG",
        (Some(Origin::CameraJpeg), true) => "Camera’s JPEG with edits",
        (Some(Origin::RawData), false) => "From the RAW data",
        (Some(Origin::RawData), true) => "From the RAW data, with edits",
        (Some(Origin::Developed), _) => "Developed from RAW, with edits",
        (Some(Origin::File), false) => "The photo as it is",
        (Some(Origin::File), true) => "With edits",
    };
    ui.add_space(6.0);
    ui.label(RichText::new("Histogram").small().color(theme::WEAK_TEXT));
    // In one line, so that it always has the same height.
    let source = RichText::new(source).small().color(theme::WEAK_TEXT);
    ui.add(Label::new(source).truncate());
    let size = vec2(ui.available_width(), HISTOGRAM);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, 3.0, theme::GRID);
    let Some((found, origin)) = known else {
        let text = "Histogram of no photo yet";
        response.widget_info(|| WidgetInfo::labeled(Role::Image, true, text));
        return;
    };
    bars(ui.painter(), &found, rect.shrink2(vec2(3.0, 3.0)));
    let marks = app.library.marks(id, sizes, app.look);
    let shares = marks.map(|(marks, of)| {
        let (white, black) = (share(marks.white), share(marks.black));
        // Zoomed in, the bars can be for the RAW data, but the marks are not.
        let place = match of {
            _ if of == origin => "",
            Origin::Developed => " in the picture developed from RAW",
            _ => " in the camera’s JPEG",
        };
        let before = match is_edited && of != Origin::Developed {
            true => " before edits",
            false => "",
        };
        format!("{white} pure white, {black} pure black{place}{before}")
    });
    let shares = shares.unwrap_or_default();
    let name = format!("Histogram: {shares}");
    response.widget_info(|| WidgetInfo::labeled(Role::Image, true, &name));
    let edits = match is_edited {
        true => " with your edits (approx.)",
        false => "",
    };
    let of = match origin {
        Origin::CameraJpeg => format!(
            "Counted in the camera’s JPEG{edits}, which is what you see. The RAW data may still \
             have detail where the JPEG is pure white or black."
        ),
        Origin::RawData => format!("Counted in the picture made from the RAW data{edits}."),
        Origin::Developed => format!("Counted in the picture developed from RAW{edits}."),
        Origin::File => format!("Counted in the photo{edits}."),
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
fn bars(painter: &Painter, bars: &Bars, rect: Rect) {
    const HIGH: f32 = 138.0;
    const LOW: f32 = 98.0;
    let mut mesh = Mesh::default();
    let width = rect.width() / BARS as f32;
    for (bar, heights) in bars.iter().enumerate() {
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
