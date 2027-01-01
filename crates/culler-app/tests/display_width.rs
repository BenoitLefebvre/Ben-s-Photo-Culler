//! The camera display in the details is as wide as the preview above it.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::library::Look;
use eframe::egui::{Event, Key, Modifiers, PointerButton, Rect, pos2, vec2};
use egui_kittest::kittest::Queryable;
use support::*;
use window::Window;

const LENS: &str = "Lens AF 70-200mm F2.8 with a name longer than most panels are wide, II USM";
/// Of the window. On so fine a screen, the preview is as wide as it can be in every
/// panel.
const WIDTH: f32 = 960.0;
const SCALE: f32 = 4.0;
const BLUE: [u8; 3] = [40, 70, 200];

fn two() -> Fixture {
    let fixture = Fixture::new();
    let image = RgbImage::from_pixel(1200, 800, Rgb(BLUE));
    let exposure = Exposure {
        shutter: Some((1, 200)),
        aperture: Some((28, 10)),
        focal: Some((135, 1)),
        program: None,
    };
    let exif = exposure_exif("Camera 7", LENS, 400, &exposure);
    for name in ["a.jpg", "b.jpg"] {
        fixture.write(name, jpeg(&image, Some(exif.clone())));
    }
    fixture
}

fn opened(fixture: &Fixture, config: culler_app::app::Config, width: f32) -> Window {
    let mut config = config;
    config.settings.details_width = width;
    config.settings.shows_details = true;
    config.settings.shows_folders = false;
    let mut window = Window::new(config, vec2(WIDTH, 700.0), SCALE);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the list", |app| app.selection.visible().len() == 2);
    window.press(Key::ArrowRight);
    window.harness.run_steps(8);
    window
}

fn read(window: &mut Window) {
    window.until("the photos", |app| app.library.progress() == (2, 2));
    std::thread::sleep(Duration::from_millis(100));
    window.harness.run_steps(12);
}

fn display(window: &Window) -> Rect {
    let node = window.harness.get_by_label_contains("Camera display");
    node.rect()
}

/// The left and the right end of what has the colors that `is_it` names, in a part
/// of the window.
fn ends(window: &mut Window, area: Rect, is_it: impl Fn([u8; 3]) -> bool) -> (f32, f32) {
    window.harness.run_ok();
    let image = window.harness.render().unwrap();
    let pixels = image.enumerate_pixels().filter(|(x, y, pixel)| {
        let [r, g, b, _] = pixel.0;
        area.contains(pos2(*x as f32 + 0.5, *y as f32 + 0.5) / SCALE) && is_it([r, g, b])
    });
    let ends = pixels.fold((f32::MAX, 0.0_f32), |(from, to), (x, ..)| {
        (from.min(x as f32 / SCALE), to.max((x as f32 + 1.0) / SCALE))
    });
    assert!(ends.1 > 0.0, "nothing there");
    ends
}

/// Of the photo above the display.
fn preview(window: &mut Window) -> (f32, f32) {
    window.until("the preview", |app| {
        let id = app.selection.ids()[0];
        app.library.has_image(id, Size::Large, Look::Edited)
    });
    window.harness.run_steps(4);
    let display = display(window);
    let above = Rect::from_min_max(
        pos2(display.left() - 10.0, 100.0),
        pos2(WIDTH, display.top()),
    );
    ends(window, above, |[r, g, b]| {
        b > 150 && b - r.min(b) > 80 && b - g.min(b) > 60
    })
}

#[track_caller]
fn assert_as_wide(window: &mut Window) {
    let (left, right) = preview(window);
    let display = display(window);
    assert!((display.left() - left).abs() <= 1.0, "{display:?} {left}");
    assert!(
        (display.right() - right).abs() <= 1.0,
        "{display:?} {right}"
    );
}

#[test]
fn it_ends_where_the_preview_does_and_grows_no_taller() {
    let fixture = two();
    let mut heights = Vec::new();
    for width in [200.0, 260.0, 350.0, 400.0, 520.0] {
        let mut window = opened(&fixture, fixture.window_config(), width);
        read(&mut window);
        assert_as_wide(&mut window);
        let place = display(&window);
        heights.push(place.height());
        // The digits stand at both ends, whatever the width.
        let lit = |[r, g, b]: [u8; 3]| r > 200 && g > 200 && b > 200;
        let digits = place.with_min_y(place.top() + 45.0);
        let (left, right) = ends(&mut window, digits, lit);
        assert!(left - place.left() < 18.0, "{width}: {left}");
        // The digits lean, and the last one of F2.8 is wide.
        assert!(place.right() - right < 18.0, "{width}: {right}");
        window.press_with(Modifiers::SHIFT, Key::ArrowRight);
        assert_eq!(window.selected().len(), 2);
        window.harness.run_steps(8);
        assert_eq!(display(&window).x_range(), place.x_range(), "of several");
        assert_eq!(display(&window).height(), place.height());
    }
    assert!(
        heights[0] < heights[1] && heights[1] < heights[2],
        "{heights:?}"
    );
    assert_eq!(heights[2..], [heights[2]; 3]);
}

#[test]
fn it_is_as_large_while_the_photo_is_read() {
    let fixture = two();
    for width in [200.0, 520.0] {
        let gate = Gate::new();
        let mut config = fixture.window_config();
        config.library.decoder = gate.decoder();
        let mut window = opened(&fixture, config, width);
        let before = display(&window);
        gate.open();
        read(&mut window);
        assert_eq!(display(&window), before);
        assert_as_wide(&mut window);
    }
}

#[test]
fn it_follows_the_edge_of_the_panel_while_that_is_dragged() {
    let fixture = two();
    let mut window = opened(&fixture, fixture.window_config(), 200.0);
    read(&mut window);
    let button = |x: f32, pressed| Event::PointerButton {
        pos: pos2(x, 500.0),
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let edge = WIDTH - 200.0;
    window.harness.event(Event::PointerMoved(pos2(edge, 500.0)));
    window.harness.step();
    window.harness.event(button(edge, true));
    window.harness.step();
    let mut widths = vec![display(&window).width()];
    for by in [80.0, 160.0, 240.0, 310.0] {
        let to = pos2(edge - by, 500.0);
        window.harness.event(Event::PointerMoved(to));
        window.harness.run_steps(4);
        assert_as_wide(&mut window);
        widths.push(display(&window).width());
    }
    window.harness.event(button(edge - 310.0, false));
    window.harness.run_steps(4);
    for pair in widths.windows(2) {
        assert!(pair[1] > pair[0] + 60.0, "{widths:?}");
    }
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames_of_the_display() {
    let folder = std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES is not set");
    let folder = PathBuf::from(folder);
    let fixture = two();
    for width in [200.0, 400.0, 520.0] {
        let mut config = fixture.window_config();
        config.settings.details_width = width;
        let mut window = Window::new(config, vec2(1440.0, 900.0), 2.0);
        window.app().open(fixture.folder.path().to_owned());
        read(&mut window);
        window.press(Key::ArrowRight);
        window.harness.run_steps(12);
        let image = window.harness.render().unwrap();
        let left = ((1440.0 - width) * 2.0) as u32;
        let part = image::imageops::crop_imm(&image, left, 140, image.width() - left, 1400);
        let file = folder.join(format!("display-follows-{width}.png"));
        part.to_image().save(file).unwrap();
    }
}
