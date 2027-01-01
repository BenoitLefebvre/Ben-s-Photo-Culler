//! Two to four photos side by side, zoomed and moved together.

use culler_core::PhotoId;
use culler_xmp::{Label, Rating};
use eframe::egui::{
    Align2, Button, CornerRadius, CursorIcon, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui,
    Vec2, WidgetInfo, pos2, vec2,
};

use super::loupe::{self, Images};
use super::{inspect, loupe_bar, marks, photo_menu, status};
use crate::app::{Around, CullerApp, Pane};
use crate::command::Command;
use crate::compare::{COUNTS, FRAME, Widths, arrange, fit_line, image_area, sharp};
use crate::jobs::{FOR_PIECES, FULL_RAW, MOST_FOR_FULL};
use crate::library::Size;
use crate::theme;
use crate::zoom::View;

/// Until the size of a photo is known.
const USUAL: Vec2 = vec2(3.0, 2.0);
const STAR: f32 = 13.0;

/// The entry in the menu of a photo.
pub fn entry(ui: &mut Ui, app: &mut CullerApp, photos: &[PhotoId]) {
    if app.is_comparing() {
        let text = match app.is_full_screen() {
            true => "Back to comparing",
            false => "Stop comparing",
        };
        let button = photo_menu::with_keys(Button::new(text), &Command::ToggleCompare, app);
        if ui.add(button).clicked() {
            app.run(Command::ToggleCompare);
        }
        return;
    }
    let button = photo_menu::with_keys(Button::new("Compare"), &Command::ToggleCompare, app);
    let button = ui.add_enabled(COUNTS.contains(&photos.len()), button);
    let button = button.on_disabled_hover_text("Select 2 to 4 photos first.");
    if button.clicked() {
        app.note_closed(ui.ctx());
        app.open_compare(photos);
    }
}

pub fn show(ui: &mut Ui, app: &mut CullerApp) {
    loupe::bar(ui, app);
    let (area, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    app.note_room(ui.ctx(), area);
    let mut panes = std::mem::take(&mut app.compare.panes);
    let shown = show_panes(ui, app, area, &mut panes);
    app.compare.panes = panes;
    // The menu is about all of them, whichever was clicked.
    for response in &shown {
        photo_menu::on_right_click(response, app, CullerApp::photos_for_menu);
    }
}

/// What is known of one photo in this frame.
struct Shown {
    images: Images,
    /// The size in its own pixels, and whether that is certain.
    size: Option<(Vec2, bool)>,
    place: Rect,
    response: Response,
}

/// Returns the places where they are.
fn show_panes(ui: &mut Ui, app: &mut CullerApp, area: Rect, panes: &mut [Pane]) -> Vec<Response> {
    // As the histogram knew it, which is drawn before this.
    let was_full = app.loupe.shows_full;
    let before = app.selection.focused();
    let others = panes.iter().filter(|pane| before != Some(pane.id));
    let sharp = others.clone().filter(|pane| pane.has_room);
    let sharp: Vec<_> = sharp.map(|pane| pane.id).collect();
    let others: Vec<_> = others.map(|pane| pane.id).collect();
    app.library.set_compared(before, &others, &sharp);

    let known: Vec<_> = panes
        .iter()
        .map(|pane| {
            let images = loupe::images(ui, app, pane.id);
            let size = loupe::size_of(app, pane.id, &images);
            (images, size)
        })
        .collect();
    let shapes: Vec<_> = (known.iter())
        .map(|(_, size)| size.map_or(USUAL, |(size, _)| size))
        .collect();
    let places = arrange(area.shrink(4.0), &shapes);
    let shown: Vec<_> = (panes.iter().zip(known).zip(places))
        .map(|((pane, (images, size)), place)| {
            let id = ui.scope_id().with(("compared", pane.id));
            Shown {
                images,
                size,
                place,
                response: ui.interact(place, id, Sense::click_and_drag()),
            }
        })
        .collect();

    for (pane, shown) in panes.iter().zip(&shown) {
        let is_clicked = shown.response.clicked() && !app.is_dismissing;
        if is_clicked && before != Some(pane.id) {
            app.focus_compared(pane.id);
        }
    }
    let focused = app.selection.focused();
    if app.loupe.photo != focused {
        match focused {
            // As the loupe does for a photo: scrolling that began in the grid is
            // not for these.
            Some(id) if app.loupe.photo.is_none() => {
                let now = ui.input(|input| input.time);
                app.loupe.change(id, false, now);
            }
            _ => {
                app.loupe.photo = focused;
                // Both were for the one before.
                app.loupe.toggle = None;
                app.loupe.grabbed = None;
            }
        }
        // The details were drawn before this.
        ui.ctx().request_repaint();
    }
    // A click that moves the focus does nothing else.
    let is_active = before == focused;
    zoom(
        ui,
        app,
        panes,
        &shown,
        is_active.then_some(focused).flatten(),
    );

    place_views(ui, app, panes, &shown);
    let view = panes.iter().find(|pane| Some(pane.id) == focused);
    let view = view.and_then(|pane| pane.view);
    app.loupe.zoom = view.map_or(app.loupe.zoom, |view| view.zoom());
    // The preview was drawn before this.
    if std::mem::replace(&mut app.loupe.view, view) != view {
        ui.ctx().request_repaint();
    }

    limit_full_images(app, panes, focused, &shown);
    let has_pieces = |pane: &Pane| app.library.has_pieces(pane.id, app.look);
    // Nobody's pieces hold up the large image that another one waits for.
    let are_developed = panes
        .iter()
        .all(|pane| !has_pieces(pane) || app.library.is_developed(pane.id, Size::Large));
    let awaits = panes.iter().zip(&shown).any(|(pane, shown)| {
        let view = pane.view.as_ref().filter(|_| pane.has_room);
        let is_next = !has_pieces(pane) || are_developed;
        view.is_some_and(|view| {
            is_next && loupe::awaits_full(app, pane.id, &shown.images, view, &pane.pieces)
        })
    });
    if app.library.await_full(awaits) {
        ui.ctx().request_repaint();
    }
    let responses = shown.iter().map(|shown| shown.response.clone()).collect();
    let mut shows_full = false;
    // The focused one first: no more than two are unpacked at once, and the first to ask
    // are the first to get it.
    let mut in_turn: Vec<_> = panes.iter_mut().zip(shown).collect();
    in_turn.sort_by_key(|(pane, _)| Some(pane.id) != focused);
    for (pane, mut shown) in in_turn {
        shown.images.has_room = pane.has_room;
        let is_focused = Some(pane.id) == focused;
        frame(ui, app, pane, &shown, is_focused);
        photo(ui, app, pane, &shown);
        shows_full |= is_focused && app.loupe.shows_full;
    }
    app.loupe.shows_full = shows_full;
    if shows_full != was_full {
        ui.ctx().request_repaint();
    }
    responses
}

fn place_views(ui: &Ui, app: &CullerApp, panes: &mut [Pane], shown: &[Shown]) {
    let scale = ui.pixels_per_point();
    for (pane, shown) in panes.iter_mut().zip(shown) {
        let shared = app.compare.shared;
        let view = |(size, _)| shared.view(size, image_area(shown.place), scale);
        pane.view = shown.size.map(view);
    }
}

/// What the pointer and the keys do to the zoom of all.
fn zoom(
    ui: &Ui,
    app: &mut CullerApp,
    panes: &mut [Pane],
    shown: &[Shown],
    active: Option<PhotoId>,
) {
    place_views(ui, app, panes, shown);
    aim(ui, app, panes, shown);
    for (pane, shown) in panes.iter().zip(shown) {
        let Some(view) = pane
            .view
            .filter(|_| shown.size.is_some_and(|(_, known)| known))
        else {
            continue;
        };
        let zoom = if active == Some(pane.id) {
            loupe::interact(ui, app, &shown.response, &view)
        } else {
            if shown.response.contains_pointer() && view.is_fit() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            loupe::drag(ui, &shown.response, &view)
                .or_else(|| loupe::scroll(ui, app.loupe.steps, &shown.response, &view))
        };
        if let Some(zoom) = zoom {
            let after = View::new(view.size(), view.area(), ui.pixels_per_point(), zoom);
            app.compare.shared = app.compare.shared.followed(&view, &after);
            return;
        }
    }
}

/// The key for the default zoom zooms the focused photo, but around the pointer
/// also if that is on another one.
fn aim(ui: &Ui, app: &mut CullerApp, panes: &[Pane], shown: &[Shown]) {
    if app.loupe.toggle != Some(Around::Pointer) {
        return;
    }
    let focused = app.selection.focused();
    let focused = panes.iter().find(|pane| Some(pane.id) == focused);
    let under = panes.iter().zip(shown).find_map(|(pane, shown)| {
        let at = ui.ctx().pointer_hover_pos()?;
        let rect = pane.view?.rect();
        let is_on = shown.response.contains_pointer() && rect.contains(at);
        is_on.then(|| (at - rect.min) / rect.size())
    });
    if let Some(view) = focused.and_then(|pane| pane.view)
        && let Some(part) = under
    {
        let at = view.rect().min + part * view.rect().size();
        app.loupe.toggle = Some(Around::Click(at));
    }
}

/// Only as many photos get all of their pixels as there is memory for, the
/// focused one first. Else they would push each other out of it without end.
fn limit_full_images(
    app: &CullerApp,
    panes: &mut [Pane],
    focused: Option<PhotoId>,
    shown: &[Shown],
) {
    let bytes = |size: Vec2| size.x * size.y * 3.0;
    let needs: Vec<_> = (panes.iter().zip(shown))
        .map(|(pane, shown)| {
            let pixels = shown.size.map_or(0.0, |(size, _)| size.x * size.y);
            if !app.library.has_pieces(pane.id, app.look) {
                return (pixels * 3.0, pixels * (FULL_RAW as f32 - 3.0));
            }
            let seen = pane.view.map_or(0.0, |view| view.visible().area());
            let unpacked = app.library.bytes_unpacked(pane.id);
            (unpacked + pixels * 3.0 * seen, FOR_PIECES as f32)
        })
        .collect();
    let sizes: Vec<_> = (shown.iter())
        .map(|shown| shown.size.map_or(Vec2::ZERO, |(size, _)| size))
        .collect();
    let edge = Size::Large.max_edge().map_or(f32::MAX, |edge| edge as f32);
    let large = |size: &Vec2| bytes(*size * (edge / size.max_elem().max(1.0)).min(1.0));
    // Some is left for thumbnails and warnings.
    let larges = sizes.iter().map(large).sum::<f32>();
    let room = app.library.memory_limit() as f32 * 0.95 - larges;
    let focused = panes.iter().position(|pane| Some(pane.id) == focused);
    let is_sharp = sharp(&needs, focused, room, MOST_FOR_FULL as f32 - larges);
    for (pane, is_sharp) in panes.iter_mut().zip(is_sharp) {
        pane.has_room = is_sharp;
    }
}

fn photo(ui: &mut Ui, app: &mut CullerApp, pane: &mut Pane, shown: &Shown) {
    let area = image_area(shown.place);
    let Some(view) = pane.view else {
        loupe::nothing_to_show(ui, area, &shown.images);
        return;
    };
    // What the loupe draws with is that of this photo for now.
    let mut swap = |app: &mut CullerApp| {
        std::mem::swap(&mut app.loupe.large, &mut pane.large);
        std::mem::swap(&mut app.loupe.full, &mut pane.full);
        std::mem::swap(&mut app.loupe.pieces, &mut pane.pieces);
        std::mem::swap(&mut app.loupe.waiting, &mut pane.waiting);
    };
    swap(app);
    loupe::paint(ui, app, pane.id, &shown.images, &view, area, &[]);
    swap(app);
    if shown.images.is_current {
        let painter = ui.painter().with_clip_rect(area);
        inspect::marks(ui, app, &painter, pane.id, inspect::IN_LOUPE, view.rect());
        inspect::legend(ui, app, pane.id, area);
    }
}

/// The frame, which marks the photo that the keys are for, and the line below the
/// photo: its name, what it is rated, and how large it is shown.
fn frame(ui: &Ui, app: &CullerApp, pane: &Pane, shown: &Shown, is_focused: bool) {
    let Some(photo) = app.photo(pane.id) else {
        return;
    };
    let name = crate::tree::name(&photo.primary);
    let text = format!("Photo {name}{}", inspect::suffix(app, pane.id));
    let info = || WidgetInfo::selected(Role::Image, true, is_focused, &text);
    shown.response.widget_info(info);

    let painter = ui.painter();
    let image = image_area(shown.place);
    let corners = CornerRadius::same(3);
    let fill = match is_focused {
        true => theme::SELECTED,
        false => theme::PANEL,
    };
    let line = Rect::from_min_max(pos2(shown.place.left(), image.bottom()), shown.place.max);
    painter.rect_filled(line, corners, fill);
    if is_focused {
        let stroke = Stroke::new(FRAME, theme::ACCENT);
        painter.rect_stroke(shown.place, corners, stroke, StrokeKind::Inside);
    }

    let row = line.shrink2(vec2(FRAME + 6.0, 0.0));
    let middle = row.center().y - FRAME / 2.0;
    let font = theme::small();
    let width = |text: &str| {
        let text = painter.layout_no_wrap(text.to_owned(), font.clone(), theme::TEXT);
        text.size().x
    };
    let zoom = pane
        .view
        .as_ref()
        .map_or(String::new(), loupe_bar::zoom_text);
    let percent = pane
        .view
        .map_or(String::new(), |view| loupe_bar::percent(view.factor()));
    let (count, is_rejected) = match photo.xmp.rating {
        Some(Rating::Stars(stars)) => (stars, false),
        Some(Rating::Rejected) => (0, true),
        None => (0, false),
    };
    let number = count.to_string();
    let rating = match (count, is_rejected) {
        (_, true) => [STAR + 4.0; 2],
        (0, _) => [0.0; 2],
        (1, _) => [STAR + 4.0; 2],
        (stars, _) => [f32::from(stars) * STAR + 4.0, width(&number) + STAR + 5.0],
    };
    let widths = Widths {
        name: width(&name),
        zoom: [width(&zoom) + 8.0, width(&percent) + 8.0],
        rating,
        label: if photo.xmp.label.is_some() { 26.0 } else { 0.0 },
    };
    let fitted = fit_line(row.width(), &widths);

    let mut said = vec![zoom.clone()];
    let mut right = row.right();
    if fitted.has_zoom {
        let text = if fitted.is_zoom_short { percent } else { zoom };
        let at = pos2(right, middle);
        let place = painter.text(at, Align2::RIGHT_CENTER, text, font.clone(), theme::TEXT);
        right = place.left() - 8.0;
    }
    if let Some(label) = &photo.xmp.label {
        let swatch = Rect::from_center_size(pos2(right - 10.0, middle), vec2(20.0, 10.0));
        marks::label(painter, swatch, label);
        right = swatch.left() - 6.0;
        said.push(match label {
            Label::Other(name) => format!("label {name}"),
            label => format!("{} label", theme::label_name(label)),
        });
    }
    if is_rejected {
        let stroke = Stroke::new(1.8, theme::TEXT);
        marks::cross(painter, pos2(right - STAR / 2.0, middle), 5.5, stroke);
        said.push("rejected".into());
    } else if count > 0 {
        let drawn = if fitted.is_rating_short { 1 } else { count };
        for star in 0..drawn {
            let x = right - (f32::from(star) + 0.5) * STAR;
            marks::star(painter, pos2(x, middle), 5.5, theme::TEXT);
        }
        if drawn < count {
            let at = pos2(right - STAR - 1.0, middle);
            painter.text(at, Align2::RIGHT_CENTER, number, font.clone(), theme::TEXT);
        }
        said.push(status::plural(count.into(), "star"));
    }
    let shortened = marks::shorten(ui, &name, &font, fitted.name);
    let is_whole = shortened == name;
    painter.text(
        row.left_center() - vec2(0.0, FRAME / 2.0),
        Align2::LEFT_CENTER,
        shortened,
        font,
        theme::TEXT,
    );
    let id = shown.response.id.with("line");
    let said = format!("{name}: {}", said.join(", "));
    let response = ui.interact(line, id, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &said));
    if !is_whole {
        response.on_hover_text(name);
    }
}
