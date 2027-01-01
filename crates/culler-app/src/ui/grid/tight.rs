//! A picture among others that stand close together: nothing around it, and everything
//! there is to say about the photo is on it.

use std::time::Duration;

use culler_core::PhotoId;
use culler_xmp::Rating;
use eframe::egui::{
    Align2, Color32, CornerRadius, Id, Painter, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};

use super::rows::GAP;
use super::{Action, describe, fit, paint_image, respond};
use crate::app::CullerApp;
use crate::library::{ImageState, Size};
use crate::textures::Fine;
use crate::theme;
use crate::ui::{inspect, marks, plate, stacks};

/// How much of the lower end of a picture its marks can take.
pub const MARKS: f32 = 40.0;
/// Between the edge of the picture and what stands on it, clear of the thickest line.
const AWAY: f32 = 6.0;
/// The photos behind a closed stack look out this far, above and on the right.
const BEHIND: f32 = 8.0;
/// Those photos and their edges. Lighter than in cells with names, where the stack has
/// more room around it.
const SHEETS: (Color32, Color32) = (Color32::from_gray(0x58), Color32::from_gray(0xa8));
/// Up to this many pixels on screen, a thumbnail of 512 is sharp enough.
const SHARP: f32 = 640.0;
/// From here on, a panorama is made from all there is. Other pictures never get as
/// large at the usual sizes of pixels.
const MORE: f32 = 1600.0;
const PANORAMA: f32 = 2.0;
/// How long the pictures have to stand still, in seconds, before they are made sharp.
const REST: f64 = 0.3;
/// Narrower pictures have no room for words.
const ROOM_FOR_WORDS: f32 = 110.0;

/// The height of rows with pictures about as large as those in cells of this `width`.
/// There, wide pictures are a little lower than this, and tall ones higher.
pub fn height_for(width: f32) -> f32 {
    (width * 0.7).round()
}

/// The finer texture that a picture of this `shape` needs to be sharp if its long side
/// is `pixels` long on screen. Else its thumbnail does.
fn fine(pixels: f32, shape: f32) -> Option<Fine> {
    let is_panorama = shape.max(1.0 / shape) >= PANORAMA;
    match pixels {
        ..=SHARP => None,
        MORE.. if is_panorama => Some(Fine::Whole),
        _ => Some(Fine::Middle),
    }
}

/// To be called when all pictures of a frame are drawn, with how far they are scrolled.
/// Makes those on screen sharp once they have stood still for a moment.
pub fn refine(ui: &Ui, app: &mut CullerApp, offset: f32) {
    let soft = std::mem::take(&mut app.grid.soft);
    let (now, place) = (ui.input(|input| input.time), (offset, app.arranged()));
    let since = match app.grid.still {
        Some((before, since)) if before == place => since,
        _ => now,
    };
    app.grid.still = Some((place, since));
    // Thumbnails are more urgent.
    if soft.is_empty() || app.grid.lacks_thumbnail {
        return;
    }
    let rest = REST - (now - since);
    if rest > 0.0 {
        let rest = Duration::from_secs_f64(rest) + Duration::from_millis(1);
        ui.ctx().request_repaint_after(rest);
        return;
    }
    let look = app.look;
    for (id, fine) in soft {
        (app.textures).refine(ui.ctx(), &mut app.library, id, look, fine);
    }
}

/// Where a picture of this `shape` is in `room`, all of it. It fills the room if only
/// rounding is in the way.
fn picture_in(room: Rect, shape: Vec2) -> Rect {
    let picture = fit(shape, room);
    let left = room.size() - picture.size();
    if left.max_elem() <= 1.0 {
        room
    } else {
        picture
    }
}

pub fn show(
    ui: &mut Ui,
    app: &mut CullerApp,
    id: PhotoId,
    place: Rect,
    action: &mut Option<Action>,
) {
    let pixels = place.size().max_elem() * ui.pixels_per_point();
    let look = app.look;
    // Even off screen, so that it is there when scrolled to.
    let grid = (app.textures).thumbnail(ui.ctx(), &mut app.library, id, look, pixels);
    match &grid {
        Some(grid) => app.note_shape(ui.ctx(), id, grid.resolution()),
        None => {
            // One that failed, for whatever reason, is not waited for.
            let state = app.library.image(id, Size::Grid, look);
            app.grid.lacks_thumbnail |= state == ImageState::Loading;
        }
    }
    let shape = app.shape_of_place(id);
    let fine = fine(pixels, shape).filter(|_| ui.is_rect_visible(place));
    app.grid.soft.extend(fine.map(|fine| (id, fine)));
    let fine = fine.and_then(|fine| (app.textures).refined(&app.library, id, look, fine));
    let Some(photo) = app.photo(id) else {
        return;
    };
    let is_selected = app.selection.contains(id);
    let is_focused = app.selection.focused() == Some(id);
    let is_hovered = ui.rect_contains_pointer(place) && !app.drag.is_on();
    let is_rejected = photo.xmp.rating == Some(Rating::Rejected);
    let name = crate::tree::name(&photo.primary);
    let stack = app.stacks.about(id);
    // Not reached with Tab: the arrow keys move between photos.
    let mut response = ui.interact(place, Id::unique(("photo", id)), Sense::CLICK);
    response.widget_info(|| {
        let text = describe(photo, &name) + &stacks::describe(stack);
        WidgetInfo::selected(Role::ListBoxOption, true, is_selected, text)
    });
    if !ui.is_rect_visible(place) {
        return;
    }

    let painter = ui.painter();
    stacks::paint_band(painter, place, GAP, stack);
    let mut room = place;
    if stack.is_some_and(|stack| !stack.is_open) {
        room.min.y += BEHIND;
        room.max.x -= BEHIND;
    }
    let texture = fine.or(grid);
    let size = texture.as_ref().map(|texture| texture.resolution_vec2());
    let mut picture = picture_in(room, size.unwrap_or(vec2(shape, 1.0)));
    if stack.is_some_and(|stack| !stack.is_open) {
        picture = picture.translate(room.left_bottom() - picture.left_bottom());
    }
    // They take all that is left of the place, also where the picture is narrower than
    // the room for it.
    let behind = (place.size() - picture.size()).min(Vec2::splat(1.6 * BEHIND));
    stacks::paint_sheets(painter, picture, stack, behind / 2.0, SHEETS);
    match &texture {
        Some(texture) => {
            let light = if is_rejected { 80 } else { 255 };
            paint_image(painter, texture, picture, Color32::from_gray(light));
        }
        None => {
            painter.rect_filled(picture, CornerRadius::ZERO, theme::PLACEHOLDER);
        }
    }
    if photo.problem.is_some() {
        let center = picture.center();
        let has_words = picture.width() >= ROOM_FOR_WORDS;
        let up = if has_words { 10.0 } else { 0.0 };
        marks::warning(painter, center - vec2(0.0, up), 9.0, theme::WEAK_TEXT);
        if has_words {
            let (at, font) = (center + vec2(0.0, 12.0), theme::small());
            let text = "Cannot be shown";
            painter.text(at, Align2::CENTER_CENTER, text, font, theme::WEAK_TEXT);
        }
    }
    if is_hovered {
        response = response.on_hover_text(plate::tip(photo, &name));
    }

    if texture.is_some() {
        let painter = painter.with_clip_rect(ui.clip_rect().intersect(picture));
        inspect::marks(ui, app, &painter, id, &[Size::Grid], picture);
    }
    paint_line(ui.painter(), picture, is_selected, is_focused, is_hovered);
    if let Some(photo) = app.photo(id) {
        plate::show_within(ui.painter(), photo, picture, AWAY);
    }
    // In the strip, every photo of a stack is there, and nothing to open.
    let corner = match picture.width() >= super::rows::LEAST {
        true => picture,
        false => Rect::from_min_max(pos2(place.left(), picture.top()), place.max),
    };
    let corner = corner.shrink(AWAY - 2.0);
    let is_stack_clicked = !app.is_strip() && stacks::number(ui, id, &name, corner, stack);
    let clicked = stack.filter(|_| is_stack_clicked);
    let clicked = clicked.map(|stack| Action::Stack(stack.id));
    respond(ui, app, id, &response, clicked, action);
}

/// Around a selected picture, on its edge. The dark line inside it keeps it apart from
/// any photo. It is thick around the focused one.
fn paint_line(
    painter: &Painter,
    picture: Rect,
    is_selected: bool,
    is_focused: bool,
    is_hovered: bool,
) {
    let (width, color) = match (is_selected, is_focused, is_hovered) {
        (true, true, _) => (4.0, theme::ACCENT),
        (true, false, _) => (1.5, theme::ACCENT),
        (false, _, true) => (1.0, Color32::from_gray(0xe0)),
        (false, _, false) => return,
    };
    let line = |rect, width, color| {
        let stroke = Stroke::new(width, color);
        painter.rect_stroke(rect, CornerRadius::ZERO, stroke, StrokeKind::Inside);
    };
    line(picture.shrink(width), 1.0, Color32::from_black_alpha(0xc0));
    line(picture, width, color);
}

#[cfg(test)]
mod tests {
    use culler_image::PixelBuf;
    use eframe::egui::{Context, RawInput};

    use super::*;
    use crate::textures::tests::without_decoder;

    #[test]
    fn a_picture_gets_the_pixels_that_it_needs() {
        assert_eq!(fine(640.0, 1.5), None);
        assert_eq!(fine(641.0, 1.5), Some(Fine::Middle));
        assert_eq!(fine(5000.0, 1.78), Some(Fine::Middle));
        assert_eq!(fine(1500.0, 5.0), Some(Fine::Middle));
        for shape in [5.0, 0.2] {
            assert_eq!(fine(1700.0, shape), Some(Fine::Whole));
        }
    }

    #[test]
    fn a_thumbnail_that_fails_keeps_no_other_picture_soft() {
        let folder = tempfile::tempdir().unwrap();
        let config = crate::app::tests::config_in(folder.path());
        let mut app = CullerApp::new(&Context::default(), config);
        app.library = without_decoder(folder.path(), 2);
        let ids: Vec<_> = app.library.photos().iter().map(|photo| photo.id).collect();
        let (failing, other) = (ids[0], ids[1]);
        for (size, width) in [(Size::Grid, 512), (Size::Large, 2560)] {
            let image = PixelBuf {
                width,
                height: 2,
                rgb: vec![0; width as usize * 6],
            };
            app.library.pretend_image(other, size, image, true);
        }
        let ctx = Context::default();
        let mut time = 0.0;
        let mut draw = |app: &mut CullerApp| {
            time += REST;
            let input = RawInput {
                time: Some(time),
                ..Default::default()
            };
            app.textures.begin_frame(0.0);
            app.grid.lacks_thumbnail = false;
            let mut output = ctx.run_ui(input, |ui| {
                for (n, id) in [failing, other].into_iter().enumerate() {
                    let place =
                        Rect::from_min_size(pos2(0.0, 200.0 * n as f32), vec2(900.0, 150.0));
                    show(ui, app, id, place, &mut None);
                }
                refine(ui, app, 0.0);
            });
            output.textures_delta.clear();
            app.textures.held().1
        };
        // It may still come, and is more urgent.
        for _ in 0..4 {
            assert_eq!(draw(&mut app), 0);
        }
        let start = std::time::Instant::now();
        while draw(&mut app) == 0 {
            assert!(
                start.elapsed().as_secs() < 20,
                "the other one is still soft"
            );
            app.library.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        // Nothing was said about the photo itself.
        assert!(
            app.library
                .photos()
                .iter()
                .all(|photo| photo.problem.is_none())
        );
    }

    #[test]
    fn a_picture_is_never_cut_off_or_distorted() {
        let room = Rect::from_min_size(pos2(10.0, 20.0), vec2(150.0, 100.0));
        assert_eq!(picture_in(room, vec2(512.0, 341.0)), room, "only rounding");
        for shape in [vec2(341.0, 512.0), vec2(512.0, 100.0), vec2(300.0, 300.0)] {
            let picture = picture_in(room, shape);
            assert!(room.contains_rect(picture));
            assert_eq!(picture.center(), room.center());
            assert!((picture.aspect_ratio() - shape.x / shape.y).abs() < 0.01);
        }
    }
}
