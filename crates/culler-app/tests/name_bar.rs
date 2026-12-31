//! The black bar with the icon and the name of the app.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::{Mode, TITLE};
use eframe::egui::accesskit::Role;
use eframe::egui::{Color32, Key, Modifiers, Rect, Shape, TextFormat, TextureId, pos2, vec2};
use egui_kittest::kittest::Queryable;
use support::*;
use window::Window;

fn photos() -> Fixture {
    Fixture::with(&["a.jpg", "b.jpg"])
}

fn opened(fixture: &Fixture, size: (f32, f32), scale: f32) -> Window {
    let mut window = Window::new(fixture.window_config(), vec2(size.0, size.1), scale);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (2, 2));
    window.harness.run();
    window
}

/// Everything painted in the last frame.
fn painted(window: &Window) -> Vec<Shape> {
    fn add(shape: &Shape, all: &mut Vec<Shape>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| add(shape, all)),
            shape => all.push(shape.clone()),
        }
    }
    let mut all = Vec::new();
    for clipped in &window.harness.output().shapes {
        add(&clipped.shape, &mut all);
    }
    all
}

/// The black bars across the whole window.
fn black_bars(window: &Window, width: f32) -> Vec<Rect> {
    let shapes = painted(window).into_iter();
    shapes
        .filter_map(|shape| match shape {
            Shape::Rect(rect) if rect.fill == Color32::BLACK && rect.rect.width() == width => {
                Some(rect.rect)
            }
            _ => None,
        })
        .collect()
}

/// Where the icon is drawn and from which texture.
fn icon(window: &Window) -> (Rect, TextureId) {
    let found = painted(window).into_iter().find_map(|shape| match shape {
        Shape::Rect(rect) if rect.rect.max.y <= 44.0 && rect.brush.is_some() => {
            Some((rect.rect, rect.brush.as_ref().unwrap().fill_texture_id))
        }
        _ => None,
    });
    found.expect("an icon in the bar")
}

/// Where the name of the app is painted first, and how.
fn name(window: &Window) -> Option<(Rect, TextFormat)> {
    painted(window).into_iter().find_map(|shape| match shape {
        Shape::Text(text) if text.galley.text() == TITLE => {
            let place = Rect::from_min_size(text.pos, text.galley.size());
            Some((place, text.galley.job.sections[0].format.clone()))
        }
        _ => None,
    })
}

fn check_the_bar(window: &Window, width: f32) {
    let bar = Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 44.0));
    assert_eq!(black_bars(window, width), [bar]);

    let (icon, _) = icon(window);
    assert_eq!(icon, Rect::from_min_size(pos2(16.0, 6.0), vec2(32.0, 32.0)));

    let (name, format) = name(window).expect("the name is painted");
    assert_eq!(name.left(), 58.0);
    assert!((name.center().y - 22.0).abs() <= 1.0, "{name:?}");
    assert_eq!(format.font_id.size, 17.0);
    assert_eq!(format.color, Color32::WHITE);

    // The toolbar is directly below.
    let button = window.harness.get_by_label("Hide the details").rect();
    assert!(button.top() >= 44.0 && button.top() < 54.0, "{button:?}");
}

#[test]
fn the_name_is_above_the_toolbar_in_the_grid_and_in_the_loupe() {
    let fixture = photos();
    let mut window = opened(&fixture, (1200.0, 800.0), 1.0);
    check_the_bar(&window, 1200.0);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    check_the_bar(&window, 1200.0);
}

#[test]
fn a_screen_reader_finds_the_name_in_the_bar() {
    let fixture = photos();
    let window = opened(&fixture, (900.0, 600.0), 1.0);
    let found = window.harness.get_by_label(TITLE).rect();
    assert!(found.bottom() <= 44.0, "{found:?}");
}

#[test]
fn full_screen_has_no_name_bar() {
    let fixture = photos();
    let mut window = opened(&fixture, (1200.0, 800.0), 1.0);
    window.click_cell("a.jpg", Modifiers::NONE);
    window.press(Key::F);
    assert!(window.app().is_full_screen());
    assert!(name(&window).is_none());
    assert!(window.harness.query_by_label(TITLE).is_none());
    let bar = Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 44.0));
    assert!(!black_bars(&window, 1200.0).contains(&bar));
}

#[test]
fn the_smallest_window_keeps_the_bar_and_every_toolbar_button() {
    let fixture = photos();
    let window = opened(&fixture, (900.0, 600.0), 1.0);
    check_the_bar(&window, 900.0);
    let inside = Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0));
    let roles = [Role::CheckBox, Role::Button, Role::ComboBox];
    let buttons = roles
        .into_iter()
        .flat_map(|role| window.harness.query_all_by_role(role));
    let mut in_toolbar = 0;
    for button in buttons {
        let rect = button.rect();
        if rect.top() >= 44.0 && rect.top() < 54.0 {
            in_toolbar += 1;
            assert!(inside.contains_rect(rect), "{rect:?}");
        }
    }
    assert!(in_toolbar >= 19, "{in_toolbar}");
}

#[test]
fn the_icon_is_one_texture_of_the_size_on_screen() {
    let fixture = photos();
    for scale in [1.0, 2.0] {
        let mut window = opened(&fixture, (900.0, 600.0), scale);
        let (_, first) = icon(&window);
        window.harness.run_steps(5);
        assert_eq!(icon(&window).1, first, "not loaded again");
        let textures = window.harness.ctx.tex_manager();
        let size = textures.read().meta(first).map(|meta| meta.resolution);
        let pixels = (32.0 * scale) as usize;
        assert_eq!(size, Some([pixels, pixels]));
    }
}

/// To look at: `CULLER_FRAMES=<folder> cargo test -p culler-app --test name_bar -- --ignored`
#[test]
#[ignore = "draws frames into a folder"]
fn frames_of_the_name_bar() {
    let folder =
        PathBuf::from(std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES is not set"));
    fs::create_dir_all(&folder).unwrap();
    let fixture = photos();
    for (width, height) in [(900.0, 600.0), (1440.0, 900.0)] {
        for scale in [1.0, 2.0] {
            let mut window = opened(&fixture, (width, height), scale);
            window.click_cell("a.jpg", Modifiers::NONE);
            for view in ["grid", "loupe"] {
                if view == "loupe" {
                    window.press(Key::Space);
                }
                std::thread::sleep(Duration::from_millis(1500));
                window.harness.run_ok();
                let image = window.harness.render().unwrap();
                let name = format!("{view}-{width}x{height}-{scale}x.png");
                image.save(folder.join(name)).unwrap();
            }
        }
    }
}
