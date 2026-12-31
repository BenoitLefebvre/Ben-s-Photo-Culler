//! Which photo of its burst is on screen: "3 of 8" at the lower end of it.

use culler_core::PhotoId;
use eframe::egui::{Align2, Color32, CornerRadius, FontId, Rect, Stroke, StrokeKind, Ui, vec2};

use super::{message, status};
use crate::app::CullerApp;

const SIZE: f32 = 16.0;
/// Dark enough for white text over a white photo.
pub const GROUND: Color32 = Color32::from_black_alpha(0xa8);
/// A trace of an edge, for a black photo.
pub const EDGE: Color32 = Color32::from_rgba_premultiplied(0x30, 0x30, 0x30, 0x30);

pub struct Count {
    text: String,
    plate: Rect,
}

/// The count for `id`, at the lower end of `rect`. `None` if it is in no burst.
pub fn count(ui: &Ui, app: &CullerApp, id: PhotoId, rect: Rect) -> Option<Count> {
    let stack = app.stacks.about(id)?;
    let text = format!(
        "{} of {}",
        status::count(stack.number),
        status::count(stack.count)
    );
    let galley = layout(ui, &text);
    let size = galley.size() + vec2(24.0, 8.0);
    let at = rect.center_bottom() - vec2(0.0, 12.0);
    let plate = Align2::CENTER_BOTTOM.anchor_size(at, size);
    Some(Count { text, plate })
}

fn layout(ui: &Ui, text: &str) -> std::sync::Arc<eframe::egui::Galley> {
    let font = FontId::proportional(SIZE);
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, Color32::WHITE)
}

impl Count {
    pub fn plate(&self) -> Rect {
        self.plate
    }

    pub fn show(self, ui: &Ui, app: &mut CullerApp, rect: Rect) {
        // What is said for a moment goes above it.
        message::make_room(app, rect, self.plate);
        let galley = layout(ui, &self.text);
        let place = Align2::CENTER_CENTER.anchor_size(self.plate.center(), galley.size());
        message::announce(ui, place, &self.text);
        let radius = CornerRadius::same(6);
        let edge = Stroke::new(1.0, EDGE);
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect(self.plate, radius, GROUND, edge, StrokeKind::Inside);
        painter.galley(place.min, galley, Color32::WHITE);
    }
}
