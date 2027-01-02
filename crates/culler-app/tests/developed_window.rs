//! What the window shows while an edited RAW is developed, and afterwards.

#[path = "support/raw.rs"]
mod raw;
mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::Mode;
use culler_app::zoom::{DefaultZoom, View};
use eframe::egui::{Key, Rect};
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use support::*;
use window::{CMD, Window};

/// Wider than the large image, also after the crop, but quick to develop.
const SIZE: (u32, u32) = (3000, 200);
const EDITS: &str = r#"crs:ProcessVersion="15.4" crs:HasSettings="True" crs:Exposure2012="+0.50" crs:Sharpness="60" crs:HasCrop="True" crs:CropLeft="0.05" crs:CropTop="0.05" crs:CropRight="0.95" crs:CropBottom="0.95" crs:CropAngle="2""#;
const LARGE: Size = Size::Large;
const EDITED: Look = Look::Edited;

/// `count` edited RAW photos.
fn edited(count: usize) -> Fixture {
    let light = |x: u32| x * 200 / SIZE.0 + 20;
    let small = (SIZE.0 / 2, SIZE.1 / 2);
    let preview = RgbImage::from_fn(small.0, small.1, |x, _| Rgb([light(2 * x) as u8; 3]));
    let level = |x, _| (light(x) * 100) as u16;
    let camera = ["Canon", "Canon EOS R5 Mark II"];
    let bytes = raw::dng_from(camera, SIZE, level, &jpeg(&preview, None), small);
    let fixture = Fixture::new();
    for name in &["a", "b", "c", "d"][..count] {
        fixture.write(&format!("{name}.dng"), &bytes);
        fixture.write(&format!("{name}.xmp"), sidecar(EDITS));
    }
    fixture
}

/// With the first photo in the loupe.
fn opened(fixture: &Fixture, count: usize) -> Window {
    let mut window = fixture.window();
    window.until("the list", |app| app.selection.visible().len() == count);
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    window
}

fn view(window: &mut Window) -> View {
    *window.app().loupe_view().expect("no photo on screen")
}

fn has(window: &Window, text: &str) -> bool {
    let mut all = window.harness.query_all_by_label_contains(text);
    all.next().is_some()
}

#[test]
fn the_loupe_says_what_it_shows_and_nothing_moves() {
    let fixture = edited(1);
    let mut window = opened(&fixture, 1);
    let id = window.id("a");
    window.until("the quick image", |app| {
        app.library.current_image(id, LARGE, EDITED).is_some()
    });
    assert!(!window.app().library.is_developed(id, LARGE));
    let before = view(&mut window);
    window.harness.step();
    assert!(has(&window, "Quick preview"));
    assert!(has(&window, "Not shown in the picture: Sharpening"));
    assert!(has(&window, "developing 1"));
    window.until_text("JPEG with edits");
    let mut frames = 0;
    while !window.app().library.is_developed(id, LARGE) {
        window.harness.step();
        assert_eq!(view(&mut window), before);
        assert!(!has(&window, "Loading"));
        std::thread::sleep(Duration::from_millis(5));
        frames += 1;
        assert!(frames < 5000, "it is not developed");
    }
    for _ in 0..10 {
        window.harness.step();
        assert_eq!(view(&mut window), before);
        assert!(!has(&window, "Loading"));
    }
    // What the picture was made from is told a little after it is there.
    window.until_text("Developed from RAW, with edits");
    assert_eq!(view(&mut window), before);
    for text in [
        "Developed from RAW",
        "Developed from RAW, with edits",
        "Edited (approx.)",
    ] {
        assert!(
            window.harness.query_all_by_label(text).count() > 0,
            "{text}"
        );
    }
    for text in ["Quick preview", "Not shown", "developing", "before edits"] {
        assert!(!has(&window, text), "{text}");
    }
    // The original is the camera's picture.
    window.press(Key::O);
    window.harness.run_steps(4);
    assert!(!has(&window, "Developed from RAW") && !has(&window, "Quick preview"));
}

/// The quick image of `Size::Full` is for photos that cannot be developed.
fn assert_no_full(window: &mut Window, ids: &[PhotoId]) {
    let library = &mut window.app().library;
    for &id in ids {
        assert!(!library.has_image(id, Size::Full, EDITED));
        assert!(!library.is_on_its_way(id, Size::Full, EDITED));
    }
}

#[test]
fn zoomed_in_an_edited_photo_gets_pieces_with_its_edits() {
    let fixture = edited(1);
    let mut window = opened(&fixture, 1);
    let id = window.id("a");
    window.press(Key::Z);
    // First the large image, whose brightness they have.
    window.until("the pieces", |app| {
        let has_pieces = app.has_all_pieces(id);
        assert!(!has_pieces || app.library.is_developed(id, LARGE));
        has_pieces
    });
    assert_no_full(&mut window, &[id]);
    window.harness.run_steps(4);
    window.until_text("Developed from RAW, with edits");
    assert!(!has(&window, "Loading") && !has(&window, "Not at full sharpness"));
    let zoomed = view(&mut window).zoom();

    // The original has no pieces.
    window.press(Key::O);
    window.until("every pixel of the original", |app| {
        app.library.has_image(id, Size::Full, Look::Original)
    });
    window.harness.run_steps(2);
    assert!(!window.app().has_all_pieces(id));
    assert_eq!(view(&mut window).zoom(), zoomed);
    window.press(Key::O);
    window.until("the pieces again", |app| app.has_all_pieces(id));
    assert_eq!(view(&mut window).zoom(), zoomed);

    // Nothing of it stays on the graphics chip with the whole photo.
    window.press(Key::Z);
    window.harness.run_steps(2);
    assert!(!window.app().has_all_pieces(id));
    // And nothing more is made of it.
    assert!(!window.app().library.is_looked_at_closely(id));
}

/// The numbers of all loading marks, and where they are.
fn marks(window: &Window) -> Vec<(u32, Rect)> {
    let all = window.harness.query_all_by_label_contains("Loading… ");
    all.map(|mark| {
        let node = mark.accesskit_node();
        let text = node.label().or(node.value()).unwrap();
        let number = text.strip_prefix("Loading… ").unwrap();
        let number = number.strip_suffix('%').expect("no number");
        (number.parse().unwrap(), mark.rect())
    })
    .collect()
}

fn gated(fixture: &Fixture, gate: &Gate, count: usize) -> Window {
    gated_for(fixture, gate, count, false)
}

/// `with_files` is for work on files, which needs a place for its notes.
fn gated_for(fixture: &Fixture, gate: &Gate, count: usize, with_files: bool) -> Window {
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    if with_files {
        config.library.journal = Some(fixture.config.path().join("file-work.jsonl"));
        // The Recycle Bin itself, only for a made-up photo on a computer of
        // GitHub; elsewhere the stand-in stays, which lets no test use the
        // Trash of a person.
        if cfg!(windows) && std::env::var_os("GITHUB_ACTIONS").is_some() {
            config.library.trash = TrashCan::default();
        }
    }
    let mut window = Window::new(config, (1440.0, 900.0).into(), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the list", |app| app.selection.visible().len() == count);
    window
}

/// How long until the next frame, if nothing happens.
fn next_frame(window: &Window) -> Duration {
    let all = window.harness.output().viewport_output.values();
    all.map(|viewport| viewport.repaint_delay).min().unwrap()
}

/// No frame is asked for within half a second. The app may first count down to
/// one that it has planned, like the next sorting of the list: a fast computer
/// is here before that. One that went on asking would still be found.
#[track_caller]
fn assert_at_rest(window: &mut Window) {
    let start = Instant::now();
    while next_frame(window) <= Duration::from_millis(500)
        && start.elapsed() < Duration::from_secs(1)
    {
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    let rest = next_frame(window);
    window.harness.step();
    let asked = window.harness.ctx.repaint_causes();
    let asked: Vec<_> = asked.iter().map(ToString::to_string).collect();
    assert!(
        rest > Duration::from_millis(500),
        "{rest:?}, asked by {asked:?}"
    );
}

/// Zoomed in on the first photo, which cannot be opened while the gate is shut.
fn waiting(fixture: &Fixture, gate: &Gate, slowness: f64) -> (Window, PhotoId) {
    zoomed(gated(fixture, gate, 1), slowness)
}

fn zoomed(mut window: Window, slowness: f64) -> (Window, PhotoId) {
    window.app().expect_slow_loading(slowness);
    window.press(Key::ArrowRight);
    window.press(Key::Space);
    let id = window.id("a");
    window.until("the large image", |app| app.library.is_developed(id, LARGE));
    window.harness.run_steps(8);
    assert_eq!(marks(&window), []);
    window.press(Key::Z);
    window.until_text("Loading… ");
    (window, id)
}

#[test]
fn a_file_being_opened_has_a_number_that_rises_and_waits() {
    let (fixture, gate) = (edited(1), Gate::for_unpacking());
    // Else it is so small that it should be there at once.
    let (mut window, id) = waiting(&fixture, &gate, 100.0);
    let (first, place) = marks(&window)[0];
    assert!(first < 40, "{first}");
    let mut numbers = vec![first];
    for _ in 0..80 {
        window.harness.step();
        let now = marks(&window)[0];
        assert_eq!(now.1, place, "nothing moves");
        numbers.push(now.0);
    }
    assert!(numbers.is_sorted());
    assert_eq!(numbers.last(), Some(&90));
    numbers.dedup();
    assert!(numbers.len() > 8, "{numbers:?}");
    // Only a look at the photo once a second.
    assert_at_rest(&mut window);
    let known = window.app().known_loading_times();
    gate.open();
    window.until("the pieces", |app| app.has_all_pieces(id));
    window.harness.run_steps(8);
    assert_eq!(marks(&window), []);
    assert_at_rest(&mut window);
    assert_eq!(window.app().known_loading_times(), known + 2);
}

#[test]
fn a_mark_ends_with_a_failure_and_nothing_is_learned() {
    let (fixture, gate) = (edited(1), Gate::for_unpacking());
    let (mut window, id) = waiting(&fixture, &gate, 1.0);
    let known = window.app().known_loading_times();
    // Without it, every helper ends, and none can be started.
    drop(gate);
    window.until("the failure", |app| !app.library.is_looked_at_closely(id));
    let start = Instant::now();
    while !marks(&window).is_empty() {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    window.until_text("Edits only approximate at this zoom");
    window.harness.run_steps(8);
    assert_eq!(marks(&window), []);
    assert_eq!(window.app().known_loading_times(), known);
}

#[test]
fn a_mark_ends_while_the_window_is_hidden_and_nothing_is_learned() {
    let (fixture, gate) = (edited(1), Gate::for_unpacking());
    let (mut window, id) = waiting(&fixture, &gate, 1.0);
    let known = window.app().known_loading_times();
    // It is not drawn for five minutes.
    let now = window.harness.ctx.input(|input| input.time);
    window.harness.input_mut().time = Some(now + 300.0);
    window.harness.step();
    window.harness.input_mut().time = None;
    gate.open();
    window.until("the pieces", |app| app.has_all_pieces(id));
    window.harness.run_steps(8);
    assert_eq!(marks(&window), []);
    // Only the pieces, which were made after that.
    assert_eq!(window.app().known_loading_times(), known + 1);
}

#[test]
fn each_compared_photo_has_a_number() {
    let (fixture, gate) = (edited(2), Gate::for_unpacking());
    let mut window = gated(&fixture, &gate, 2);
    window.press_with(CMD, Key::A);
    window.press(Key::C);
    let ids: Vec<_> = window.app().compared().iter().map(|pane| pane.0).collect();
    let both = ids.clone();
    window.until("both developed", move |app| {
        both.iter().all(|&id| app.library.is_developed(id, LARGE))
    });
    window.press(Key::Z);
    let start = Instant::now();
    while marks(&window).len() < 2 {
        assert!(start.elapsed() < LIMIT, "{:?}", marks(&window));
        window.harness.step();
    }
    gate.open();
    window.until("all pieces", move |app| {
        ids.iter().all(|&id| app.has_all_pieces(id))
    });
    window.harness.run_steps(8);
    assert_eq!(marks(&window), []);
}

#[test]
fn with_the_zoom_kept_each_photo_gets_its_pieces() {
    let fixture = edited(3);
    let mut window = opened(&fixture, 3);
    let ids = ["a", "b", "c"].map(|name| window.id(name));
    window.app().settings.keeps_zoom = true;
    window.press(Key::Z);
    window.until("the first", |app| app.has_all_pieces(ids[0]));
    let before = view(&mut window);
    for id in [ids[1], ids[2]] {
        // The next one has its view before it is looked at, and nobody looks at it
        // closely once it is there.
        window.until("the next view", |app| app.library.has_view_ahead(id));
        window.press(Key::ArrowRight);
        assert!(window.app().has_all_pieces(id));
        assert!(!has(&window, "Loading"));
        assert_eq!(view(&mut window), before);
    }
    assert_no_full(&mut window, &ids);
}

#[test]
fn compared_photos_all_get_their_pieces() {
    let fixture = edited(2);
    let mut window = fixture.window();
    window.until("the list", |app| app.selection.visible().len() == 2);
    window.app().settings.default_zoom = DefaultZoom::Actual;
    window.press_with(CMD, Key::A);
    window.press(Key::C);
    let ids = ["a", "b"].map(|name| window.id(name));
    window.press(Key::Z);
    // Each takes its time.
    window.until("one of them", |app| {
        ids.iter().any(|&id| app.has_all_pieces(id))
    });
    window.until("the developed images", |app| {
        ids.iter().all(|&id| app.library.is_developed(id, LARGE))
    });
    window.until("the pieces of both", |app| {
        ids.iter().all(|&id| app.has_all_pieces(id))
    });
    assert_no_full(&mut window, &ids);
}

#[test]
fn compared_photos_stay_where_they_are_when_they_are_developed() {
    let fixture = edited(2);
    let mut window = fixture.window();
    window.until("the list", |app| app.selection.visible().len() == 2);
    window.press_with(CMD, Key::A);
    window.press(Key::C);
    assert_eq!(window.app().mode, Mode::Compare);
    let ids = ["a", "b"].map(|name| window.id(name));
    window.until("the quick images", |app| {
        let library = &mut app.library;
        ids.iter()
            .all(|&id| library.current_image(id, LARGE, EDITED).is_some())
    });
    window.harness.step();
    let before = window.app().compared();
    let start = Instant::now();
    while !ids
        .iter()
        .all(|&id| window.app().library.is_developed(id, LARGE))
    {
        window.harness.step();
        assert_eq!(window.app().compared(), before);
        assert!(!has(&window, "Loading"));
        assert!(start.elapsed() < LIMIT);
        std::thread::sleep(Duration::from_millis(5));
    }
    window.harness.run_steps(4);
    window.until_text("Developed from RAW, with edits");
    assert_eq!(window.app().compared(), before);
}

// To look at, and to compare

fn folder_from(variable: &str) -> PathBuf {
    std::env::var_os(variable).expect(variable).into()
}

/// A drawing, once as the camera's JPEG and once as sensor data, with another
/// tone, so that the two can be told apart.
fn drawing() -> Fixture {
    let (width, height) = (3000_u32, 2000_u32);
    let color = |x: f32, y: f32| -> [f32; 3] {
        let off = |a: f32, b: f32| (x - a).hypot((y - b) / 1.5);
        let is_line = (x * 60.0).fract() < 0.08 || (y * 40.0).fract() < 0.08;
        match () {
            () if off(0.75, 0.25) < 0.07 => [1.0, 0.95, 0.7],
            () if off(0.4, 0.55) < 0.13 && is_line => [0.2, 0.08, 0.05],
            () if off(0.4, 0.55) < 0.13 => [0.55, 0.3, 0.2],
            () if y > 0.7 => [0.05 + 0.1 * x, 0.12, 0.05],
            () => [0.12, 0.2 + 0.2 * y, 0.45],
        }
    };
    let preview = RgbImage::from_fn(1500, 1000, |x, y| {
        let color = color(x as f32 / 1500.0, y as f32 / 1000.0);
        Rgb(color.map(|v| (v.powf(0.45) * 235.0) as u8))
    });
    let level = |x: u32, y: u32| {
        let color = color(x as f32 / width as f32, y as f32 / height as f32);
        let balance = [0.5, 1.0, 0.667];
        let at = (x % 2 + y % 2) as usize;
        (color[at] * balance[at] * 30_000.0) as u16
    };
    let camera = ["Canon", "Canon EOS R5 Mark II"];
    let bytes = raw::dng_from(
        camera,
        (width, height),
        level,
        &jpeg(&preview, None),
        (1500, 1000),
    );
    let fixture = Fixture::new();
    for name in ["a", "b"] {
        fixture.write(&format!("{name}.dng"), &bytes);
        fixture.write(&format!("{name}.xmp"), sidecar(EDITS));
    }
    fixture
}

/// Copies of an edited photo of each kind.
fn real() -> Fixture {
    let fixture = Fixture::new();
    let mut paths: Vec<_> = fs::read_dir(folder_from("CULLER_SAMPLES"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    for ending in ["cr3", "raf"] {
        let is_wanted = |path: &&PathBuf| {
            let kind = path.extension().map(|kind| kind.to_ascii_lowercase());
            kind.is_some_and(|kind| kind == ending) && path.with_extension("xmp").exists()
        };
        let path = paths.iter().find(is_wanted).expect("no edited photo");
        for (from, kind) in [(path.clone(), ending), (path.with_extension("xmp"), "xmp")] {
            fs::copy(from, fixture.path(&format!("{ending}.{kind}"))).unwrap();
        }
    }
    fixture
}

fn save(window: &mut Window, name: &str) {
    let folder = folder_from("CULLER_FRAMES");
    fs::create_dir_all(&folder).unwrap();
    let image = window.harness.render().unwrap();
    image.save(folder.join(format!("{name}.png"))).unwrap();
}

fn frames_of(fixture: &Fixture, prefix: &str) {
    for (size, scale, name) in [
        ((1440.0, 900.0), 1.0, "large-1x"),
        ((1440.0, 900.0), 2.0, "large-2x"),
        ((900.0, 600.0), 1.0, "small-1x"),
        ((900.0, 600.0), 2.0, "small-2x"),
    ] {
        let name = format!("{prefix}{name}");
        let mut window = Window::new(fixture.window_config(), size.into(), scale);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the list", |app| app.selection.visible().len() == 2);
        let first = window.app().selection.visible()[0];
        let is_quick = move |app: &mut culler_app::app::CullerApp| {
            app.library.current_image(first, LARGE, EDITED).is_some()
        };
        window.press(Key::ArrowRight);
        window.press(Key::Space);
        window.until("the quick image", is_quick);
        window.until_text("JPEG with edits");
        assert!(!window.app().library.is_developed(first, LARGE));
        save(&mut window, &format!("{name}-1-quick"));
        let developed =
            move |app: &mut culler_app::app::CullerApp| app.library.is_developed(first, LARGE);
        window.until("the developed image", developed);
        window.until_text("Developed from RAW, with edits");
        window.harness.run_steps(8);
        save(&mut window, &format!("{name}-2-developed"));
        window.press(Key::W);
        window.until_text("Pure white and black in the picture developed from RAW");
        window.harness.run_steps(8);
        save(&mut window, &format!("{name}-3-warnings"));
        window.press(Key::W);
        window.press(Key::Z);
        window.until("its pieces", move |app| app.has_all_pieces(first));
        // Until they have faded in.
        window.harness.run_steps(12);
        save(&mut window, &format!("{name}-5-zoomed"));
        window.press(Key::Z);
        window.press(Key::Escape);
        window.press_with(CMD, Key::A);
        window.press(Key::C);
        let ids = window.app().compared();
        assert_eq!(ids.len(), 2);
        window.until("both developed", move |app| {
            ids.iter()
                .all(|&(id, _)| app.library.is_developed(id, LARGE))
        });
        window.harness.run_steps(8);
        save(&mut window, &format!("{name}-4-compared"));
    }
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames() {
    frames_of(&drawing(), "");
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames_of_the_loading_mark() {
    for scale in [1.0, 2.0] {
        let (fixture, gate) = (drawing(), Gate::for_unpacking());
        let mut config = fixture.window_config();
        config.library.decoder = gate.decoder();
        let mut window = Window::new(config, (1440.0, 900.0).into(), scale);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the list", |app| app.selection.visible().len() == 2);
        let first = window.app().selection.visible()[0];
        window.press(Key::ArrowRight);
        window.press(Key::Space);
        let developed =
            move |app: &mut culler_app::app::CullerApp| app.library.is_developed(first, LARGE);
        window.until("the developed image", developed);
        window.press(Key::Z);
        window.until_text("Loading… ");
        save(&mut window, &format!("loading-{scale}x"));
    }
}

/// Not to be shown to anybody.
#[test]
#[ignore = "writes images of the photos in CULLER_SAMPLES to CULLER_FRAMES"]
fn frames_of_real_photos() {
    frames_of(&real(), "real-");
}

/// How far the second image is from its place in the first, in pixels, along
/// `step` (1 for x, the width for y). Goes by where the brightness changes.
fn shift(images: [&PixelBuf; 2], step: usize) -> i64 {
    let edges = images.map(|image| {
        let light: Vec<f64> = (image.rgb.chunks(3)).map(|p| f64::from(p[1])).collect();
        (0..light.len() - step)
            .map(|at| light[at + step] - light[at])
            .collect::<Vec<_>>()
    });
    let likeness = |by: i64| {
        let from = 8 * step;
        let to = edges[0].len() - from;
        let second = |at: usize| edges[1][(at as i64 + by * step as i64) as usize];
        let sums = (from..to).fold([0.0; 3], |[ab, aa, bb], at| {
            let (a, b) = (edges[0][at], second(at));
            [ab + a * b, aa + a * a, bb + b * b]
        });
        sums[0] / (sums[1] * sums[2]).sqrt()
    };
    (-6..=6)
        .max_by(|&a, &b| likeness(a).total_cmp(&likeness(b)))
        .unwrap()
}

#[test]
#[ignore = "compares the photos in CULLER_SAMPLES"]
fn real_photos_stay_in_their_place_when_developed() {
    let fixture = real();
    let mut app = fixture.open();
    for id in app.loaded(2) {
        app.library.set_priority(Some(id), &[], &[]);
        let quick = app.image(id, LARGE, EDITED);
        let developed = app.until("the developed image", |library| {
            let ImageState::Ready(image) = library.image(id, LARGE, EDITED) else {
                panic!("an empty frame");
            };
            library.is_developed(id, LARGE).then_some(image)
        });
        assert!(!Arc::ptr_eq(&quick, &developed));
        assert_eq!(shape(&quick), shape(&developed));
        for step in [1, quick.width as usize] {
            let shift = shift([&quick, &developed], step);
            assert_eq!(shift, 0, "moved by pixels along {step}");
        }
    }
}

/// A number from 0 to 1 for a whole place, without a pattern.
fn random(x: i32, y: i32) -> f32 {
    let mixed = (x.wrapping_mul(374_761_393)).wrapping_add(y.wrapping_mul(668_265_263));
    let mixed = (mixed ^ (mixed >> 13)).wrapping_mul(1_274_126_177);
    ((mixed ^ (mixed >> 16)) & 1023) as f32 / 1023.0
}

/// How much the color changes from each pixel to the next. Of something gray, it does
/// not, except at colored edges.
fn color_at_edges(width: u32, rgb: &[u8]) -> f64 {
    let (mut sum, mut count) = (0, 0);
    for row in rgb.chunks_exact(width as usize * 3) {
        let pixels = row.as_chunks::<3>().0.iter();
        let colors: Vec<(i32, i32)> = pixels
            .map(|[r, g, b]| [r, g, b].map(|v| i32::from(*v)))
            .map(|[r, g, b]| (r - g, b - g))
            .collect();
        for two in colors.windows(2) {
            sum += (two[0].0 - two[1].0).abs() + (two[0].1 - two[1].1).abs();
            count += 1;
        }
    }
    f64::from(sum) / f64::from(count)
}

/// With the real decoder, from the sensor to the screen: the lens shifts red and blue
/// around the middle of the sensor, which is not the middle of what is shown.
#[test]
fn a_turned_and_cropped_photo_has_no_colored_edges() {
    // Longer than the large image after the crop, or it would need no pieces.
    const PHOTO: (u32, u32) = (3600, 2000);
    let (across, down) = (PHOTO.0 as f32 / 2.0, PHOTO.1 as f32 / 2.0);
    let soft = |t: f32| t * t * (3.0 - 2.0 * t);
    // Gray spots of 7 pixels.
    let light = |x: f32, y: f32| {
        let (x, y) = (x / 7.0, y / 7.0);
        let (left, top) = (x.floor(), y.floor());
        let (u, v) = (soft(x - left), soft(y - top));
        let at = |dx: i32, dy: i32| random(left as i32 + dx, top as i32 + dy);
        let row = |dy: i32| at(0, dy) * (1.0 - u) + at(1, dy) * u;
        0.1 + 0.6 * (row(0) * (1.0 - v) + row(1) * v)
    };
    let photo = |[red, blue]: [f32; 2]| {
        let level = move |x: u32, y: u32| {
            // How the sensor sees gray, and how far the color is off in the corner.
            let (part, shift) = match (x % 2, y % 2) {
                (0, 0) => (0.5, red),
                (1, 1) => (4.0 / 6.0, blue),
                _ => (1.0, 0.0),
            };
            let (x, y) = (x as f32 + 0.5 - across, y as f32 + 0.5 - down);
            let scale = 1.0 - shift / across.hypot(down);
            (light(x * scale, y * scale) * part * 60_000.0) as u16
        };
        let preview = RgbImage::from_pixel(360, 200, Rgb([128; 3]));
        let camera = ["Canon", "Canon EOS R5 Mark II"];
        raw::dng_from(camera, PHOTO, level, &jpeg(&preview, None), (360, 200))
    };
    let edits = |aligns: u8| {
        sidecar(&format!(
            r#"tiff:Orientation="6" crs:ProcessVersion="15.4" crs:HasSettings="True" crs:Exposure2012="+0.10" crs:AutoLateralCA="{aligns}" crs:HasCrop="True" crs:CropLeft="0.02" crs:CropTop="0.04" crs:CropRight="0.8" crs:CropBottom="0.9" crs:CropAngle="3""#
        ))
    };
    let fixture = Fixture::new();
    let (lens, none) = ([2.8, -1.8], [0.0; 2]);
    for (name, lens, aligns) in [("a", lens, 1), ("b", lens, 0), ("c", none, 1)] {
        fixture.write(&format!("{name}.dng"), photo(lens));
        fixture.write(&format!("{name}.xmp"), edits(aligns));
    }
    let mut window = opened(&fixture, 3);
    let mut found = Vec::new();
    for name in ["a", "b", "c"] {
        let id = window.id(name);
        window.until("the large image", |app| app.library.is_developed(id, LARGE));
        let large = window.app().library.current_image(id, LARGE, EDITED);
        let large = large.unwrap();
        assert!(large.width < large.height, "it is not turned");
        window.press(Key::Z);
        window.until("its pieces", |app| app.has_all_pieces(id));
        let pieces = window.app().library.pixels_of_pieces(id);
        assert!(!pieces.is_empty());
        let all = pieces
            .iter()
            .map(|(width, rgb)| color_at_edges(*width, rgb));
        let closely = all.sum::<f64>() / pieces.len() as f64;
        found.push([color_at_edges(large.width, &large.rgb), closely]);
        window.press(Key::Z);
        window.press(Key::ArrowRight);
    }
    println!("{found:.2?}");
    for (i, what) in ["the large image", "its pieces"].into_iter().enumerate() {
        let [with, without, clean] = [0, 1, 2].map(|photo| found[photo][i]);
        assert!(with < without / 2.0, "{what}: {found:?}");
        assert!(with < clean * 1.5, "{what}: {found:?}");
    }
}

/// Carries the order out for the photo and waits for the end.
#[track_caller]
fn work_on(window: &mut Window, id: PhotoId, order: culler_app::files::Order) {
    use culler_core::files::OnClash;
    let library = &mut window.app().library;
    library.prepare_files(&[id], order, OnClash::Skip).unwrap();
    let start = Instant::now();
    let prepared = loop {
        let library = &mut window.app().library;
        library.poll();
        if let Some(prepared) = library.take_prepared() {
            break prepared;
        }
        assert!(start.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(prepared.problem, None);
    assert_eq!(prepared.plan.skipped, []);
    window.app().library.run_files(prepared.plan);
    window.until("the end", |app| !app.library.is_working_on_files());
    window.harness.run_ok();
}

/// The helper that keeps the sensor data of a photo seen closely has closed
/// the file by then: on Windows, an open file could be neither renamed nor
/// recycled.
#[test]
fn a_raw_photo_seen_closely_can_be_renamed_and_put_in_the_trash() {
    use culler_app::files::Order;
    let (fixture, gate) = (edited(1), Gate::for_unpacking());
    let (mut window, id) = zoomed(gated_for(&fixture, &gate, 1, true), 1.0);
    gate.open();
    window.until("the pieces", |app| app.has_all_pieces(id));
    work_on(&mut window, id, Order::Rename(vec![(id, "named".into())]));
    assert_eq!(window.app().library.errors(), Vec::<String>::new());
    assert!(fixture.path("named.dng").exists() && fixture.path("named.xmp").exists());
    assert!(!fixture.path("a.dng").exists() && !fixture.path("a.xmp").exists());

    // The Recycle Bin itself, so only with a made-up photo on a computer of
    // GitHub. Windows does not say where the file is then, which the app
    // reports; the photo is gone from its folder.
    if cfg!(windows) && std::env::var_os("GITHUB_ACTIONS").is_some() {
        let id = window.app().selection.visible()[0];
        work_on(&mut window, id, Order::Trash);
        assert!(!fixture.path("named.dng").exists() && !fixture.path("named.xmp").exists());
    }
}
