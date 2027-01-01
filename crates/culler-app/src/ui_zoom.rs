//! How large all of the window is drawn: Cmd and +, - or 0.
//!
//! egui would allow so large a zoom that the bars take all the room, and then the keys
//! would rate a photo that nobody sees.

use eframe::egui::gui_zoom::kb_shortcuts::{ZOOM_IN, ZOOM_IN_SECONDARY, ZOOM_OUT, ZOOM_RESET};
use eframe::egui::{Context, Rect, Vec2, vec2};

/// Narrower, the buttons of the toolbar cover each other. Lower, a cell between both
/// panels is cut off, and so is the large photo soon.
pub const LEAST_WINDOW: Vec2 = vec2(760.0, 520.0);

/// With less than this of it, in points, nobody can tell which photo it is.
const LEAST_PHOTO: f32 = 40.0;

/// As far as egui goes.
const LEAST: f32 = 0.2;
const MOST: f32 = 5.0;

pub struct UiZoom {
    /// What the user chose. A small window may have to do with less.
    wanted: f32,
    is_limited: bool,
}

impl Default for UiZoom {
    fn default() -> Self {
        Self {
            wanted: 1.0,
            is_limited: true,
        }
    }
}

impl UiZoom {
    /// For tests, how small the window may be.
    pub fn without_limit(wanted: f32) -> Self {
        Self {
            wanted,
            is_limited: false,
        }
    }

    /// Follows the keys and the size of the window, from the next frame on.
    pub fn update(&mut self, ctx: &Context) {
        let in_use = ctx.zoom_factor();
        let most = match self.is_limited {
            true => most(ctx.content_rect().size() * in_use),
            false => MOST,
        };
        let now = self.wanted.min(most);
        let is_pressed = |shortcut| ctx.input_mut(|input| input.consume_shortcut(shortcut));
        // Both, so that neither is left to egui, which would not know the limit.
        let [is_in, is_also_in] = [&ZOOM_IN, &ZOOM_IN_SECONDARY].map(is_pressed);
        if is_pressed(&ZOOM_RESET) {
            self.wanted = 1.0;
        } else if is_pressed(&ZOOM_OUT) {
            self.wanted = tenths(now - 0.1).max(LEAST);
        } else if (is_in || is_also_in) && now < most {
            self.wanted = tenths(now + 0.1);
        }
        let zoom = self.wanted.min(most);
        if zoom != in_use {
            ctx.set_zoom_factor(zoom);
        }
    }
}

/// The largest zoom that leaves `LEAST_WINDOW` of a window which has `size` at a zoom of 1.
/// In the steps of the keys, or all text would be drawn anew for each pixel while the
/// window is resized.
fn most(size: Vec2) -> f32 {
    let most = (size / LEAST_WINDOW).min_elem();
    // The size has been rounded.
    let steps = (most * 10.0 + 0.001).floor();
    (steps / 10.0).clamp(1.0, MOST)
}

fn tenths(zoom: f32) -> f32 {
    (zoom * 10.0).round() / 10.0
}

/// Whether a photo can be seen in `area`, of which only what is in `window` is on screen.
pub fn has_room(area: Rect, window: Rect) -> bool {
    area.intersect(window).size().min_elem() >= LEAST_PHOTO
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_leaves_the_least_window_and_is_never_below_one() {
        for (size, expected) in [
            (LEAST_WINDOW, 1.0),
            (LEAST_WINDOW * 0.5, 1.0),
            (Vec2::ZERO, 1.0),
            (LEAST_WINDOW * 2.0, 2.0),
            (LEAST_WINDOW * 2.0 - vec2(1.0, 0.0), 1.9),
            (LEAST_WINDOW * 2.0 - vec2(0.0, 1.0), 1.9),
            (LEAST_WINDOW * 9.0, MOST),
        ] {
            assert_eq!(most(size), expected, "{size:?}");
        }
        for step in 10..=50 {
            let zoom = step as f32 / 10.0;
            assert_eq!(most(LEAST_WINDOW * zoom), zoom);
        }
    }

    #[test]
    fn only_what_is_on_screen_is_room() {
        let window = Rect::from_min_size(Default::default(), vec2(180.0, 120.0));
        let at = |x, y, size| Rect::from_min_size(eframe::egui::pos2(x, y), size);
        assert!(has_room(at(60.0, 60.0, vec2(60.0, 40.0)), window));
        assert!(!has_room(at(60.0, 60.0, vec2(60.0, 3.0)), window));
        assert!(!has_room(at(60.0, 100.0, vec2(60.0, 60.0)), window));
        assert!(!has_room(at(220.0, 60.0, vec2(-40.0, 60.0)), window));
    }
}
