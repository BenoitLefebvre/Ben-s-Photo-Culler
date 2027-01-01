//! Which photo is on screen: "3 of 8" of its burst, and "47 of 253" of all that
//! are shown, at the lower end of it.

use std::sync::Arc;

use culler_core::PhotoId;
use eframe::egui::{
    Align2, Color32, CornerRadius, FontId, Galley, Rect, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};

use super::{message, stacks, status};
use crate::app::CullerApp;

const SIZE: f32 = 16.0;
/// Dark enough for white text over a white photo.
pub const GROUND: Color32 = Color32::from_black_alpha(0xa8);
/// A trace of an edge, for a black photo.
pub const EDGE: Color32 = Color32::from_rgba_premultiplied(0x30, 0x30, 0x30, 0x30);
/// Between the two plates.
const GAP: f32 = 6.0;
/// At the left and the right of what is on a plate.
const PADDING: f32 = 12.0;
/// Between the icon and the number.
const AFTER_ICON: f32 = 7.0;

pub struct Count {
    plates: Vec<(Plate, Rect)>,
}

struct Plate {
    number: Arc<Galley>,
    is_burst: bool,
    /// For assistive technology.
    text: String,
}

impl Plate {
    fn new(ui: &Ui, number: usize, count: usize, is_burst: bool) -> Self {
        let number = format!("{} of {}", status::count(number), status::count(count));
        let text = match is_burst {
            true => format!("Photo {number} in this burst"),
            false => format!("Photo {number}"),
        };
        let font = FontId::proportional(SIZE);
        let number = ui.painter().layout_no_wrap(number, font, Color32::WHITE);
        Self {
            number,
            is_burst,
            text,
        }
    }

    fn before_number(&self) -> f32 {
        match self.is_burst {
            true => PADDING + stacks::SMALL_ICON.x + AFTER_ICON,
            false => PADDING,
        }
    }

    fn size(&self) -> Vec2 {
        self.number.size() + vec2(self.before_number() + PADDING, 8.0)
    }
}

/// The counts for `id` that are chosen, at the lower end of `rect`. `None` if
/// there are none.
pub fn count(ui: &Ui, app: &CullerApp, id: PhotoId, rect: Rect) -> Option<Count> {
    let stack = app.stacks.about(id);
    let stack = stack.filter(|_| app.settings.shows_burst_number);
    let burst = stack.map(|stack| Plate::new(ui, stack.number, stack.count, true));
    let number = app.stacks.number_of(id);
    let number = number.filter(|_| app.settings.shows_folder_number);
    let folder = number.map(|number| Plate::new(ui, number, app.stacks.photo_count(), false));
    let plates: Vec<_> = burst.into_iter().chain(folder).collect();
    if plates.is_empty() {
        return None;
    }
    let sizes: Vec<_> = plates.iter().map(Plate::size).collect();
    let plates = plates.into_iter().zip(places(&sizes, rect)).collect();
    Some(Count { plates })
}

/// Places for plates of these sizes at the lower end of `rect`: in one line, or
/// below each other if that is too narrow.
fn places(sizes: &[Vec2], rect: Rect) -> Vec<Rect> {
    let width = sizes.iter().map(|size| size.x + GAP).sum::<f32>() - GAP;
    let is_line = width <= rect.width();
    let mut left = rect.center().x - width / 2.0;
    let mut bottom = rect.bottom() - 12.0;
    let place = |size: &Vec2| {
        let middle = match is_line {
            true => left + size.x / 2.0,
            false => rect.center().x,
        };
        let place = Align2::CENTER_BOTTOM.anchor_size(pos2(middle, bottom), *size);
        match is_line {
            true => left += size.x + GAP,
            false => bottom -= size.y + GAP,
        }
        place
    };
    // From the lowest one up, if they are below each other.
    let mut places: Vec<_> = match is_line {
        true => sizes.iter().map(place).collect(),
        false => sizes.iter().rev().map(place).collect(),
    };
    if !is_line {
        places.reverse();
    }
    places
}

impl Count {
    /// Around all of them.
    pub fn plate(&self) -> Rect {
        let places = self.plates.iter().map(|(_, place)| *place);
        places.reduce(Rect::union).unwrap_or(Rect::NOTHING)
    }

    pub fn show(self, ui: &Ui, app: &mut CullerApp, rect: Rect) {
        // What is said for a moment goes above it.
        message::make_room(app, rect, self.plate());
        let painter = ui.painter().with_clip_rect(rect);
        for (plate, place) in self.plates {
            message::announce(ui, place, &plate.text);
            let radius = CornerRadius::same(6);
            let edge = Stroke::new(1.0, EDGE);
            painter.rect(place, radius, GROUND, edge, StrokeKind::Inside);
            if plate.is_burst {
                let center = place.left() + PADDING + stacks::SMALL_ICON.x / 2.0;
                let center = pos2(center, place.center().y);
                stacks::small_icon(&painter, center, Color32::WHITE);
            }
            let at = place.left_center() + vec2(plate.before_number(), 0.0);
            let at = Align2::LEFT_CENTER.anchor_size(at, plate.number.size());
            painter.galley(at.min, plate.number, Color32::WHITE);
        }
    }
}

/// What to choose in the menus.
pub fn options(ui: &mut Ui, app: &mut CullerApp) {
    let settings = &mut app.settings;
    ui.checkbox(&mut settings.shows_burst_number, "Number in burst")
        .on_hover_text("Which photo of its burst this is, such as 5 of 29");
    ui.checkbox(&mut settings.shows_folder_number, "Number in folder")
        .on_hover_text("Which one of all photos that are shown this is, such as 47 of 253");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_plates_stand_in_a_line_or_in_a_narrow_place_below_each_other() {
        let sizes = [vec2(150.0, 27.0), vec2(130.0, 27.0)];
        let area = |width| Rect::from_min_size(pos2(40.0, 0.0), vec2(width, 300.0));
        let wide = places(&sizes, area(286.0));
        assert_eq!((wide[0].left(), wide[1].right()), (40.0, 326.0));
        assert_eq!(wide[1].left() - wide[0].right(), GAP);
        assert_eq!((wide[0].bottom(), wide[1].bottom()), (288.0, 288.0));
        let narrow = places(&sizes, area(280.0));
        assert_eq!(narrow[1].bottom(), 288.0);
        assert_eq!(narrow[0].bottom(), narrow[1].top() - GAP);
        for place in narrow {
            assert_eq!(place.center().x, 180.0);
        }
    }
}
