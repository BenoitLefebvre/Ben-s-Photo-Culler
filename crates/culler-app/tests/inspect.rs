//! The focus point, the warnings and the histogram in the window.

#[path = "support/raw.rs"]
mod raw;
mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::Mode;
use culler_app::library::{ImageState, Size};
use culler_app::zoom::DefaultZoom;
use eframe::egui::{Key, Modifiers, Pos2, pos2, vec2};
use egui_kittest::kittest::Queryable;
use image::{Rgb, RgbImage};
use support::*;
use window::Window;

const EOS: &str = "Canon EOS R5";
const WIDE: (u32, u32) = (3000, 2000);
/// Right of the middle and above it: at 2250, 500.
const AREA: (i16, i16, i16, i16) = (200, 100, 750, 500);
const GRAY: [u8; 3] = [120; 3];

fn photo(camera: &str, orientation: u8, areas: &[(i16, i16, i16, i16)]) -> Vec<u8> {
    let image = RgbImage::from_pixel(WIDE.0, WIDE.1, Rgb(GRAY));
    jpeg(&image, Some(focus_exif(camera, orientation, WIDE, areas)))
}

/// White on the left quarter, black on the right quarter, gray between.
fn extremes(width: u32, height: u32) -> Vec<u8> {
    let image = RgbImage::from_fn(width, height, |x, _| match x * 4 / width {
        0 => Rgb([255; 3]),
        3 => Rgb([0; 3]),
        _ => Rgb(GRAY),
    });
    jpeg(&image, None)
}

fn opened(fixture: &Fixture, count: usize) -> Window {
    let mut window = fixture.loaded_window(count);
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    settled(&mut window);
    window
}

fn settled(window: &mut Window) {
    window.until("the photo", |app| {
        let (id, look) = (app.selection.focused().unwrap(), app.look);
        let large = app.library.image(id, Size::Large, look);
        app.library.has_metadata_answer(id) && matches!(large, ImageState::Ready(_))
    });
    window.harness.run_steps(4);
}

fn says(window: &Window, text: &str) -> bool {
    window.harness.query_by_label_contains(text).is_some()
}

/// What is on screen at `at`.
fn color(window: &mut Window, at: Pos2) -> [u8; 3] {
    let image = window.harness.render().unwrap();
    let [r, g, b, _] = image.get_pixel(at.x as u32, at.y as u32).0;
    [r, g, b]
}

/// Whether the mark of the focus is near `at`.
fn is_marked(window: &mut Window, at: Pos2) -> bool {
    let image = window.harness.render().unwrap();
    let near = |v: f32, limit: u32| (v as u32).saturating_sub(40)..(v as u32 + 40).min(limit);
    near(at.x, image.width()).any(|x| {
        near(at.y, image.height()).any(|y| {
            let [r, g, b, _] = image.get_pixel(x, y).0;
            g > 200 && r < 190 && b < 150
        })
    })
}

fn on_screen(window: &mut Window, x: f32, y: f32) -> Pos2 {
    window.app().loupe_view().unwrap().to_screen(pos2(x, y))
}

#[test]
fn a_marks_the_focus_and_zooms_there_and_back() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", photo(EOS, 1, &[AREA]));
    let mut window = opened(&fixture, 1);
    let at = on_screen(&mut window, 2250.0, 500.0);
    assert!(!is_marked(&mut window, at));
    window.press(Key::A);
    window.harness.run_steps(8);
    let view = *window.app().loupe_view().unwrap();
    assert_eq!(view.factor(), 1.0, "the default zoom");
    let photo = window
        .harness
        .get_by_label("Photo a.jpg, focus point marked");
    let middle = photo.rect().center();
    let at = on_screen(&mut window, 2250.0, 500.0);
    assert!((at - middle).length() < 2.0, "{at:?} {middle:?}");
    // The area is 100 high, so its frame is seen 50 above, and not in the middle.
    assert!(!is_marked(&mut window, at));
    assert!(is_marked(&mut window, at - vec2(0.0, 50.0)));
    window.press(Key::A);
    window.harness.run_steps(8);
    assert!(window.app().loupe_view().unwrap().is_fit());
    let at = on_screen(&mut window, 2250.0, 500.0);
    assert!(!is_marked(&mut window, at));
}

#[test]
fn the_focus_is_marked_where_it_is_after_rotation_and_crop() {
    // Turned clockwise by a quarter: what was above is at the right.
    let fixture = Fixture::new();
    fixture.write("a.jpg", photo(EOS, 6, &[AREA]));
    // The right half: 1500 to 3000.
    fixture.write("b.jpg", photo(EOS, 1, &[AREA]));
    let crop = r#"crs:HasCrop="True" crs:CropLeft="0.5" crs:CropRight="1" crs:CropTop="0"
        crs:CropBottom="1" crs:CropAngle="0""#;
    fixture.write("b.xmp", sidecar(crop));
    let mut window = opened(&fixture, 2);
    window.app().settings.default_zoom = DefaultZoom::Double;
    // Turned, the area is higher than wide.
    for (x, y, half) in [(1500.0, 2250.0, 100.0), (750.0, 500.0, 50.0)] {
        window.app().look = culler_app::library::Look::Edited;
        window.press(Key::A);
        window.harness.run_steps(8);
        let view = *window.app().loupe_view().unwrap();
        assert_eq!(view.factor(), 2.0);
        let edge = on_screen(&mut window, x, y - half);
        let area = window.harness.get_by_label_contains("focus point marked");
        let edge = pos2(edge.x, edge.y.max(area.rect().top()));
        assert!(is_marked(&mut window, edge), "{x} {y}");
        let middle = on_screen(&mut window, x, y);
        assert!(!is_marked(&mut window, middle), "{x} {y}");
        window.press(Key::A);
        window.press(Key::ArrowRight);
        settled(&mut window);
    }
}

#[test]
fn several_areas_are_all_marked() {
    let fixture = Fixture::new();
    let areas = [AREA, (200, 100, -750, -500)];
    fixture.write("a.jpg", photo(EOS, 1, &areas));
    let mut window = opened(&fixture, 1);
    window.press(Key::A);
    window.press(Key::Z);
    window.harness.run_steps(8);
    assert!(window.app().loupe_view().unwrap().is_fit());
    for (x, y) in [(2250.0, 500.0), (750.0, 1500.0)] {
        let at = on_screen(&mut window, x, y);
        assert!(is_marked(&mut window, at), "{x} {y}");
    }
    let at = on_screen(&mut window, 1500.0, 1000.0);
    assert!(!is_marked(&mut window, at));
    // At fit it zooms there again, rather than end the marks.
    window.press(Key::A);
    window.harness.run_steps(4);
    assert!(!window.app().loupe_view().unwrap().is_fit());
}

#[test]
fn a_photo_without_a_focus_point_says_why() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", photo(EOS, 1, &[AREA]));
    let crop = r#"crs:HasCrop="True" crs:CropLeft="0" crs:CropRight="0.5" crs:CropTop="0"
        crs:CropBottom="1" crs:CropAngle="0""#;
    fixture.write("a.xmp", sidecar(crop));
    fixture.write("b.jpg", photo(EOS, 1, &[]));
    fixture.write("c.jpg", photo("NIKON Z 9", 1, &[AREA]));
    fixture.write("d.jpg", photo(EOS, 1, &[AREA]));
    let mut window = opened(&fixture, 4);
    window.press(Key::A);
    window.harness.run_steps(4);
    let reasons = [
        "The focus point was cropped away",
        "Focus point not recorded",
        "Focus point not recorded. It is known for Canon EOS and Fujifilm cameras only.",
    ];
    for reason in reasons {
        assert!(window.harness.query_by_label(reason).is_some(), "{reason}");
        assert!(window.app().loupe_view().unwrap().is_fit());
        window.press(Key::ArrowRight);
        settled(&mut window);
    }
    // The marks stay on for the next photo.
    assert!(!says(&window, "Focus point not"));
    assert!(says(&window, "Photo d.jpg, focus point marked"));
    // Also in the grid, for the photo with the focus.
    window.press(Key::Space);
    window.press(Key::A);
    window.press(Key::ArrowLeft);
    window.press(Key::A);
    window.until_text("Focus point not recorded. It is known");
}

#[test]
fn w_marks_pure_white_and_pure_black_and_nothing_else() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", extremes(1200, 800));
    let mut window = opened(&fixture, 1);
    let places = [100.0, 1100.0, 600.0].map(|x| on_screen(&mut window, x, 400.0));
    let before = places.map(|at| color(&mut window, at));
    assert!(before[0][0] > 250 && before[1][0] < 5, "{before:?}");
    window.press(Key::W);
    window.until_text("Pure white");
    assert!(says(&window, "Pure black"));
    window.harness.run_steps(20);
    std::thread::sleep(std::time::Duration::from_millis(300));
    window.harness.run_steps(4);
    let [white, black, gray] = places.map(|at| color(&mut window, at));
    assert!(white[0] > 200 && white[2] < 120, "red: {white:?}");
    assert!(black[2] > 200 && black[0] < 120, "blue: {black:?}");
    assert_eq!(gray, before[2]);
    // Not a RAW file, so there is nothing to warn about.
    assert!(!says(&window, "RAW"));
    window.press(Key::W);
    assert_eq!(places.map(|at| color(&mut window, at)), before);
    assert!(!says(&window, "Pure white"));
}

#[test]
fn a_raw_photo_says_that_the_cameras_jpeg_is_judged() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", extremes(300, 200));
    let (size, preview) = ((3000, 2000), extremes(2700, 1800));
    let raw = raw::dng(size, |_, _| 9000, &preview, (2700, 1800));
    fixture.write("b.dng", raw);
    let mut window = opened(&fixture, 2);
    window.press(Key::W);
    window.harness.run_steps(4);
    let text = "This is the camera\u{2019}s JPEG. The RAW data may still have detail there.";
    assert!(!says(&window, text));
    assert!(window.harness.query_by_label("Histogram").is_some());
    window.press(Key::ArrowRight);
    settled(&mut window);
    assert!(says(&window, text));
    assert!(says(&window, "Histogram: camera\u{2019}s JPEG"));
    // With all pixels, it is the RAW data.
    window.press(Key::Z);
    window.until_text("These are the RAW data.");
    window.until_text("Histogram: RAW data");
    assert!(!says(&window, text));
    window.press(Key::Z);
    window.harness.run_steps(4);
    assert!(says(&window, text));
    // Both have been compressed since, but this stays known.
    window.press(Key::Space);
    window.press(Key::ArrowRight);
    window.harness.run_steps(4);
    assert!(says(&window, "Histogram: camera\u{2019}s JPEG"));
    assert!(
        says(&window, "usually the camera\u{2019}s JPEG"),
        "in the grid"
    );
}

#[test]
fn the_histogram_counts_what_is_shown_and_moves_nothing() {
    let fixture = Fixture::new();
    fixture.write("a.jpg", extremes(1200, 800));
    fixture.write("b.jpg", photo_of_gray());
    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut window = fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 2);
    window.press(Key::ArrowRight);
    let folder = |window: &Window| window.harness.get_by_label("Folder").rect();
    let empty = folder(&window);
    window.harness.get_by_label("Histogram of no photo yet");
    gate.open();
    window.until_text("Histogram: 25% pure white, 25% pure black");
    assert_eq!(folder(&window), empty);
    window.press(Key::ArrowRight);
    window.until_text("Histogram: 0% pure white, 0% pure black");
    assert_eq!(folder(&window), empty);
    // The loupe shows another image of the same photo.
    window.press(Key::ArrowLeft);
    window.press(Key::Space);
    settled(&mut window);
    window.until_text("Histogram: 25% pure white, 25% pure black");
    window.press_with(Modifiers::NONE, Key::Space);
}

fn photo_of_gray() -> Vec<u8> {
    jpeg(&RgbImage::from_pixel(300, 200, Rgb(GRAY)), None)
}

fn folder_from(variable: &str) -> std::path::PathBuf {
    let folder = std::env::var_os(variable);
    folder
        .unwrap_or_else(|| panic!("{variable} is not set"))
        .into()
}

/// The photos in CULLER_SAMPLES with their sidecars, as copies.
fn samples() -> (Fixture, usize) {
    let folder = folder_from("CULLER_SAMPLES");
    let fixture = Fixture::new();
    let mut count = 0;
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let extension = path.extension().unwrap_or_default().to_ascii_lowercase();
        count += usize::from(extension == "cr3" || extension == "raf");
        let copy = fixture.folder.path().join(path.file_name().unwrap());
        std::fs::copy(&path, copy).unwrap();
    }
    assert!(count > 0);
    (fixture, count)
}

fn window_of_samples(fixture: &Fixture, count: usize, scale: f32) -> Window {
    let mut config = fixture.window_config();
    config.library.workers = 6;
    let mut window = Window::new(config, vec2(1440.0, 900.0), scale);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| {
        app.library.progress() == (count, count) && app.selection.visible().len() == count
    });
    window
}

fn save(window: &mut Window, name: &str) {
    window.harness.step();
    let folder = folder_from("CULLER_FRAMES");
    std::fs::create_dir_all(&folder).unwrap();
    let image = window.harness.render().unwrap();
    image.save(folder.join(format!("{name}.png"))).unwrap();
}

#[test]
#[ignore = "writes images of a drawing to CULLER_FRAMES"]
fn frames_of_marks_on_a_drawing() {
    // A sky that gets pure white around the sun, and hills that get pure black.
    let drawing = RgbImage::from_fn(WIDE.0, WIDE.1, |x, y| {
        let (x, y) = (x as f32, y as f32);
        let sun = 1.0 - ((x - 2250.0).hypot(y - 500.0) / 1300.0).min(1.0);
        let hill = 1350.0 + 170.0 * (x / 330.0).sin();
        let depth = (y - hill) / 400.0;
        let colors = match depth > 0.0 {
            true => [70.0, 95.0, 50.0].map(|color: f32| color * (1.0 - depth * 1.3)),
            false => [90.0, 130.0, 185.0].map(|color: f32| color + 260.0 * sun),
        };
        Rgb(colors.map(|color| color as u8))
    });
    let fixture = Fixture::new();
    let exif = focus_exif(EOS, 1, WIDE, &[AREA]);
    std::fs::write(fixture.path("drawing.jpg"), jpeg(&drawing, Some(exif))).unwrap();
    for width in [200.0, 260.0] {
        let mut config = fixture.window_config();
        config.settings.details_width = width;
        let mut window = Window::new(config, vec2(1280.0, 800.0), 2.0);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the photo", |app| app.library.progress() == (1, 1));
        window.press(Key::ArrowRight);
        window.press(Key::A);
        window.press(Key::W);
        window.press(Key::Space);
        settled(&mut window);
        window.until_text("Histogram: ");
        window.harness.run_steps(8);
        std::thread::sleep(std::time::Duration::from_secs(2));
        save(&mut window, &format!("drawing-{width}"));
    }
    let mut window = opened(&fixture, 1);
    window.press(Key::A);
    window.press(Key::W);
    window.press(Key::F);
    window.until("all pixels", |app| {
        let (id, look) = (app.selection.focused().unwrap(), app.look);
        app.library.current_image(id, Size::Full, look).is_some()
    });
    window.harness.run_steps(20);
    std::thread::sleep(std::time::Duration::from_secs(3));
    save(&mut window, "drawing-full-screen");
}

#[test]
#[ignore = "writes images of the photos in CULLER_SAMPLES to CULLER_FRAMES"]
fn frames_of_marks_on_real_photos() {
    let (fixture, count) = samples();
    let mut window = window_of_samples(&fixture, count, 1.0);
    window.press(Key::A);
    window.press(Key::W);
    window.until_text("Pure white");
    window.harness.run_steps(8);
    std::thread::sleep(std::time::Duration::from_millis(500));
    save(&mut window, "grid");
    window.press(Key::W);
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    // None of them may have pure white, so one is made much brighter.
    let id = window.app().selection.focused().unwrap();
    let path = window
        .app()
        .photo(id)
        .unwrap()
        .primary
        .with_extension("xmp");
    let bright = r#"crs:HasSettings="True" crs:ProcessVersion="15.4" crs:Exposure2012="+2.80""#;
    std::fs::write(path, sidecar(bright)).unwrap();
    window.until_text("+2.80");
    settled(&mut window);
    window.harness.run_steps(20);
    save(&mut window, "bright");
    window.press(Key::W);
    window.harness.run_steps(20);
    std::thread::sleep(std::time::Duration::from_secs(1));
    save(&mut window, "bright-warnings");
    window.press(Key::W);
    for photo in 0..count {
        settled(&mut window);
        save(&mut window, &format!("{photo:02}-focus"));
        window.press(Key::A);
        window.until("all pixels", |app| {
            let (id, look) = (app.selection.focused().unwrap(), app.look);
            app.library.current_image(id, Size::Full, look).is_some()
        });
        window.harness.run_steps(30);
        save(&mut window, &format!("{photo:02}-focus-100"));
        window.press(Key::Z);
        window.press(Key::W);
        window.harness.run_steps(4);
        std::thread::sleep(std::time::Duration::from_millis(500));
        save(&mut window, &format!("{photo:02}-warnings"));
        window.press(Key::W);
        window.press(Key::ArrowRight);
    }
}

/// `CULLER_SAMPLES=<folder> cargo test --release -p culler-app --test inspect
/// how_fast -- --ignored --nocapture`
#[test]
#[ignore = "measures with the photos in CULLER_SAMPLES"]
fn how_fast_stepping_is_with_and_without_marks() {
    let (fixture, count) = samples();
    let mut results = [false, true].map(|is_on| (is_on, Vec::new(), Vec::new()));
    // Every other round the other way around, as other work on the computer changes.
    for _ in 0..16 {
        results.reverse();
        for (is_on, waits, frames) in &mut results {
            let is_on = *is_on;
            let mut window = window_of_samples(&fixture, count, 2.0);
            window.app().settings.shows_details = is_on;
            window.press(Key::ArrowRight);
            if is_on {
                // Not in the loupe, where A zooms and so reads all pixels.
                window.press(Key::A);
                window.press(Key::W);
            }
            window.press(Key::Space);
            settled(&mut window);
            // There and back: first from the files, then from memory.
            for step in 0..2 * (count - 1) {
                let key = if step < count - 1 {
                    Key::ArrowRight
                } else {
                    Key::ArrowLeft
                };
                let start = std::time::Instant::now();
                window.harness.key_press(key);
                loop {
                    let frame = std::time::Instant::now();
                    window.harness.step();
                    frames.push(frame.elapsed().as_secs_f64() * 1000.0);
                    let app = window.app();
                    let (id, look) = (app.selection.focused().unwrap(), app.look);
                    if app.library.current_image(id, Size::Large, look).is_some() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                waits.push(start.elapsed().as_secs_f64() * 1000.0);
                // The user looks for a moment.
                let look = std::time::Instant::now();
                while look.elapsed().as_millis() < 250 {
                    let frame = std::time::Instant::now();
                    window.harness.step();
                    frames.push(frame.elapsed().as_secs_f64() * 1000.0);
                    std::thread::sleep(std::time::Duration::from_millis(8));
                }
            }
        }
    }
    for (is_on, mut waits, mut frames) in results {
        for (what, values) in [("image after", &mut waits), ("frame", &mut frames)] {
            values.sort_by(f64::total_cmp);
            let of = |part: f64| values[((values.len() - 1) as f64 * part) as usize];
            println!(
                "marks and details {is_on}, {what}: {:.1} ms (half), {:.1} ms (75%), {:.1} ms \
                 (90%), {:.1} ms (99%), {:.1} ms (longest), {:.1} ms (mean of {})",
                of(0.5),
                of(0.75),
                of(0.9),
                of(0.99),
                of(1.0),
                values.iter().sum::<f64>() / values.len() as f64,
                values.len(),
            );
        }
    }
}
