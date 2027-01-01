//! "Thumbnails only": pictures close together, each as wide as its own shape.

#[path = "support/raw.rs"]
mod raw;
mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::Mode;
use culler_app::library::{Look, Size};
use culler_app::settings::{THUMBNAIL_SIZES, View};
use culler_app::title_bar::TitleBar;
use culler_app::ui_zoom::UiZoom;
use culler_core::Section;
use eframe::egui::accesskit::Role;
use eframe::egui::{
    Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, Options, PointerButton, Popup, Pos2,
    Rect, TouchPhase, Vec2, vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use support::exif::Exif;
use support::*;
use window::{CMD, Window};

const WIDE: (u32, u32) = (60, 40);
const TALL: (u32, u32) = (40, 60);
const SQUARE: (u32, u32) = (48, 48);
const PANORAMA: (u32, u32) = (600, 60);
const GAP: f32 = 4.0;
/// Of the corners of a picture, so that it can be seen whether all of it is there.
const CORNER: [u8; 3] = [250, 230, 0];

const MIXED: [(u32, u32); 6] = [WIDE, TALL, WIDE, SQUARE, TALL, WIDE];

fn picture((width, height): (u32, u32), color: [u8; 3]) -> RgbImage {
    let side = width.min(height) / 5;
    RgbImage::from_fn(width, height, |x, y| {
        let is_end = |at: u32, length: u32| at < side || at >= length - side;
        match is_end(x, width) && is_end(y, height) {
            true => Rgb(CORNER),
            false => Rgb(color),
        }
    })
}

/// Photos of these shapes, called p000 and so on.
fn shaped(shapes: impl IntoIterator<Item = (u32, u32)>, color: [u8; 3]) -> Fixture {
    let fixture = Fixture::new();
    for (n, size) in shapes.into_iter().enumerate() {
        let path = fixture.path(&format!("p{n:03}.png"));
        picture(size, color).save(path).unwrap();
    }
    fixture
}

fn mixed(count: usize) -> Fixture {
    shaped((0..count).map(|n| MIXED[n % MIXED.len()]), BLUE)
}

/// Until the last sorting is done.
fn settle(window: &mut Window) {
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run_steps(8);
}

fn opened(fixture: &Fixture, size: Vec2, count: usize) -> Window {
    let mut config = fixture.window_config();
    config.library.journal = Some(fixture.config.path().join("file-work.jsonl"));
    config.settings.thumbnails_only = true;
    let mut window = Window::new(config, size, 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        app.library.progress() == (count, count) && app.selection.visible().len() == count
    });
    settle(&mut window);
    window
}

const SMALL: Vec2 = vec2(900.0, 600.0);
const LARGE: Vec2 = vec2(1440.0, 900.0);

fn cells(window: &Window) -> Vec<(String, Rect)> {
    let cells = window.harness.query_all_by_role(Role::ListBoxOption);
    let named = cells.map(|cell| (cell.accesskit_node().label().unwrap(), cell.rect()));
    let photos = named.filter(|(name, _)| name.contains(".png") || name.contains(".jpg"));
    photos
        .map(|(name, rect)| (name[..4].to_owned(), rect))
        .collect()
}

fn find(window: &Window, name: &str) -> Option<Rect> {
    let cells = cells(window);
    cells.iter().find(|(it, _)| it == name).map(|(_, at)| *at)
}

#[track_caller]
fn cell(window: &Window, name: &str) -> Rect {
    find(window, name).unwrap_or_else(|| panic!("no {name} in {:?}", cells(window)))
}

/// The cells from left to right, row by row.
fn rows(window: &Window) -> Vec<Vec<Rect>> {
    let mut rows: Vec<Vec<Rect>> = Vec::new();
    for (_, cell) in cells(window) {
        match rows.last_mut() {
            Some(row) if row[0].top() == cell.top() => row.push(cell),
            _ => rows.push(vec![cell]),
        }
    }
    rows
}

fn count(window: &mut Window, area: Rect, is_so: impl Fn([u8; 3]) -> bool) -> usize {
    let image = window.harness.render().unwrap();
    let across = area.left().round() as u32..area.right().round() as u32;
    let down = area.top().round() as u32..area.bottom().round() as u32;
    let all = down.flat_map(|y| across.clone().map(move |x| (x, y)));
    let colors = all.map(|(x, y)| image.get_pixel(x, y).0);
    colors.filter(|[r, g, b, _]| is_so([*r, *g, *b])).count()
}

fn near(one: [u8; 3], other: [u8; 3]) -> bool {
    one.iter().zip(other).all(|(a, b)| a.abs_diff(b) < 40)
}

fn button(window: &mut Window, pos: Pos2, pressed: bool) {
    window.harness.event(Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
    window.harness.step();
}

#[test]
fn pictures_stand_close_and_fill_each_row() {
    let fixture = mixed(60);
    for (size, wanted) in [(SMALL, 130.0), (LARGE, 130.0), (LARGE, 260.0)] {
        let mut window = opened(&fixture, size, 60);
        window.app().settings.thumbnail_size = wanted;
        window.harness.run_steps(4);
        let rows = rows(&window);
        assert!(rows.len() > 2, "{rows:?}");
        let (left, right) = (rows[0][0].left(), rows[0].last().unwrap().right());
        for row in &rows[..rows.len() - 1] {
            assert_eq!((row[0].left(), row.last().unwrap().right()), (left, right));
            for pair in row.windows(2) {
                assert!((pair[1].left() - pair[0].right() - GAP).abs() < 0.01);
            }
        }
        for pair in rows.windows(2) {
            assert!((pair[1][0].top() - pair[0][0].bottom() - GAP).abs() < 0.01);
        }
        // Each is as wide as its shape, and none is cut off.
        for (n, (_, cell)) in cells(&window).into_iter().enumerate().take(6) {
            let (width, height) = MIXED[n];
            let expected = cell.height() * width as f32 / height as f32;
            // With room for the marks.
            let difference = cell.width() - expected.max(60.0);
            assert!(difference.abs() < 1.6, "{n}: {cell:?}");
            if expected < 60.0 {
                continue;
            }
            for corner in [
                cell.left_top() + vec2(3.0, 3.0),
                cell.right_top() + vec2(-3.0, 3.0),
                cell.left_bottom() + vec2(3.0, -3.0),
                cell.right_bottom() - vec2(3.0, 3.0),
            ] {
                let spot = Rect::from_center_size(corner, vec2(2.0, 2.0));
                let yellow = |[r, g, b]: [u8; 3]| r > 200 && g > 190 && b < 120;
                assert_eq!(count(&mut window, spot, yellow), 4, "{n}");
            }
        }
    }
}

#[test]
fn very_wide_and_very_tall_pictures_are_shown_whole() {
    let shapes = [WIDE, WIDE, PANORAMA, (20, 400), WIDE, WIDE, WIDE];
    let fixture = shaped(shapes, BLUE);
    let mut window = opened(&fixture, SMALL, 7);
    let wide = cell(&window, "p002");
    assert!((wide.aspect_ratio() - 10.0).abs() < 0.3, "{wide:?}");
    assert!(wide.height() < cell(&window, "p000").height() - 20.0);
    let tall = cell(&window, "p003");
    assert!(tall.width() >= 60.0 && tall.height() > 100.0);
    // In the middle, as wide as its shape.
    let blue = |c| near(c, BLUE);
    let row = Rect::from_center_size(tall.center(), vec2(tall.width(), 1.0));
    let across = count(&mut window, row, blue) as f32;
    assert!((across - tall.height() / 20.0).abs() <= 2.0, "{across}");
}

#[test]
fn the_slider_sets_the_height_and_the_checkbox_keeps_the_size() {
    let fixture = shaped([WIDE; 80], BLUE);
    let mut window = opened(&fixture, LARGE, 80);
    let mut before = 0.0;
    for size in [130.0, 200.0, 300.0] {
        window.app().settings.thumbnail_size = size;
        window.harness.run_steps(4);
        let tight = cell(&window, "p000");
        assert!(tight.height() > before + 20.0);
        before = tight.height();
        window.click("Thumbnails only");
        assert_eq!(window.app().settings.thumbnail_size, size);
        // The picture in a cell with a name.
        let width = cell(&window, "p000").width() - 14.0;
        let part = tight.width() / width;
        assert!((0.75..1.35).contains(&part), "{size}: {part}");
        window.click("Thumbnails only");
        assert_eq!(cell(&window, "p000"), tight);
    }
}

/// With what is on screen not read yet.
fn unread(fixture: &Fixture, gate: &Gate, count: usize) -> Window {
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    config.settings.thumbnails_only = true;
    let mut window = Window::new(config, SMALL, 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the list", |app| app.selection.visible().len() == count);
    settle(&mut window);
    window
}

fn until_read(window: &mut Window, count: usize) {
    window.until("the photos", |app| app.library.progress() == (count, count));
    settle(window);
}

#[test]
fn shapes_that_become_known_move_nothing_under_a_pressed_pointer() {
    let gate = Gate::new();
    let fixture = shaped([TALL; 60], BLUE);
    let mut window = unread(&fixture, &gate, 60);
    let usual = cell(&window, "p004");
    assert!((usual.aspect_ratio() - 1.5).abs() < 0.05, "{usual:?}");
    let at = usual.center();
    window.harness.hover_at(at);
    window.harness.step();
    // Else it is no click when it ends.
    let now = window.harness.ctx.input(|input| input.time);
    window.harness.input_mut().time = Some(now);
    button(&mut window, at, true);
    gate.open();
    until_read(&mut window, 60);
    assert_eq!(cell(&window, "p004"), usual, "the button is down");
    button(&mut window, at, false);
    assert_eq!(window.selected(), ["p004"]);
    assert_eq!(cell(&window, "p004"), usual, "a double click may follow");
    window.harness.input_mut().time = None;
    // Now it can go to its place. The row stays where it was on screen, unless there is
    // nothing above to scroll to.
    window.harness.run_steps(12);
    let now = cell(&window, "p004");
    assert!((now.aspect_ratio() - 2.0 / 3.0).abs() < 0.05, "{now:?}");
    window.press(Key::Num3);
    assert_eq!(window.rating("p004"), Some(Rating::Stars(3)));
}

#[test]
fn what_is_looked_at_stays_when_shapes_become_known() {
    let gate = Gate::new();
    let fixture = shaped([TALL; 200], BLUE);
    let mut window = unread(&fixture, &gate, 200);
    window.click_cell("p000.png", Modifiers::NONE);
    for _ in 0..12 {
        window.press(Key::ArrowDown);
    }
    // To the middle, where it has room on all sides.
    for _ in 0..2 {
        window.press(Key::ArrowUp);
    }
    window.harness.event(Event::PointerGone);
    window.harness.run_steps(12);
    let name = window.selected().remove(0);
    let before = cell(&window, &name);
    gate.open();
    until_read(&mut window, 200);
    let after = cell(&window, &name);
    assert!(after.width() < before.width() - 20.0, "{after:?}");
    assert!(
        (after.top() - before.top()).abs() < 1.0,
        "{before:?} {after:?}"
    );
}

#[test]
fn a_new_crop_gives_the_picture_another_place_without_distorting_it() {
    let fixture = mixed(12);
    let mut window = opened(&fixture, SMALL, 12);
    assert!(cell(&window, "p000").aspect_ratio() > 1.4);
    fixture.write(
        "p000.xmp",
        sidecar(&format!(r#"crs:ProcessVersion="15.4" {CROP}"#)),
    );
    window.app().library.refocused();
    let start = Instant::now();
    while cell(&window, "p000").aspect_ratio() > 0.8 {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    let shape = cell(&window, "p000").aspect_ratio();
    assert!((shape - 0.75).abs() < 0.03, "{shape}");
}

/// As with raw files whose preview is of another shape than the photo.
#[test]
fn a_picture_of_another_shape_than_its_photo_gets_its_own_place() {
    let tools = tempfile::tempdir().unwrap();
    let script = tools.path().join("decoder");
    // The size of the photo is said to be 800 x 1200, not 1200 x 800.
    let swap = r#"$| = 1; while (sysread(STDIN, $_, 65536)) {
        s/\xb0\x04\0\0\x20\x03\0\0/\x20\x03\0\0\xb0\x04\0\0/; print }"#;
    let text = format!("#!/bin/sh\n'{DECODER}' | perl -e '{swap}'\n");
    fs::write(&script, text).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let fixture = Fixture::new();
    for n in 0..3 {
        let image = picture((1200, 800), BLUE);
        fixture.write(&format!("p{n:03}.jpg"), jpeg(&image, None));
    }
    let mut config = fixture.window_config();
    config.library.decoder = script;
    config.settings.thumbnails_only = true;
    let mut window = Window::new(config, SMALL, 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (3, 3));
    let id = window.id("p000");
    assert_eq!(window.app().library.shown_size(id), (800, 1200));
    settle(&mut window);
    window.harness.run_steps(12);
    let shape = cell(&window, "p000").aspect_ratio();
    assert!((shape - 1.5).abs() < 0.03, "{shape}");
    let count = window.app().arranged();
    settle(&mut window);
    assert_eq!(window.app().arranged(), count);
}

#[test]
fn rows_are_laid_out_only_when_something_changes() {
    let fixture = mixed(60);
    let mut window = opened(&fixture, SMALL, 60);
    let before = window.app().arranged();
    window.press(Key::ArrowRight);
    window.press(Key::Num4);
    for _ in 0..5 {
        window.press(Key::ArrowDown);
    }
    settle(&mut window);
    assert_eq!(window.app().arranged(), before);
    window.app().settings.thumbnail_size = 300.0;
    window.harness.run_steps(4);
    assert_eq!(window.app().arranged(), before + 1);
}

#[test]
fn up_and_down_go_to_the_nearest_and_lead_back() {
    let fixture = mixed(90);
    let mut window = opened(&fixture, SMALL, 90);
    for start in ["p001", "p003", "p004"] {
        window.click_cell(&format!("{start}.png"), Modifiers::NONE);
        let mut way = vec![start.to_owned()];
        for _ in 0..6 {
            let from = cell(&window, way.last().unwrap());
            window.press(Key::ArrowDown);
            let name = window.selected().remove(0);
            let to = cell(&window, &name);
            assert_ne!(from, to);
            assert!(!way.contains(&name));
            way.push(name);
        }
        for name in way.iter().rev().skip(1) {
            window.press(Key::ArrowUp);
            assert_eq!(window.selected(), [name.as_str()]);
        }
    }
    let mut window = opened(&fixture, SMALL, 90);
    // The nearest of the row below.
    window.click_cell("p002.png", Modifiers::NONE);
    let from = cell(&window, "p002");
    window.press(Key::ArrowDown);
    let name = window.selected().remove(0);
    let to = cell(&window, &name);
    assert!(
        to.x_range().contains(from.center().x)
            || to.x_range().expand(GAP).contains(from.center().x)
    );
    // Left and right go through all.
    window.click_cell("p000.png", Modifiers::NONE);
    for n in 1..20 {
        window.press(Key::ArrowRight);
        assert_eq!(window.selected(), [format!("p{n:03}")]);
    }
    window.press_with(Modifiers::SHIFT, Key::ArrowDown);
    assert!(window.selected().len() > 2);
    window.press_with(CMD, Key::A);
    assert_eq!(window.selected().len(), 90);
}

#[test]
fn a_click_on_another_photo_begins_anew() {
    let fixture = mixed(90);
    let mut window = opened(&fixture, SMALL, 90);
    let row = rows(&window)[1].clone();
    let name = |window: &Window, at: Rect| {
        let cells = cells(window);
        cells.into_iter().find(|(_, cell)| *cell == at).unwrap().0
    };
    let (first, last) = (name(&window, row[0]), name(&window, *row.last().unwrap()));
    window.click_cell(&format!("{first}.png"), Modifiers::NONE);
    window.press(Key::ArrowDown);
    let below = window.selected().remove(0);
    window.click_cell(&format!("{last}.png"), Modifiers::NONE);
    window.press(Key::ArrowDown);
    assert_ne!(window.selected(), [below]);
    window.press(Key::ArrowUp);
    assert_eq!(window.selected(), [last]);
}

#[test]
fn the_highlight_is_seen_on_light_and_dark_photos() {
    for color in [[255, 255, 255], [0, 0, 0]] {
        let fixture = Fixture::new();
        for name in ["p000", "p001", "p002"] {
            let image = RgbImage::from_pixel(60, 40, Rgb(color));
            image.save(fixture.path(&format!("{name}.png"))).unwrap();
        }
        let mut window = opened(&fixture, SMALL, 3);
        window.click_cell("p000.png", Modifiers::NONE);
        window.click_cell("p001.png", CMD);
        window.harness.event(Event::PointerGone);
        window.harness.run_steps(4);
        let is_line = |[r, g, b]: [u8; 3]| g > 170 && b > 170 && r < 130;
        let mut wide = |name: &str| {
            let cell = cell(&window, name);
            let across = Rect::from_min_size(cell.left_center(), vec2(12.0, 1.0));
            // Nothing around it, not even a plate.
            let around = Rect::from_min_size(cell.left_center() - vec2(GAP, 0.0), vec2(GAP, 1.0));
            let plain = count(&mut window, around, |c| near(c, [0x24; 3]));
            (count(&mut window, across, is_line), plain)
        };
        let (other, focused, none) = (wide("p000"), wide("p001"), wide("p002"));
        assert_eq!(focused, (4, 4));
        assert!((1..=2).contains(&other.0) && other.1 == 4, "{other:?}");
        assert_eq!(none, (0, 4));

        // Under the pointer, a thin one that is not of the color of the photo.
        let hovered = cell(&window, "p002");
        window.harness.hover_at(hovered.center());
        window.harness.run_steps(2);
        let edge = Rect::from_min_size(hovered.left_center(), vec2(3.0, 1.0));
        let other = count(&mut window, edge, |c| !near(c, color));
        assert!((1..=2).contains(&other), "{color:?}: {other}");
    }
}

#[test]
fn a_narrow_picture_keeps_all_its_marks_to_itself() {
    let fixture = shaped([TALL; 9], [0, 0, 0]);
    fixture.write("p001.xmp", sidecar(r#"xmp:Rating="5" xmp:Label="Red""#));
    let mut window = opened(&fixture, SMALL, 9);
    window.app().settings.thumbnail_size = 130.0;
    window.harness.run_steps(6);
    let marked = cell(&window, "p001");
    assert!(marked.width() < 80.0, "{marked:?}");
    let middle = marked.shrink2(vec2(0.0, 20.0));
    let white = |color: [u8; 3]| color.iter().all(|&v| v > 200);
    for beside in ["p000", "p002"] {
        let beside = cell(&window, beside);
        assert_eq!(count(&mut window, beside, white), 0);
    }
    assert!(count(&mut window, marked, white) > 60);
    let red = |[r, g, b]: [u8; 3]| r > 150 && g < 110 && b < 110;
    assert!(count(&mut window, middle.union(marked), red) > 40);
}

/// Then p000 is alone, and p001 to p004 are a stack.
fn stacked() -> Fixture {
    let fixture = Fixture::new();
    for (n, millis) in [0, 9000, 9200, 9400, 9600, 30_000].into_iter().enumerate() {
        let image = RgbImage::from_pixel(60, 40, Rgb(BLUE));
        let bytes = jpeg(&image, Some(Exif::at(millis).bytes()));
        fixture.write(&format!("p{n:03}.jpg"), bytes);
    }
    fixture
}

#[test]
fn a_stack_looks_like_one_and_opens() {
    let fixture = stacked();
    let mut config = fixture.window_config();
    config.settings.thumbnails_only = true;
    let mut window = Window::new(config, LARGE, 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the stack", |app| {
        app.library.progress() == (6, 6) && app.selection.visible().len() == 3
    });
    settle(&mut window);
    // Its picture is as large as any other, up to all its edges, with nothing behind it.
    let (alone, closed) = (cell(&window, "p000"), cell(&window, "p001"));
    assert!((alone.size() - closed.size()).abs().max_elem() <= 1.0);
    assert_eq!(closed.left() - alone.right(), GAP);
    for place in [alone, closed] {
        assert_eq!(not_blue_at_the_edges(&mut window, place), 0);
    }
    assert!(sign(&mut window, "Open the stack of 4 at “p001.jpg”") > 20);
    window.click("Open the stack of 4 at “p001.jpg”");
    assert_eq!(cells(&window).len(), 6);
    // The first one has the line around a selected photo.
    for name in ["p002", "p003", "p004"] {
        let place = cell(&window, name);
        assert_eq!(not_blue_at_the_edges(&mut window, place), 0);
    }
    assert!(sign(&mut window, "Close the stack of 4 at “p002.jpg”") > 20);
    let (one, next) = (cell(&window, "p001"), cell(&window, "p002"));
    // Joined in the gap between them.
    let gap = Rect::from_min_max(one.right_top(), next.left_bottom());
    let ground = count(&mut window, gap, |c| near(c, [0x2f; 3]) && c != [0x24; 3]);
    assert!(ground as f32 > one.height() * 3.0, "{ground}");
    window.click("Close the stack of 4 at “p001.jpg”");
    assert_eq!(cells(&window).len(), 3);
}

fn not_blue_at_the_edges(window: &mut Window, place: Rect) -> usize {
    let inner = place.shrink(2.0);
    count(window, place, |c| !near(c, BLUE)) - count(window, inner, |c| !near(c, BLUE))
}

/// How much white there is in the left half of this button, where its icon is.
fn sign(window: &mut Window, button: &str) -> usize {
    let mut place = window.harness.get_by_label(button).rect().shrink(4.0);
    place.max.x = place.center().x;
    count(window, place, |color| color.iter().all(|&v| v > 150))
}

#[test]
fn the_number_of_a_stack_is_without_its_icon_on_a_narrow_picture() {
    for (shape, has_icon) in [(WIDE, true), (TALL, true), ((10, 120), false)] {
        let fixture = Fixture::new();
        for n in 0..3 {
            let exif = Exif::at(n * 200);
            let bytes = jpeg(&picture(shape, BLUE), Some(exif.bytes()));
            fixture.write(&format!("p{n:03}.jpg"), bytes);
        }
        let mut config = fixture.window_config();
        config.settings.thumbnails_only = true;
        let mut window = Window::new(config, SMALL, 1.0);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the stack", |app| {
            app.library.progress() == (3, 3) && app.selection.visible().len() == 1
        });
        settle(&mut window);
        let name = "Open the stack of 3 at “p000.jpg”";
        let place = window.harness.get_by_label(name).rect();
        assert_eq!(place.width() > 34.0, has_icon, "{shape:?} {place:?}");
        window.click(name);
        assert_eq!(cells(&window).len(), 3);
    }
}

#[test]
fn folders_are_small_and_before_the_photos() {
    let fixture = mixed(12);
    for name in ["Out", "Picks", "Third"] {
        fs::create_dir(fixture.path(name)).unwrap();
    }
    let mut window = opened(&fixture, LARGE, 12);
    let folder = |window: &Window, name: &str| window.cell(&format!("{name}, folder")).rect();
    let (out, picks) = (folder(&window, "Out"), folder(&window, "Picks"));
    assert!(out.height() < 45.0 && out.top() == picks.top());
    let first = cell(&window, "p000");
    assert!((first.top() - out.bottom() - GAP).abs() < 0.01);
    // The arrows go on from the folders to the photos and back.
    window.click_cell("Picks, folder", Modifiers::NONE);
    window.press(Key::ArrowDown);
    assert_eq!(window.selected().len(), 1);
    window.press(Key::ArrowUp);
    assert_eq!(window.focused_tile().as_deref(), Some("Picks"));

    // A photo is dragged there.
    window.harness.run_steps(30);
    let from = cell(&window, "p003").center();
    window.harness.hover_at(from);
    button(&mut window, from, true);
    window.harness.hover_at(from - vec2(20.0, 20.0));
    window.harness.run_steps(2);
    window.harness.hover_at(out.center());
    window.harness.run_steps(3);
    button(&mut window, out.center(), false);
    window.until("the move", |app| app.library.photos().len() == 11);
    assert!(fixture.path("Out/p003.png").is_file());
}

#[test]
fn a_panorama_gets_a_larger_image() {
    let fixture = shaped([WIDE, WIDE], BLUE);
    let wide = picture((2000, 200), BLUE);
    fixture.write("p002.jpg", jpeg(&wide, None));
    let size = vec2(1900.0, 900.0);
    let mut window = opened(&fixture, size, 3);
    let place = cell(&window, "p002");
    assert!(place.width() > 1100.0, "{place:?}");
    window.until("the image", |app| app.held_textures().1 == 1);
    // On a screen with twice the pixels it needs all there is.
    let mut window = at_twice_the_pixels(&fixture, size, 3);
    window.until("the image", |app| app.held_textures().0 > 2000 * 200 * 4);
}

#[test]
fn a_menu_and_a_drag_keep_the_pictures_where_they_are() {
    for is_drag in [false, true] {
        let gate = Gate::new();
        let fixture = shaped([TALL; 60], BLUE);
        let mut window = unread(&fixture, &gate, 60);
        let usual = cell(&window, "p004");
        if is_drag {
            window.harness.hover_at(usual.center());
            button(&mut window, usual.center(), true);
            window.harness.hover_at(usual.center() + vec2(30.0, 10.0));
            window.harness.run_steps(2);
        } else {
            window.right_click("p004.png");
            window.harness.run_steps(12);
        }
        assert_eq!(Popup::is_any_open(&window.harness.ctx), !is_drag);
        gate.open();
        until_read(&mut window, 60);
        window.harness.run_steps(12);
        assert_eq!(cell(&window, "p004"), usual, "{is_drag}");
        window.press(Key::Escape);
        if is_drag {
            button(&mut window, usual.center(), false);
        }
        window.harness.run_steps(16);
        assert!(cell(&window, "p004").aspect_ratio() < 0.8, "{is_drag}");
    }
}

#[test]
fn a_photo_far_down_is_opened_with_a_double_click() {
    let fixture = mixed(90);
    let mut window = opened(&fixture, SMALL, 90);
    window.click_cell("p000.png", Modifiers::NONE);
    for _ in 0..12 {
        window.press(Key::ArrowDown);
    }
    settle(&mut window);
    let rows = rows(&window);
    let mut on_screen = rows.iter().filter(|row| row[0].bottom() < SMALL.y - 34.0);
    let at = on_screen.next_back().unwrap().last().unwrap().center();
    let cells = cells(&window);
    let name = &cells.iter().find(|(_, cell)| cell.contains(at)).unwrap().0;
    window.harness.hover_at(at);
    window.harness.step();
    let slowly = |options: &mut Options| options.input_options.max_double_click_delay = 1.0;
    window.harness.ctx.options_mut(slowly);
    for pressed in [true, false, true, false] {
        button(&mut window, at, pressed);
    }
    window.harness.run_steps(3);
    assert_eq!(window.selected(), [name.as_str()]);
    assert!(window.app().mode == Mode::Loupe, "it is not open");
}

#[test]
fn what_is_on_screen_is_read_first() {
    let tools = tempfile::tempdir().unwrap();
    let (script, requests) = (tools.path().join("decoder"), tools.path().join("requests"));
    let open = tools.path().join("open");
    // Writes down what it is asked, once the test lets it.
    let wait = format!("while [ ! -e '{}' ]; do sleep 0.02; done", open.display());
    let write = format!("tee -a '{}' | '{DECODER}'", requests.display());
    fs::write(&script, format!("#!/bin/sh\n{wait}\n{write}\n")).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let fixture = mixed(300);
    let mut config = fixture.window_config();
    config.library.decoder = script;
    config.settings.thumbnails_only = true;
    let mut window = Window::new(config, SMALL, 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the list", |app| app.selection.visible().len() == 300);
    settle(&mut window);
    window.harness.hover_at(Pos2::new(400.0, 400.0));
    for _ in 0..40 {
        wheel(&mut window, -200.0);
    }
    settle(&mut window);
    let seen = cells(&window);
    assert!(seen[0].0.as_str() > "p060", "{seen:?}");
    fs::write(&open, "").unwrap();
    window.until("the photos", |app| app.library.progress() == (300, 300));
    let requests = fs::read(&requests).unwrap();
    let first = |name: &str| {
        let mut parts = requests.windows(name.len());
        parts.position(|part| part == name.as_bytes()).unwrap()
    };
    // Those at the start may have been on their way already.
    let far = ["p045.png", "p298.png"]
        .map(first)
        .into_iter()
        .min()
        .unwrap();
    for (name, _) in &seen {
        assert!(first(&format!("{name}.png")) < far, "{name}");
    }
}

fn show_strip(window: &mut Window) {
    window.click("Filmstrip");
    settle(window);
}

#[test]
fn the_strip_is_one_row_of_whole_pictures() {
    let fixture = mixed(40);
    let mut window = opened(&fixture, LARGE, 40);
    window.app().settings.strip_size = 180.0;
    show_strip(&mut window);
    let strip = cells(&window);
    assert!(strip.len() > 5);
    for (n, (_, cell)) in strip.iter().enumerate().take(6) {
        let (width, height) = MIXED[n];
        let expected = cell.height() * width as f32 / height as f32;
        assert!((cell.width() - expected).abs() < 1.6, "{n}: {cell:?}");
        assert_eq!(cell.top(), strip[0].1.top());
    }
    for pair in strip.windows(2) {
        assert!((pair[1].1.left() - pair[0].1.right() - GAP).abs() < 0.01);
    }
    let low = strip[0].1.height();
    // The slider is for its height. The highlighted photo stays in view.
    for _ in 0..15 {
        window.press(Key::ArrowRight);
    }
    assert_eq!(window.selected(), ["p015"]);
    window.app().settings.strip_size = 260.0;
    window.harness.run_steps(4);
    let cell = cell(&window, "p015");
    assert!(cell.height() > low + 30.0);
    assert!(cell.left() >= strip[0].1.left() && cell.right() < LARGE.x);
    assert_eq!(window.app().settings.view, View::Filmstrip);
}

#[test]
fn shapes_known_later_keep_the_place_in_the_strip() {
    let gate = Gate::new();
    let fixture = shaped([TALL; 60], BLUE);
    let mut window = unread(&fixture, &gate, 60);
    show_strip(&mut window);
    for _ in 0..20 {
        window.press(Key::ArrowRight);
    }
    let before = cell(&window, "p020");
    gate.open();
    until_read(&mut window, 60);
    let after = cell(&window, "p020");
    assert!(after.width() < before.width() - 20.0);
    assert!(
        (after.left() - before.left()).abs() < 1.0,
        "{before:?} {after:?}"
    );
}

/// Upright photos in two bursts, which are closed once the times are known.
fn upright_bursts() -> Fixture {
    let fixture = Fixture::new();
    for n in 0..8 {
        let bytes = jpeg(
            &picture(TALL, BLUE),
            Some(Exif::at(n * 200 + n / 4 * 20_000).bytes()),
        );
        fixture.write(&format!("p{n:03}.jpg"), bytes);
    }
    fixture
}

#[test]
fn upright_photos_that_come_out_of_a_stack_have_their_own_shape_at_once() {
    for in_strip in [false, true] {
        let gate = Gate::new();
        let fixture = upright_bursts();
        let mut window = unread(&fixture, &gate, 8);
        assert!(cell(&window, "p002").aspect_ratio() > 1.4);
        gate.open();
        window.until("the stacks", |app| {
            app.library.progress() == (8, 8) && app.selection.visible().len() == 2
        });
        settle(&mut window);
        let count = window.app().arranged();
        match in_strip {
            true => show_strip(&mut window),
            false => window.click("Open the stack of 4 at “p000.jpg”"),
        }
        window.harness.run_steps(12);
        let cells = cells(&window);
        assert!(cells.len() >= 5, "{cells:?}");
        for (name, cell) in &cells {
            let shape = cell.aspect_ratio();
            assert!(
                (shape - 2.0 / 3.0).abs() < 0.03,
                "{in_strip} {name} {shape}"
            );
        }
        if !in_strip {
            assert_eq!(window.app().arranged(), count + 1);
        }
    }
}

/// As files from a camera, as far as the size of the picture goes.
fn large_photos(count: usize, size: (u32, u32), color: impl Fn(u32) -> [u8; 3]) -> Fixture {
    let fixture = Fixture::new();
    let image = RgbImage::from_fn(size.0, size.1, |x, _| Rgb(color(x)));
    let bytes = jpeg(&image, None);
    for n in 0..count {
        fixture.write(&format!("p{n:03}.jpg"), &bytes);
    }
    fixture
}

fn at_twice_the_pixels(fixture: &Fixture, size: Vec2, count: usize) -> Window {
    let mut config = fixture.window_config();
    config.settings.thumbnails_only = true;
    config.settings.thumbnail_size = *THUMBNAIL_SIZES.end();
    let mut window = Window::new(config, size, 2.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        app.library.progress() == (count, count) && app.selection.visible().len() == count
    });
    settle(&mut window);
    window
}

#[test]
fn textures_stay_within_the_limit_in_a_large_window() {
    const LIMIT: usize = 400_000_000;
    // Each frame of a window this large takes long, and more so on a busy machine.
    const PATIENCE: Duration = Duration::from_secs(600);
    let fixture = large_photos(36, (2560, 1707), |_| BLUE);
    let size = vec2(2560.0, 1440.0);
    let mut window = at_twice_the_pixels(&fixture, size, 36);
    let cells = cells(&window);
    let seen = cells.iter().filter(|(_, cell)| cell.top() < size.y - 34.0);
    let seen = seen.filter(|(_, cell)| cell.bottom() > 120.0).count();
    assert!(seen > 15, "{seen}");
    window.until_within(PATIENCE, "sharp pictures", |app| {
        app.held_textures().1 >= seen
    });
    let (bytes, middle) = window.app().held_textures();
    assert!(bytes < LIMIT, "{bytes} for {seen}");
    assert!(middle <= seen + 1, "{middle} for {seen}");
    // And so after scrolling.
    window.harness.hover_at(Pos2::new(1200.0, 700.0));
    wheel(&mut window, -900.0);
    settle(&mut window);
    window.until_within(PATIENCE, "sharp pictures", |app| {
        app.held_textures().1 > seen + 5
    });
    let (bytes, _) = window.app().held_textures();
    assert!(bytes < LIMIT, "{bytes}");
    // What they were made from is not kept besides.
    let photos = window.app().library.photos().to_vec();
    let library = &mut window.app().library;
    let mut is_kept = |id| library.has_image(id, Size::Large, Look::Edited);
    let kept = photos.iter().filter(|photo| is_kept(photo.id)).count();
    assert!(kept < 6, "{kept}");
}

fn wheel(window: &mut Window, by: f32) {
    window.harness.event(Event::MouseWheel {
        source: MouseWheelSource::Trackpad,
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, by),
        phase: TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    window.harness.step();
}

#[test]
fn a_usual_photo_is_sharp_on_a_screen_with_twice_the_pixels() {
    // So fine that a thumbnail of 512 pixels has only gray.
    let stripes = |x: u32| [if (x / 3).is_multiple_of(2) { 255 } else { 0 }; 3];
    let fixture = large_photos(6, (2400, 1600), stripes);
    let mut window = at_twice_the_pixels(&fixture, LARGE, 6);
    let place = cell(&window, "p001");
    assert!((320.0..640.0).contains(&place.width()), "{place:?}");
    let seen = cells(&window).len();
    window.until("sharp pictures", |app| app.held_textures().1 >= seen);
    window.harness.event(Event::PointerGone);
    window.harness.run_steps(4);
    assert_eq!(cell(&window, "p001"), place);
    let image = window.harness.render().unwrap();
    let y = (place.center().y * 2.0) as u32;
    let from = (place.center().x * 2.0) as u32;
    let row: Vec<_> = (from..from + 60)
        .map(|x| image.get_pixel(x, y)[0])
        .collect();
    let (least, most) = (row.iter().min().unwrap(), row.iter().max().unwrap());
    assert!(most - least > 100, "{row:?}");

    // A file that has changed is not hidden by the picture from before.
    let red = jpeg(&RgbImage::from_pixel(2400, 1600, Rgb(RED)), None);
    fixture.write("p001.jpg", red);
    window.app().library.refocused();
    let start = Instant::now();
    let spot = Rect::from_center_size(place.center(), vec2(4.0, 4.0));
    let spot = Rect::from_min_max(spot.min * 2.0, spot.max * 2.0);
    while count(&mut window, spot, |c| near(c, RED)) < 64 {
        assert!(start.elapsed() < LIMIT, "the old picture is still there");
        window.harness.step();
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn nothing_large_is_asked_for_while_scrolling() {
    let fixture = large_photos(90, (2560, 1440), |_| BLUE);
    let mut window = at_twice_the_pixels(&fixture, LARGE, 90);
    let first = cells(&window).len();
    window.until("sharp pictures", |app| app.held_textures().1 > first / 2);
    window.harness.hover_at(Pos2::new(700.0, 500.0));
    wheel(&mut window, -150.0);
    std::thread::sleep(Duration::from_millis(300));
    window.harness.step();
    wheel(&mut window, -150.0);
    let before = window.app().held_textures().1;
    for _ in 0..40 {
        wheel(&mut window, -150.0);
        std::thread::sleep(Duration::from_millis(10));
        let ids: Vec<_> = cells(&window)
            .iter()
            .map(|(name, _)| window.id(name))
            .collect();
        let library = &window.app().library;
        let mut asked = ids.iter();
        assert!(!asked.any(|id| library.is_on_its_way(*id, Size::Large, Look::Edited)));
    }
    assert_eq!(window.app().held_textures().1, before);
    // Then it is.
    settle(&mut window);
    window.until("sharp pictures", |app| app.held_textures().1 > before);
}

/// A red JPEG in a RAW with gray sensor data, so that it is clear what is shown.
#[test]
fn an_edited_raw_becomes_sharp_as_developed_and_stays_so() {
    const EDITS: &str =
        r#"crs:ProcessVersion="15.4" crs:HasSettings="True" crs:Exposure2012="+0.50""#;
    let fixture = Fixture::new();
    let size = (1500, 1000);
    let preview = jpeg(&RgbImage::from_pixel(600, 400, Rgb(RED)), None);
    let camera = ["Canon", "Canon EOS R5 Mark II"];
    let bytes = raw::dng_from(camera, size, |_, _| 9000, &preview, (600, 400));
    for name in ["p000", "p001", "p002"] {
        fixture.write(&format!("{name}.dng"), &bytes);
        fixture.write(&format!("{name}.xmp"), sidecar(EDITS));
    }
    let mut window = at_twice_the_pixels(&fixture, LARGE, 3);
    let middle = |window: &Window, name: &str| {
        let cells = window.harness.query_all_by_role(Role::ListBoxOption);
        let mut named = cells.map(|cell| (cell.accesskit_node().label().unwrap(), cell.rect()));
        let (_, place) = named.find(|(label, _)| label.contains(name)).unwrap();
        let spot = Rect::from_center_size(place.center(), vec2(4.0, 4.0));
        Rect::from_min_max(spot.min * 2.0, spot.max * 2.0)
    };
    let places = ["p000", "p001", "p002"].map(|name| middle(&window, name));
    let is_red = |[red, _, blue]: [u8; 3]| red / 2 > blue;
    let mut developed = [false; 3];
    let start = Instant::now();
    let mut quiet = Instant::now();
    while developed != [true; 3] || quiet.elapsed() < Duration::from_millis(1500) {
        assert!(
            start.elapsed() < LIMIT,
            "not all are developed: {developed:?}"
        );
        window.harness.step();
        for (place, was) in places.iter().zip(&mut developed) {
            let is_camera = count(&mut window, *place, is_red) > 0;
            assert!(!(*was && is_camera), "the camera's picture is back");
            *was |= !is_camera;
        }
        if developed != [true; 3] || window.app().library.is_busy() {
            quiet = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // Sharp, and what they were made from is let go.
    assert_eq!(window.app().held_textures().1, 3);
    let ids = ["p000", "p001", "p002"].map(|name| window.id(name));
    let library = &mut window.app().library;
    let kept = ids.into_iter();
    let kept = kept.filter(|&id| library.has_image(id, Size::Large, Look::Edited));
    assert_eq!(kept.count(), 0);
}

/// One wide picture does not make all others finer than they need to be.
#[test]
fn each_picture_has_the_pixels_that_it_needs() {
    let fixture = large_photos(60, (1200, 800), |_| BLUE);
    let wide = jpeg(&picture((1500, 150), BLUE), None);
    fixture.write("p010.jpg", wide);
    let mut config = fixture.window_config();
    config.settings.thumbnails_only = true;
    config.settings.thumbnail_size = 130.0;
    let mut window = Window::new(config, SMALL, 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        app.library.progress() == (60, 60) && app.selection.visible().len() == 60
    });
    settle(&mut window);
    assert!(cell(&window, "p010").width() > 256.0);
    let shown = cells(&window).len();
    let (bytes, _) = window.app().held_textures();
    // 256 x 170 pixels for each. Whole, they would have four times as many.
    let expected = shown * 256 * 171 * 4;
    assert!(
        shown > 15 && bytes < expected * 3 / 2,
        "{bytes}, not {expected}"
    );
}

const MORE: &str = "More filters";

fn with_more_filters(window: &mut Window) {
    window.app().settings.shows_folders = true;
    window.app().settings.folds_more_filters = false;
    window.app().settings.filter_columns = vec![Section::FileType.title().to_owned()];
    window.harness.run_steps(12);
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Fold {
    /// A click on the title, which opens it too.
    Title,
    /// The line above it is dragged down.
    Line,
}

/// Each way to lower the section, and back again, from an open one.
const FOLDS: [Fold; 4] = [Fold::Title, Fold::Title, Fold::Line, Fold::Title];

/// Opens the section or leaves only its title.
fn fold(window: &mut Window, how: Fold) {
    let was_open = window.app().shows_more_filters();
    window.harness.run_steps(30);
    if how == Fold::Title {
        window.click(MORE);
    } else {
        let line = window.harness.get_by_label("Add a group").rect().top() - 4.0;
        let bottom = window.harness.get_by_label("Filmstrip").rect().top();
        button(window, Pos2::new(60.0, line), true);
        for part in [0.5, 1.0] {
            let at = Pos2::new(60.0, line + (bottom - line) * part);
            window.harness.event(Event::PointerMoved(at));
            window.harness.step();
        }
        button(window, Pos2::new(60.0, bottom), false);
    }
    window.harness.event(Event::PointerGone);
    window.harness.run_steps(12);
    assert_eq!(window.app().shows_more_filters(), !was_open, "{how:?}");
}

/// Somewhere in the middle, with the pointer on no photo.
fn go_down(window: &mut Window) -> String {
    for _ in 0..10 {
        window.press(Key::ArrowDown);
    }
    for _ in 0..2 {
        window.press(Key::ArrowUp);
    }
    window.harness.event(Event::PointerGone);
    window.harness.run_steps(12);
    window.selected().remove(0)
}

#[test]
fn rows_change_with_the_panels_and_not_with_the_section_in_them() {
    let fixture = mixed(200);
    for size in [SMALL, LARGE] {
        let mut window = opened(&fixture, size, 200);
        with_more_filters(&mut window);
        window.click_cell("p000.png", Modifiers::NONE);
        let name = go_down(&mut window);
        let (before, count) = (cells(&window), window.app().arranged());
        for how in FOLDS {
            fold(&mut window, how);
            assert_eq!(cells(&window), before, "{size:?} {how:?}");
        }
        assert_eq!(window.app().arranged(), count, "{size:?}");

        // Without the panels there is more room, and back again.
        let top = cell(&window, &name).top();
        for (is_open, is_hidden) in [(false, true), (false, false), (true, true), (true, false)] {
            window.app().settings.folds_more_filters = !is_open;
            window.press(Key::P);
            window.harness.run_steps(12);
            let now = cell(&window, &name);
            assert!((now.top() - top).abs() < 1.0, "{size:?} {now:?} {top}");
            assert_eq!(window.selected(), [name.as_str()]);
            let rows = rows(&window);
            let right = rows[0].last().unwrap().right();
            assert_eq!(rows[1].last().unwrap().right(), right);
            assert_eq!(right > size.x - 30.0, is_hidden, "{size:?} {right}");
            assert_eq!(window.app().shows_more_filters(), is_open && !is_hidden);
        }
        assert_eq!(cells(&window), before, "{size:?}");
    }
}

/// The shape of a photo that a filter hides becomes known all the same.
#[test]
fn a_filter_that_is_checked_while_shapes_arrive_leaves_each_its_shape() {
    for is_slow in [false, true] {
        let gate = Gate::new();
        let fixture = Fixture::new();
        for n in 0..60 {
            let end = ["png", "jpg"][n % 2];
            let path = fixture.path(&format!("p{n:03}.{end}"));
            picture(TALL, BLUE).save(path).unwrap();
        }
        let mut window = unread(&fixture, &gate, 60);
        with_more_filters(&mut window);
        assert!(cell(&window, "p001").aspect_ratio() > 1.4);
        if !is_slow {
            gate.open();
        }
        window.click("PNG (30)");
        assert_eq!(window.app().selection.visible().len(), 30);
        if is_slow {
            let now = cell(&window, "p002");
            assert!(now.aspect_ratio() > 1.4);
            gate.open();
        }
        window.until("the photos", |app| app.library.progress() == (60, 60));
        settle(&mut window);
        let is_tall = |(name, cell): &(String, Rect)| {
            let shape = cell.aspect_ratio();
            assert!(
                (shape - 2.0 / 3.0).abs() < 0.03,
                "{is_slow} {name}: {shape}"
            );
        };
        cells(&window).iter().for_each(is_tall);
        let count = window.app().arranged();
        window.click("PNG (30)");
        assert_eq!(window.app().selection.visible().len(), 60);
        settle(&mut window);
        // At once as they are, not first in the usual shape.
        assert_eq!(window.app().arranged(), count + 1, "{is_slow}");
        assert!(find(&window, "p001").is_some());
        cells(&window).iter().for_each(is_tall);
    }
}

#[test]
fn the_strip_stays_beside_the_section() {
    let fixture = mixed(60);
    for size in [SMALL, LARGE] {
        let mut window = opened(&fixture, size, 60);
        with_more_filters(&mut window);
        show_strip(&mut window);
        for _ in 0..20 {
            window.press(Key::ArrowRight);
        }
        let before = cells(&window);
        for how in FOLDS {
            fold(&mut window, how);
            assert_eq!(cells(&window), before, "{size:?} {how:?}");
        }
        window.click("PNG (60)");
        window.harness.run_steps(12);
        assert_eq!(cells(&window), before, "{size:?}");
        // The keys are still for the photos.
        window.press(Key::ArrowRight);
        assert_eq!(window.selected(), ["p021"]);
        let (now, strip) = (cell(&window, "p021"), cell(&window, "p020"));
        assert!(now.left() > 220.0 && now.right() < size.x, "{now:?}");
        assert_eq!(now.top(), strip.top());
    }
}

/// Where the large photo is.
fn large(window: &Window) -> Rect {
    let images = window.harness.query_all_by_role(Role::Image);
    let mut photos = images.filter(|it| {
        let label = it.accesskit_node().label();
        label.is_some_and(|label| label.starts_with("Photo "))
    });
    photos.next().expect("a large photo").rect()
}

/// The numbers on it, and where they are.
fn counters(window: &Window) -> Vec<(String, Rect)> {
    let labels = window.harness.query_all_by_role(Role::Label);
    let counters = labels.filter_map(|label| {
        let node = label.accesskit_node();
        let text = node.label().or(node.value())?;
        let is_one = text.starts_with("Photo ") && text.contains(" of ");
        is_one.then(|| (text, label.rect()))
    });
    counters.collect()
}

/// With and without the panels, whose place the photos take.
#[test]
fn every_view_fits_into_the_smallest_window_with_counters_and_an_update() {
    let fixture = Fixture::new();
    for n in 0..60 {
        let exif = Exif::at(n / 3 * 5000 + n % 3 * 200).bytes();
        let bytes = jpeg(&picture((90, 60), BLUE), Some(exif));
        fixture.write(&format!("p{n:03}.jpg"), bytes);
    }
    for is_tight in [false, true] {
        for is_strip in [false, true] {
            let mut config = fixture.window_config();
            config.settings.thumbnails_only = is_tight;
            config.settings.shows_folder_number = true;
            // Not that of the window before.
            config.settings.view = View::Gallery;
            config.fetch_release = newer();
            let mut window = Window::new(config, SMALL, 1.0);
            window.app().check_at_launch();
            window.app().open(fixture.folder.path().to_owned());
            window.until("the photos", |app| {
                app.library.progress() == (60, 60) && app.selection.visible().len() == 20
            });
            settle(&mut window);
            let what = format!("tight {is_tight}, strip {is_strip}");
            let first = window.harness.get_by_label_contains("p000.jpg, ").rect();
            window.harness.event(Event::PointerMoved(first.center()));
            button(&mut window, first.center(), true);
            button(&mut window, first.center(), false);
            if is_strip {
                show_strip(&mut window);
            }
            for _ in 0..7 {
                window.press(Key::ArrowRight);
            }
            window.harness.event(Event::PointerGone);
            window.harness.run_steps(12);
            let name = window.selected().remove(0);
            // Between the path and the bar at the bottom.
            let top = window.harness.get_by_label("Places").rect().top();
            let bottom = window.harness.get_by_label("Filmstrip").rect().top();
            let fits = |place: Rect| place.top() >= top - 10.0 && place.bottom() <= bottom;
            let before = (cells(&window), cell(&window, &name));
            for _ in 0..2 {
                window.press(Key::P);
                window.harness.run_steps(12);
                assert_eq!(window.selected(), [name.as_str()], "{what}");
                let place = cell(&window, &name);
                assert!(fits(place), "{what}: {place:?}");
                check_update(&window, SMALL, 52.0);
                if is_strip {
                    check_counters(&window, &["Photo 2 of 3 in this burst", "Photo 8 of 60"]);
                    let photo = large(&window);
                    assert!(fits(photo) && photo.bottom() <= place.top(), "{photo:?}");
                    assert!(photo.height() > 180.0, "{what}: {photo:?}");
                }
            }
            if is_strip {
                assert_eq!(cells(&window), before.0, "{what}");
                continue;
            }
            // So near to the start of the list, it may be scrolled less far than before.
            let (now, before) = (cell(&window, &name), before.1);
            assert_eq!((now.left(), now.size()), (before.left(), before.size()));
            window.press(Key::Space);
            assert_eq!(window.app().mode, Mode::Loupe);
            let photo = large(&window);
            for is_hidden in [false, true, false] {
                window.harness.run_steps(12);
                check_counters(&window, &["Photo 1 of 3 in this burst", "Photo 22 of 60"]);
                check_update(&window, SMALL, 52.0);
                let now = large(&window);
                assert!(now.height() > 340.0 && now.bottom() < SMALL.y, "{now:?}");
                match is_hidden {
                    true => assert_eq!(now.width(), SMALL.x),
                    false => assert_eq!(now, photo),
                }
                window.press(Key::P);
            }
            // The next window has the panels too.
            window.press(Key::P);
        }
    }
}

/// Answers that there is a newer version.
fn newer() -> culler_app::update::Fetch {
    Arc::new(|answered| answered(Some(br#"{"tag_name": "v900.10.10"}"#.to_vec())))
}

/// The button for it is in the black bar, which is so high, and on nothing else there.
#[track_caller]
fn check_update(window: &Window, size: Vec2, height: f32) {
    let bar = Rect::from_min_size(Pos2::ZERO, vec2(size.x, height));
    let places = ["Update to v900.10.10", "Keyboard shortcuts (?)"];
    let places = places.map(|name| window.harness.get_by_label(name).rect());
    assert!(places.iter().all(|place| bar.contains_rect(*place)));
    assert!(places[0].right() < places[1].left(), "{places:?}");
}

/// Past the limit of the zoom there is less room than the panels want. It is drawn all
/// the same, and where the photo has no room, no key changes it.
#[test]
fn every_view_is_drawn_and_has_its_keys_at_any_zoom() {
    for zoom in [2.0, 3.0, 5.0] {
        let size = SMALL / zoom;
        for is_tight in [false, true] {
            // Without what was rated before.
            let fixture = mixed(40);
            let mut config = fixture.window_config();
            config.settings.thumbnails_only = is_tight;
            config.settings.view = View::Gallery;
            config.settings.shows_folder_number = true;
            config.fetch_release = newer();
            let mut window = Window::new(config, SMALL, 1.0);
            // As on the Mac, where the bar does not grow with the rest.
            window.app().title_bar = TitleBar {
                buttons_end: 79.0,
                ..TitleBar::default()
            }
            .at_zoom(zoom);
            window.app().check_at_launch();
            window.app().open(fixture.folder.path().to_owned());
            window.until("the photos", |app| app.library.progress() == (40, 40));
            window.app().ui_zoom = UiZoom::without_limit(zoom);
            window.harness.set_pixels_per_point(zoom);
            window.harness.set_size(size);
            settle(&mut window);
            assert_eq!(window.harness.ctx.content_rect().size(), size);
            let first = window.app().selection.visible()[0];
            window.app().selection.click(first);
            for view in [View::Gallery, View::Filmstrip] {
                window.app().settings.view = view;
                // Of the panels, then as in the loupe.
                for key in [Key::P, Key::P, Key::Space, Key::P, Key::P, Key::Space] {
                    window.press(key);
                    window.harness.run_steps(12);
                    check_update(&window, size, 52.0 / zoom);
                    let before = window.selected();
                    window.press(Key::ArrowRight);
                    assert_ne!(window.selected(), before, "{zoom} {view:?} {key:?}");
                    window.press(Key::Num3);
                    let rated = window.selected().remove(0);
                    let has_panels = window.app().settings.shows_folders;
                    let has_room = match (zoom as u8, window.app().mode) {
                        (2, Mode::Loupe) => !has_panels,
                        (2 | 3, Mode::Grid) => true,
                        _ => false,
                    };
                    let expected = has_room.then_some(Rating::Stars(3));
                    let what = format!("{zoom} {view:?} {has_panels}");
                    assert_eq!(window.rating(&rated), expected, "{what}");
                }
            }
            window.until("the saves", |app| app.library.pending_saves() == 0);
        }
    }
}

/// Beside each other, both on the photo.
#[track_caller]
fn check_counters(window: &Window, expected: &[&str]) {
    let counters = counters(window);
    let texts: Vec<_> = counters.iter().map(|(text, _)| text.as_str()).collect();
    assert_eq!(texts, expected);
    let photo = large(window);
    assert!(counters.iter().all(|(_, at)| photo.contains_rect(*at)));
    assert!(counters[0].1.right() < counters[1].1.left());
}

/// Made-up pictures of many shapes with a sky and a ground, in many states, among them
/// two bursts.
fn scenery(count: u32) -> Fixture {
    let fixture = Fixture::new();
    for n in 0..count {
        let (width, height) = match n % 11 {
            2 | 7 => (800, 1200),
            4 => (900, 900),
            9 => (1600, 900),
            _ if n == 17 => (2000, 240),
            _ if n == 21 => (160, 1200),
            _ => (1200, 800),
        };
        let hue = (n * 47 % 200) as u8;
        let image = RgbImage::from_fn(width, height, |x, y| {
            let light = (y * 160 / height) as u8;
            let from_sun = (x as f32 - width as f32 * 0.7).hypot(y as f32 - height as f32 * 0.3);
            let color = if from_sun < 90.0 {
                [255, 246, 220]
            } else if y > height * 2 / 3 {
                [60 + hue / 3, 110, 50 + light / 4]
            } else {
                [
                    light + hue / 4,
                    90 + light / 2,
                    220 - (x * 60 / width) as u8,
                ]
            };
            Rgb(match n % 7 {
                4 => color.map(|v| v / 6),
                5 => color.map(|v| 225 + v / 9),
                _ => color,
            })
        });
        let millis = match n {
            3..=5 => 6000 + (n - 3) * 200,
            10..=14 => 20_000 + (n - 10) * 200,
            _ => n * 2000,
        };
        let bytes = jpeg(&image, Some(Exif::at(millis).bytes()));
        fixture.write(&format!("p{n:03}.jpg"), bytes);
        let attributes = match n % 9 {
            0 => r#"xmp:Rating="5""#,
            1 => r#"xmp:Rating="3" xmp:Label="Green""#,
            2 => r#"xmp:Rating="5" xmp:Label="Red""#,
            3 => r#"xmp:Rating="4""#,
            6 => r#"xmp:Rating="-1""#,
            7 => r#"xmp:Label="Purple""#,
            _ => continue,
        };
        fixture.write(&format!("p{n:03}.xmp"), sidecar(attributes));
    }
    fixture.write("p008.jpg", "no photo");
    for name in ["Selects", "Panoramas and other wide pictures"] {
        fs::create_dir(fixture.path(name)).unwrap();
    }
    fixture
}

fn save(window: &mut Window, name: &str) {
    settle(window);
    window.harness.run_ok();
    settle(window);
    let folder = PathBuf::from(std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES"));
    fs::create_dir_all(&folder).unwrap();
    let image = window.harness.render().unwrap();
    image.save(folder.join(format!("{name}.png"))).unwrap();
}

/// `CULLER_FRAMES=<folder> cargo test -p culler-app --test tight -- --ignored`
#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames_of_pictures_close_together() {
    let fixture = scenery(60);
    for size in [SMALL, LARGE] {
        for scale in [1.0, 2.0] {
            let mut config = fixture.window_config();
            config.settings.thumbnails_only = true;
            config.settings.view = View::Gallery;
            config.settings.thumbnail_size = 200.0;
            config.settings.folds_more_filters = true;
            config.fetch_release = newer();
            let mut window = Window::new(config, size, scale);
            window.app().check_at_launch();
            window.app().open(fixture.folder.path().to_owned());
            window.until("the photos", |app| app.library.progress() == (60, 60));
            settle(&mut window);
            let name = |what: &str| format!("{what}-{}-{scale}x", size.x);
            let label = |window: &Window, name: &str| {
                let cells = window.harness.query_all_by_role(Role::ListBoxOption);
                let labels = cells.filter_map(|cell| cell.accesskit_node().label());
                labels
                    .into_iter()
                    .find(|label| label.starts_with(name))
                    .unwrap()
            };
            for (n, photo) in ["p001", "p002", "p003", "p006", "p000"].iter().enumerate() {
                let text = label(&window, photo);
                window.click_cell(&text, if n == 0 { Modifiers::NONE } else { CMD });
            }
            window.harness.event(Event::PointerGone);
            save(&mut window, &name("tight"));
            let stack = window.harness.get_by_label_contains("Open the stack of 3");
            stack.click();
            window.harness.run_steps(3);
            window.harness.event(Event::PointerGone);
            save(&mut window, &name("tight-open"));
            window.app().settings.thumbnail_size = 130.0;
            window.harness.event(Event::PointerGone);
            save(&mut window, &name("tight-small"));
            window.app().settings.thumbnail_size = 330.0;
            save(&mut window, &name("tight-large"));
            window.app().settings.thumbnail_size = 200.0;
            window.app().settings.folds_more_filters = false;
            window.harness.event(Event::PointerGone);
            save(&mut window, &name("tight-more-filters"));
            window.click("Filmstrip");
            window.harness.event(Event::PointerGone);
            save(&mut window, &name("tight-strip-more-filters"));
            window.app().settings.folds_more_filters = true;
            window.harness.event(Event::PointerGone);
            save(&mut window, &name("tight-strip"));
            window.app().settings.shows_folder_number = true;
            window.press(Key::ArrowRight);
            window.press(Key::ArrowRight);
            window.press(Key::ArrowRight);
            window.press(Key::Space);
            save(&mut window, &name("tight-loupe"));
            if (size, scale) == (SMALL, 2.0) {
                window.press(Key::Space);
                window.app().title_bar = TitleBar::default().at_zoom(5.0);
                window.app().ui_zoom = UiZoom::without_limit(5.0);
                window.harness.set_pixels_per_point(10.0);
                window.harness.set_size(size / 5.0);
                save(&mut window, "tight-strip-zoom5");
                window.app().settings.view = View::Gallery;
                save(&mut window, "tight-zoom5");
                window.press(Key::P);
                save(&mut window, "tight-zoom5-without-panels");
            }
        }
    }
}
