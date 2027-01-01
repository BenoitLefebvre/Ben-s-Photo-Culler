//! One large photo, which can be zoomed and moved.

use std::time::Duration;

use culler_core::{FileKind, PhotoId};
use culler_image::PixelBuf;
use eframe::egui::{
    Color32, CursorIcon, Event, Frame, Margin, Mesh, Panel, PointerButton, Pos2, Rect, Response,
    Role, Sense, Ui, WidgetInfo, pos2, vec2,
};

use super::{burst, inspect, loupe_bar, message, photo_menu};
use crate::app::{Around, CullerApp, Said, why_no_focus};
use crate::jobs::Area;
use crate::library::{Close, Focus, ImageState, Look, Size};
use crate::loading::{Need, Step, Target, Wanted, Work};
use crate::pieces::Pieces;
use crate::theme;
use crate::zoom::{View, Zoom, full_size};

/// How long a photo is shown before all of its pixels are decoded. While stepping
/// through photos, that would be work for nothing.
const REST: f64 = 0.3;
/// From here on, every pixel of an edited RAW is developed, and below half of them.
const EVERY_PIXEL: f32 = 0.7;
/// The most bytes of a photo of which the next and the previous are decoded
/// completely ahead of time, so that all three stay well within the memory for
/// images.
const AHEAD: f32 = 350e6;

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    bar(ui, app);
    photo(ui, app, &[]);
}

pub fn bar(ui: &mut Ui, app: &mut CullerApp) {
    let bar = Frame::new()
        .fill(theme::PANEL)
        .inner_margin(Margin::symmetric(8, 4));
    Panel::top("loupe bar")
        .frame(bar)
        .show(ui, |ui| loupe_bar::show(ui, app));
}

/// The photo alone. The bar appears over it when the pointer is near the top.
pub fn show_full_screen(ui: &mut Ui, app: &mut CullerApp) {
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, theme::GRID);
    photo(ui, app, &[]);
    loupe_bar::show_at_edge(ui, app, rect);
    message::errors(ui, app, rect);
}

/// What there is to draw, from the least to the most detailed.
pub struct Images {
    large: ImageState,
    thumbnail: Option<eframe::egui::TextureHandle>,
    /// The better one shows the photo as it is now, not before a new crop.
    pub is_current: bool,
    /// There is memory for the one with every pixel.
    pub has_room: bool,
}

pub fn images(ui: &Ui, app: &mut CullerApp, id: PhotoId) -> Images {
    let large = app.library.image(id, Size::Large, app.look);
    // The thumbnail stands in until the large image is there.
    let thumbnail = match large {
        ImageState::Ready(_) => None,
        _ => app
            .textures
            .get(ui.ctx(), &mut app.library, id, Size::Grid, app.look),
    };
    let best = match large {
        ImageState::Ready(_) => Size::Large,
        _ => Size::Grid,
    };
    Images {
        large,
        thumbnail,
        is_current: app.library.current_image(id, best, app.look).is_some(),
        has_room: true,
    }
}

/// The focused photo, in all the space there is. `thumbnails` are the photos of which
/// thumbnails are shown besides, or will be soon.
pub fn photo(ui: &mut Ui, app: &mut CullerApp, thumbnails: &[PhotoId]) {
    let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    let Some(id) = app.selection.focused() else {
        return;
    };
    app.loupe.drawn = Some(id);
    app.note_room(ui.ctx(), rect);
    let count = burst::count(ui, app, id, rect);
    picture(ui, app, id, rect, &response, count.as_ref(), thumbnails);
    if let Some(count) = count {
        count.show(ui, app, rect);
    }
}

fn picture(
    ui: &mut Ui,
    app: &mut CullerApp,
    id: PhotoId,
    rect: Rect,
    response: &Response,
    count: Option<&burst::Count>,
    thumbnails: &[PhotoId],
) {
    let now = ui.input(|input| input.time);
    // As the histogram knew it, which is drawn before this.
    let was_full = app.loupe.shows_full;
    if app.loupe.photo != Some(id) {
        app.loupe.change(id, app.settings.keeps_zoom, now);
    }
    app.loupe.count = count.map(burst::Count::plate);
    if let Some(photo) = app.photo(id) {
        let name = crate::tree::name(&photo.primary);
        let name = format!("Photo {name}{}", inspect::suffix(app, id));
        response.widget_info(|| WidgetInfo::labeled(Role::Image, true, &name));
    }
    photo_menu::on_large_photo(response, app, |app| app.targets_of_click(id));
    let near = neighbours(app, id);
    app.library.set_priority(Some(id), thumbnails, &near);
    for &neighbour in &near {
        app.library.image(neighbour, Size::Large, app.look);
    }

    let images = images(ui, app, id);
    let Some((size, is_known)) = size_of(app, id, &images) else {
        app.loupe.view = None;
        nothing_to_show(ui, rect, &images);
        // There are no pixels to come that its neighbors would have to wait for.
        let is_lost = matches!(images.large, ImageState::Failed(_) | ImageState::Missing);
        if is_lost && app.library.await_full(false) {
            ui.ctx().request_repaint();
        }
        return;
    };

    let scale = ui.pixels_per_point();
    let mut view = View::new(size, rect, scale, app.loupe.zoom);
    if is_known && let Some(zoom) = interact(ui, app, response, &view) {
        app.loupe.zoom = zoom;
        let before = (view.is_fit(), view.factor());
        view = View::new(size, rect, scale, zoom);
        let has_changed = (view.is_fit(), view.factor()) != before;
        if has_changed && app.loupe.zoomed.replace(now).is_none() {
            app.loupe.zoom_raised = 0.0;
        }
    }
    // The preview was drawn before this.
    if app.loupe.view.replace(view) != Some(view) {
        ui.ctx().request_repaint();
    }
    let awaits = awaits_full(app, id, &images, &view, &app.loupe.pieces);
    if app.library.await_full(awaits) {
        ui.ctx().request_repaint();
    }
    paint(ui, app, id, &images, &view, rect, &near);
    if app.loupe.shows_full != was_full {
        ui.ctx().request_repaint();
    }
    if images.is_current {
        let painter = ui.painter().with_clip_rect(rect);
        inspect::marks(ui, app, &painter, id, inspect::IN_LOUPE, view.rect());
        inspect::legend(ui, app, id, rect);
    }
    look_ahead(app, &near);
}

/// The next photo is looked at too, so that its histogram is there at once.
fn look_ahead(app: &mut CullerApp, near: &[PhotoId]) {
    if !app.settings.shows_details || app.is_full_screen() {
        return;
    }
    for &id in near {
        if let Some(image) = app.library.current_image(id, Size::Large, app.look) {
            app.inspection.exposures.get(&image);
        }
    }
}

/// The size that the photo has with every pixel, and whether that is certain.
/// `None` if there is no image yet.
pub fn size_of(
    app: &CullerApp,
    id: PhotoId,
    images: &Images,
) -> Option<(eframe::egui::Vec2, bool)> {
    let (shape, most) = match (&images.large, &images.thumbnail) {
        (ImageState::Ready(image), _) => ((image.width, image.height), Size::Large),
        (_, Some(texture)) => {
            let [width, height] = texture.resolution();
            ((width as u32, height as u32), Size::Grid)
        }
        _ => return None,
    };
    let framing = app.library.framing(id);
    let size = full_size(framing.as_ref(), shape, images.is_current);
    let is_known = framing.is_some() || app.library.has_metadata_answer(id);
    // The photo may be much larger than this image of it, and fills the space
    // then. For a small one it is clear that this is all.
    let may_be_larger = Some(shape.0.max(shape.1)) >= most.max_edge();
    match is_known || !may_be_larger {
        true => Some((size, is_known)),
        false => Some((size * 16.0, false)),
    }
}

pub fn nothing_to_show(ui: &Ui, rect: Rect, images: &Images) {
    let text = match &images.large {
        ImageState::Failed(reason) => format!("This photo cannot be shown: {reason}"),
        ImageState::Missing => "This photo cannot be shown".into(),
        _ => "Loading…".into(),
    };
    message::in_the_middle(ui, rect, &text);
}

/// What the pointer and the keys do to the zoom.
pub fn interact(ui: &Ui, app: &mut CullerApp, response: &Response, view: &View) -> Option<Zoom> {
    if response.contains_pointer() && view.rect().contains(ui.ctx().pointer_hover_pos()?) {
        let icon = match (response.dragged(), view.is_fit()) {
            (true, false) => CursorIcon::Grabbing,
            (_, false) => CursorIcon::Grab,
            (_, true) => CursorIcon::ZoomIn,
        };
        ui.ctx().set_cursor_icon(icon);
    }
    None.or_else(|| toggle(ui, app, response, view))
        .or_else(|| drag(ui, response, view))
        .or_else(|| scroll(ui, app.loupe.steps, response, view))
}

fn toggle(ui: &Ui, app: &mut CullerApp, response: &Response, view: &View) -> Option<Zoom> {
    if response.clicked() && !app.is_dismissing {
        // The last of a quick series of clicks that began in the grid.
        let is_left_over = app.loupe.is_opened_by_click
            && (response.double_clicked() || response.triple_clicked());
        if !is_left_over {
            app.loupe.is_opened_by_click = false;
            app.loupe.toggle = response.interact_pointer_pos().map(Around::Click);
        }
    }
    let at = match app.loupe.toggle.take()? {
        Around::Click(at) => at,
        // The pointer that holds the rectangle would undo it at once.
        Around::Focus if app.loupe.grabbed.is_some() => return None,
        Around::Focus => {
            let focus = app.library.focus(app.loupe.photo?);
            if focus == Focus::Unread {
                app.loupe.toggle = Some(Around::Focus);
                return None;
            }
            if let Some(reason) = why_no_focus(&focus) {
                app.say(Said::Text(reason.into()));
                return None;
            }
            let there = view.centered(app.settings.default_zoom, &focus);
            if let Some(zoom) = there.filter(|&zoom| !view.is_at(zoom)) {
                return Some(zoom);
            }
            // Only the whole photo is left, unless it is shown already.
            response.rect.center()
        }
        Around::Pointer => {
            let pointer = ui.ctx().pointer_hover_pos();
            let pointer = pointer.filter(|_| response.contains_pointer());
            let on_photo = pointer.filter(|at| view.rect().contains(*at));
            on_photo.unwrap_or(response.rect.center())
        }
    };
    let zoom = view.toggled(app.settings.default_zoom, at);
    if zoom.is_none() {
        let percent = loupe_bar::percent(view.factor());
        let text = format!("Already shown at {percent}. Choose a larger default zoom to zoom in.");
        app.say(Said::Text(text));
    }
    zoom
}

pub fn drag(ui: &Ui, response: &Response, view: &View) -> Option<Zoom> {
    if view.is_fit() || !response.dragged_by(PointerButton::Primary) {
        return None;
    }
    let by = if response.drag_started() {
        // It only counts as a drag after some way, which is made up for here.
        let (from, to) = ui.input(|input| {
            let pointer = &input.pointer;
            (pointer.press_origin(), pointer.interact_pos())
        });
        to? - from?
    } else {
        response.drag_delta()
    };
    (by != vec2(0.0, 0.0)).then(|| view.panned(by))
}

/// The wheel zooms in steps, a pinch smoothly with the fingers.
pub fn scroll(ui: &Ui, steps: i32, response: &Response, view: &View) -> Option<Zoom> {
    if !response.contains_pointer() {
        return None;
    }
    let at = ui.ctx().pointer_hover_pos()?;
    // Not `zoom_delta`: with Cmd held, that has the wheel in it too.
    let pinched = ui.input(|input| {
        let factors = input.events.iter().filter_map(|event| match event {
            Event::Zoom(factor) => Some(*factor),
            _ => None,
        });
        let touched = input.multi_touch().map(|touch| touch.zoom_delta);
        touched.unwrap_or_else(|| factors.product())
    });
    if pinched != 1.0 {
        return Some(view.zoomed(view.factor() * pinched, at));
    }
    (steps != 0).then(|| view.stepped(steps, at))
}

/// Whether the large image has too few pixels for this.
fn wants_full(view: &View) -> bool {
    let on_screen = view.size().max_elem() * view.factor();
    let largest = Size::Large.max_edge().map_or(f32::MAX, |edge| edge as f32);
    view.size().max_elem() > largest && on_screen > largest + 1.0
}

/// Whether the photo waits for all of its pixels, or will once it is at rest.
pub fn awaits_full(
    app: &CullerApp,
    id: PhotoId,
    images: &Images,
    view: &View,
    pieces: &Pieces,
) -> bool {
    let is_missing = match app.library.has_pieces(id, app.look) {
        // Before that, the large image is what is waited for.
        true => app.library.is_developed(id, Size::Large) && !pieces.is_done(),
        false => app.library.is_full_missing(id, app.look),
    };
    wants_full(view) && images.has_room && is_missing
}

pub fn paint(
    ui: &Ui,
    app: &mut CullerApp,
    id: PhotoId,
    images: &Images,
    view: &View,
    rect: Rect,
    near: &[PhotoId],
) {
    let now = ui.input(|input| input.time);
    let painter = ui.painter().with_clip_rect(rect);
    let visible = view.visible();
    // How many physical pixels there are for each of an image this wide.
    let factor = |image: &PixelBuf| view.size().x * view.factor() / image.width as f32;

    if let Some(texture) = &images.thumbnail {
        let mut mesh = Mesh::with_texture(texture.id());
        let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        mesh.add_rect_with_uv(view.rect(), whole, Color32::WHITE);
        painter.add(mesh);
    }
    let mut is_waiting = images.large == ImageState::Loading;
    let mut wanted = wanted(app, id, images, rest_of(app, now));
    let mut shortcoming = None;
    let mut is_approximate = false;
    match &images.large {
        ImageState::Ready(image) => {
            let tiles = &mut app.loupe.large;
            tiles.update(ui.ctx(), image, factor(image), visible, true);
            tiles.paint(&painter, image, view.rect());
        }
        ImageState::Failed(reason) => shortcoming = Some(reason.clone()),
        _ => {}
    }

    let wants_full = wants_full(view);
    let rest = rest_of(app, now);
    // Not with another image of an earlier state behind it.
    let full = app.library.current_image(id, Size::Full, app.look);
    let full = full.filter(|_| images.is_current || images.thumbnail.is_none());
    let has_pieces = app.library.has_pieces(id, app.look);
    if !has_pieces || !wants_full || !images.has_room {
        app.loupe.pieces.clear();
        app.library.leave_closeup(id);
    }
    if !wants_full || !images.has_room {
        app.library.end_ahead();
    }
    if !wants_full || images.large == ImageState::Loading {
        app.loupe.full.clear();
        // What comes after it is a part of the same wait.
        if wants_full && images.has_room {
            match has_pieces {
                true => want_pieces(app, &mut wanted, view, &Close::default()),
                false => want_every_pixel(app, &mut wanted, false),
            }
        }
    } else if !images.has_room {
        app.loupe.full.clear();
        shortcoming = Some("not enough memory for all photos at once".into());
    } else if has_pieces {
        app.loupe.full.clear();
        let close = app.library.pieces(id, visible, level(view), rest <= 0.0);
        want_pieces(app, &mut wanted, view, &close);
        // Those of older edits belong to the older large image.
        if close.is_next || !images.is_current {
            let pieces = &mut app.loupe.pieces;
            is_waiting |= !pieces.update(ui.ctx(), &close, now) && close.shortcoming.is_none();
            pieces.paint(&painter, view.rect(), now);
        } else {
            app.loupe.pieces.clear();
            is_waiting |= close.shortcoming.is_none();
        }
        let again = match rest > 0.0 {
            true => close.again.min(Duration::from_secs_f64(rest)),
            false => close.again,
        };
        ui.ctx().request_repaint_after(again);
        if close.is_settled {
            prepare_neighbours(ui, app, view, near);
        }
        shortcoming = shortcoming.or(close.shortcoming);
    } else if let Some(image) = full {
        want_every_pixel(app, &mut wanted, true);
        let tiles = &mut app.loupe.full;
        is_waiting |= !tiles.update(ui.ctx(), &image, factor(&image), visible, false);
        tiles.paint(&painter, &image, view.rect());
        if (image.width as f32) < view.size().x - 1.0 {
            shortcoming = Some("the file has no more pixels that can be read".into());
        }
        if shortcoming.is_none() && app.look != Look::Original && app.library.lacks_pieces(id) {
            is_approximate = !is_waiting;
        }
        prepare_neighbours(ui, app, view, near);
    } else {
        app.loupe.full.clear();
        want_every_pixel(app, &mut wanted, false);
        if rest > 0.0 {
            // Zoomed in, it can be seen that something is still to come.
            is_waiting |= !view.is_fit();
            let rest = Duration::from_secs_f64(rest);
            ui.ctx().request_repaint_after(rest);
        } else {
            match app.library.image(id, Size::Full, app.look) {
                ImageState::Failed(reason) => shortcoming = Some(reason),
                ImageState::Missing => {}
                ImageState::Loading | ImageState::Ready(_) => is_waiting = true,
            }
        }
    }
    app.loupe.shows_full = app.loupe.full.is_shown() || app.loupe.pieces.is_shown();
    if is_approximate {
        message::in_the_corner(ui, app, rect, "Edits only approximate at this zoom");
    }
    mark(ui, app, rect, &wanted, is_waiting, shortcoming.as_deref());
}

/// With the zoom kept, the next photo needs all of its pixels too. They would go
/// again for each photo that is still to be developed.
fn prepare_neighbours(ui: &Ui, app: &mut CullerApp, view: &View, near: &[PhotoId]) {
    let mut all = app.loupe.photo.iter().chain(near);
    let is_edited = app.look != Look::Original;
    if is_edited && all.any(|&id| app.library.awaits_developed(id, Size::Large)) {
        return;
    }
    if !app.settings.keeps_zoom || view.is_fit() {
        return;
    }
    let bytes = view.size().x * view.size().y * 3.0;
    for &id in near {
        if !app.library.has_pieces(id, app.look) {
            if bytes < AHEAD {
                app.library.image(id, Size::Full, app.look);
            }
            continue;
        }
        let Some((width, height)) = app.library.framing(id).map(|framing| framing.shown_size())
        else {
            continue;
        };
        // As it will be seen there.
        let size = vec2(width as f32, height as f32);
        let next = View::new(size, view.area(), ui.pixels_per_point(), view.zoom());
        // One after the other.
        if wants_full(&next) && !app.library.pieces_ahead(id, next.visible(), level(&next)) {
            return;
        }
    }
}

/// How many pixels of an edited RAW are averaged for this, across and down.
fn level(view: &View) -> u32 {
    if view.factor() > EVERY_PIXEL { 1 } else { 2 }
}

/// How long this photo is still shown before it is worth more work.
fn rest_of(app: &CullerApp, now: f64) -> f64 {
    REST - (now - app.loupe.since)
}

/// The megapixels of photos that do not say.
const USUAL_SIZE: f64 = 30.0;

/// The large image alone, and that all else begins only after `rest`.
fn wanted(app: &CullerApp, id: PhotoId, images: &Images, rest: f64) -> Wanted {
    let large = |is_there| vec![need(app, id, Step::Large, is_there)];
    Wanted {
        target: Target {
            photo: id,
            look: app.look,
            is_close: false,
            pieces: None,
        },
        first: match images.large {
            ImageState::Loading => large(false),
            ImageState::Ready(_) => large(true),
            // It has ended, but not as it usually does.
            ImageState::Failed(_) | ImageState::Missing => Vec::new(),
        },
        then: None,
        rest: rest.max(0.0),
        is_one_of_many: app.is_comparing(),
    }
}

/// One step for the whole photo.
fn need(app: &CullerApp, id: PhotoId, step: Step, is_done: bool) -> Need {
    let kind = app.photo(id).map_or(FileKind::Raw, |photo| photo.kind);
    let metadata = app.library.metadata(id);
    let (width, height) = metadata.as_ref().map_or((0, 0), |it| it.dimensions);
    let amount = match f64::from(width) * f64::from(height) / 1e6 {
        0.0 => USUAL_SIZE,
        size => size,
    };
    let camera = metadata.filter(|_| kind == FileKind::Raw);
    Need {
        work: Work {
            step,
            kind,
            camera: camera.map_or(String::new(), |it| it.camera.clone()),
        },
        amount,
        there: if is_done { amount } else { 0.0 },
        has_begun: true,
    }
}

fn want_every_pixel(app: &CullerApp, wanted: &mut Wanted, is_there: bool) {
    let id = wanted.target.photo;
    wanted.target.is_close = true;
    let has_begun = wanted.rest <= 0.0 && wanted.first.iter().all(Need::is_done);
    wanted.then = Some(Need {
        has_begun,
        ..need(app, id, Step::Whole, is_there)
    });
}

fn want_pieces(app: &CullerApp, wanted: &mut Wanted, view: &View, close: &Close) {
    let (id, by) = (wanted.target.photo, level(view));
    // As good as the size that is known later, when the photo is unpacked.
    let size = (view.size() / by as f32).max(vec2(1.0, 1.0));
    let area = Area::of((size.x as u32, size.y as u32), view.visible(), 0);
    let count = area.count();
    let there = match (close.is_complete, close.is_next) {
        (true, _) => count,
        (false, true) => close.pieces.len().min(count.saturating_sub(1)),
        // Those are of older edits.
        (false, false) => 0,
    };
    wanted.target.is_close = true;
    let revision = app.library.image_revision(id).unwrap_or_default();
    wanted.target.pieces = Some((revision, by, area));
    wanted.first = vec![need(app, id, Step::Developed, close.is_next)];
    // If all pieces are there already, it makes no difference, and nobody sees when it ends.
    if close.is_kept || !close.is_complete {
        wanted.first.push(Need {
            has_begun: close.is_begun,
            ..need(app, id, Step::Opened, close.is_kept)
        });
    }
    wanted.then = Some(Need {
        amount: count as f64,
        there: there as f64,
        ..need(app, id, Step::Piece, false)
    });
}

/// Says in a corner if the photo is not as sharp as it should be.
fn mark(
    ui: &Ui,
    app: &mut CullerApp,
    rect: Rect,
    wanted: &Wanted,
    is_waiting: bool,
    shortcoming: Option<&str>,
) {
    let now = ui.input(|input| input.time);
    let loupe = &mut app.loupe;
    let mark = (loupe.loading).update(&mut loupe.times, wanted, is_waiting, now);
    let Some(mark) = mark else {
        if let Some(reason) = shortcoming {
            message::in_the_corner(ui, app, rect, &format!("Not at full sharpness: {reason}"));
        }
        return;
    };
    let again = Duration::from_secs_f64(mark.again);
    ui.ctx().request_repaint_after(again);
    match mark.percent {
        _ if !mark.is_shown => {}
        // The widest digits.
        Some(percent) => {
            let text = format!("Loading… {percent}%");
            message::in_a_steady_corner(ui, app, rect, &text, "Loading… 88%");
        }
        None => message::in_the_corner(ui, app, rect, "Loading…"),
    }
}

/// The next and the previous photo, as the arrows go.
pub fn neighbours(app: &CullerApp, id: PhotoId) -> Vec<PhotoId> {
    if app.is_comparing() {
        return app.compared_beside(id);
    }
    let shown = app.lineup();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_image_that_failed_is_not_one_that_is_done() {
        let folder = tempfile::tempdir().unwrap();
        let config = crate::app::tests::config_in(folder.path());
        let app = CullerApp::new(&eframe::egui::Context::default(), config);
        let image = PixelBuf {
            width: 1,
            height: 1,
            rgb: vec![0; 3],
        };
        for (large, is_done) in [
            (ImageState::Loading, Some(false)),
            (ImageState::Ready(image.into()), Some(true)),
            (ImageState::Failed("the drive does not answer".into()), None),
            (ImageState::Missing, None),
        ] {
            let images = Images {
                large,
                thumbnail: None,
                is_current: true,
                has_room: true,
            };
            let wanted = wanted(&app, PhotoId(1), &images, 0.0);
            assert_eq!(wanted.first.first().map(Need::is_done), is_done);
        }
    }

    #[test]
    fn nothing_is_opened_before_there_is_a_picture() {
        let folder = tempfile::tempdir().unwrap();
        let config = crate::app::tests::config_in(folder.path());
        let app = CullerApp::new(&eframe::egui::Context::default(), config);
        let images = Images {
            large: ImageState::Loading,
            thumbnail: None,
            is_current: true,
            has_room: true,
        };
        let area = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0));
        let view = View::new(vec2(6000.0, 4000.0), area, 1.0, Zoom::FIT);
        for is_begun in [false, true] {
            let close = Close {
                is_begun,
                ..Close::default()
            };
            let mut wanted = wanted(&app, PhotoId(1), &images, 0.0);
            want_pieces(&app, &mut wanted, &view, &close);
            let opened = wanted.first.iter().find(|it| it.work.step == Step::Opened);
            assert_eq!(opened.unwrap().has_begun, is_begun);
        }
    }
}
