//! One photo in the space of the grid. For now without zoom.

use culler_core::PhotoId;
use eframe::egui::{Align2, Color32, Sense, Ui, vec2};

use super::grid::{fit, paint_image};
use crate::app::CullerApp;
use crate::command::Command;
use crate::library::{ImageState, Size};
use crate::theme;

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::CLICK);
    let Some(id) = app.selection.focused() else {
        return;
    };
    let near = neighbours(app, id);
    app.library.set_priority(Some(id), &[], &near);
    for &neighbour in &near {
        app.library.image(neighbour, Size::Large, app.look);
    }
    let mut get = |size| {
        app.textures
            .get(ui.ctx(), &mut app.library, id, size, app.look)
    };
    // The thumbnail stands in until the large image is there.
    if let Some(texture) = get(Size::Large).or_else(|| get(Size::Grid)) {
        let image = fit(texture.resolution_vec2(), rect.shrink2(vec2(16.0, 16.0)));
        paint_image(ui.painter(), &texture, image, Color32::WHITE);
    } else {
        let state = app.library.image(id, Size::Large, app.look);
        let text = match state {
            ImageState::Failed(reason) => reason,
            _ => "Loading…".into(),
        };
        let center = rect.center();
        let painter = ui.painter();
        painter.text(
            center,
            Align2::CENTER_CENTER,
            text,
            theme::body(),
            theme::WEAK_TEXT,
        );
    }
    if response.double_clicked() {
        app.run(Command::Back);
    }
}

/// The next and the previous photo.
fn neighbours(app: &CullerApp, id: PhotoId) -> Vec<PhotoId> {
    let shown = app.selection.visible();
    let Some(at) = shown.iter().position(|&other| other == id) else {
        return Vec::new();
    };
    let previous = at.checked_sub(1).and_then(|before| shown.get(before));
    shown
        .get(at + 1)
        .into_iter()
        .chain(previous)
        .copied()
        .collect()
}
