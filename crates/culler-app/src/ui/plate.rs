//! What stands on a picture of which nothing else is shown: the stars, the reject
//! mark and the label, on a dark ground so that they can be read on any photo.

use culler_core::Photo;
use culler_develop::{Badge, badge};
use culler_xmp::{Label, Rating};
use eframe::egui::{Color32, CornerRadius, Painter, Rect, Stroke, StrokeKind, pos2, vec2};

use super::burst::{EDGE, GROUND};
use super::marks;
use crate::theme;

const HEIGHT: f32 = 15.0;
const PADDING: f32 = 5.0;
/// Between two marks.
const GAP: f32 = 5.0;
/// From the edge of the picture.
const AWAY: f32 = 3.0;
const STAR: f32 = 9.5;
const LABEL: f32 = 13.0;
const SIGN: f32 = 11.0;

/// Draws it over the lower edge of `picture`, if there is anything to say. The
/// edits and the second file of a photo are left to the tooltip: they would stand
/// on nearly every picture. That a rating is not saved is no such thing.
pub fn show(painter: &Painter, photo: &Photo, picture: Rect, area: Rect) {
    let stars = match photo.xmp.rating {
        Some(Rating::Stars(stars)) => f32::from(stars),
        _ => 0.0,
    };
    let is_rejected = photo.xmp.rating == Some(Rating::Rejected);
    let label = photo.xmp.label.as_ref();
    let widths = [
        (photo.sidecar_problem.is_some(), SIGN),
        (is_rejected, SIGN),
        (stars > 0.0, stars * STAR),
        (label.is_some(), LABEL),
    ];
    let widths = widths.iter().filter(|(is_there, _)| *is_there);
    let (count, sum) = widths.fold((0, 0.0), |(n, sum), (_, width)| (n + 1, sum + width));
    if count == 0 {
        return;
    }
    let size = vec2(sum + (count - 1) as f32 * GAP + 2.0 * PADDING, HEIGHT);
    // A tall picture can be narrower than it.
    let left = match size.x + 2.0 * AWAY <= picture.width() {
        true => picture.left() + AWAY,
        false => (picture.center().x - size.x / 2.0).max(area.left()),
    };
    let plate = Rect::from_min_size(pos2(left, picture.bottom() - AWAY - HEIGHT), size);
    let edge = Stroke::new(1.0, EDGE);
    painter.rect(
        plate,
        CornerRadius::same(4),
        GROUND,
        edge,
        StrokeKind::Inside,
    );

    let mut at = plate.left_center() + vec2(PADDING, 0.0);
    if photo.sidecar_problem.is_some() {
        marks::warning(painter, at + vec2(SIGN / 2.0, 0.0), 5.0, theme::WARNING);
        at.x += SIGN + GAP;
    }
    if is_rejected {
        let stroke = Stroke::new(2.0, Color32::WHITE);
        marks::cross(painter, at + vec2(SIGN / 2.0, 0.0), 5.5, stroke);
        at.x += SIGN + GAP;
    }
    if stars > 0.0 {
        for n in 0..stars as u8 {
            let center = at + vec2((f32::from(n) + 0.5) * STAR, 0.0);
            marks::star(painter, center, 4.8, Color32::WHITE);
        }
        at.x += stars * STAR + GAP;
    }
    if let Some(label) = label {
        let swatch = Rect::from_min_size(at - vec2(0.0, 4.0), vec2(LABEL, 8.0));
        marks::label(painter, swatch, label);
    }
}

/// What the cell would show besides, for the tooltip.
pub fn tip(photo: &Photo, name: &str) -> String {
    let mut lines = vec![name.to_owned()];
    lines.extend(edited(photo).map(str::to_owned));
    lines.extend(pair(photo));
    if let Some(Label::Other(label)) = &photo.xmp.label {
        lines.push(format!("Label “{label}”"));
    }
    lines.extend(photo.problem.clone());
    lines.extend(photo.sidecar_problem.clone());
    lines.join("\n")
}

pub fn edited(photo: &Photo) -> Option<&'static str> {
    match badge(photo.xmp.develop.as_ref()) {
        Badge::None => None,
        Badge::Partial => Some("Edited (partial)"),
        _ => Some("Edited (approx.)"),
    }
}

pub fn pair(photo: &Photo) -> Option<String> {
    let names: Vec<_> = photo
        .paired
        .iter()
        .map(|path| crate::tree::name(path))
        .collect();
    (!names.is_empty()).then(|| format!("Rated together with {}", names.join(", ")))
}
