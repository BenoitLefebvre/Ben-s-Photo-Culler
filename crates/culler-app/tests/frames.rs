//! Draws the window into image files, to look at. Not a test of anything.
//!
//! `CULLER_FRAMES=<new folder> cargo test -p culler-app --test frames -- --ignored`
//! For real photos, also set `CULLER_SAMPLES` to a folder of copies.

mod support;
#[path = "support/window.rs"]
mod window;

use culler_app::app::CullerApp;
use culler_app::quit::Quit;
use culler_core::{RejectFilter, SortKey};
use eframe::egui::{Key, Modifiers, vec2};
use support::*;
use window::{CMD, Window};

fn folder_from(variable: &str) -> PathBuf {
    let folder = std::env::var_os(variable);
    PathBuf::from(folder.unwrap_or_else(|| panic!("{variable} is not set")))
}

fn save(window: &mut Window, name: &str) {
    window.harness.run_ok();
    // Until the last sorting is done.
    std::thread::sleep(Duration::from_millis(400));
    window.harness.run_ok();
    let folder = folder_from("CULLER_FRAMES");
    fs::create_dir_all(&folder).unwrap();
    let image = window.harness.render().unwrap();
    image.save(folder.join(format!("{name}.png"))).unwrap();
}

fn window(fixture: &Fixture, size: (f32, f32), scale: f32) -> Window {
    let mut config = fixture.window_config();
    config.library.workers = 6;
    let mut window = Window::new(config, vec2(size.0, size.1), scale);
    window.app().open(fixture.folder.path().to_owned());
    window
}

fn all_loaded(app: &mut CullerApp) -> bool {
    let (done, total) = app.library.progress();
    total > 0 && done == total
}

/// Pictures with a sky and a ground, some of them upright, in many states.
fn mixed(count: u32) -> Fixture {
    let fixture = Fixture::new();
    for number in 0..count {
        let (width, height) = if number % 5 == 2 {
            (400, 600)
        } else {
            (600, 400)
        };
        let hue = (number * 47 % 200) as u8;
        let image = RgbImage::from_fn(width, height, |x, y| {
            let light = (y * 160 / height) as u8;
            if y > height * 2 / 3 {
                Rgb([40 + hue / 3, 90, 40 + light / 4])
            } else {
                Rgb([
                    light + hue / 4,
                    90 + light / 2,
                    220 - (x * 60 / width) as u8,
                ])
            }
        });
        let name = format!("20260102_120{number:03}-0000_IMG_{:04}", 1000 + number);
        image.save(fixture.path(&format!("{name}.jpg"))).unwrap();
        let attributes = match number % 9 {
            0 => r#"xmp:Rating="5" crs:ProcessVersion="15.4" crs:Exposure2012="+0.60""#,
            1 => r#"xmp:Rating="3" xmp:Label="Green""#,
            2 => r#"xmp:Rating="-1""#,
            3 => {
                r#"xmp:Rating="4" xmp:Label="Red" crs:ProcessVersion="15.4" crs:Exposure2012="-0.40" crs:LookName="x""#
            }
            4 => r#"xmp:Label="To print""#,
            5 => r#"xmp:Rating="1" xmp:Label="Blue""#,
            6 => r#"xmp:Rating="2" xmp:Label="Yellow""#,
            7 => r#"xmp:Label="Purple""#,
            _ => continue,
        };
        fixture.write(&format!("{name}.xmp"), sidecar(attributes));
    }
    fixture.write("20260102_120001-0000_XYZ_0001.jpg", "not a photo");
    fixture.photo("20260102_120001-0000_XYZ_0002.jpg", BLUE);
    fixture.write("20260102_120001-0000_XYZ_0002.xmp", "<not xmp");
    // A pair. The content decides how it is decoded, not the name.
    fixture.photo("20260102_120001-0000_XYZ_0003.jpg", RED);
    fs::copy(
        fixture.path("20260102_120001-0000_XYZ_0003.jpg"),
        fixture.path("20260102_120001-0000_XYZ_0003.cr3"),
    )
    .unwrap();
    fs::create_dir(fixture.path("Été d'or")).unwrap();
    fs::create_dir_all(fixture.path("Selects/2026")).unwrap();
    fixture
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn made_up_photos() {
    let empty = Fixture::new();
    let mut first = Window::new(empty.window_config(), vec2(1200.0, 800.0), 1.0);
    save(&mut first, "01-no-folder");
    let mut nothing = window(&empty, (1200.0, 800.0), 1.0);
    nothing.until("the folder", |app| app.library.is_listed());
    save(&mut nothing, "02-empty-folder");

    let gate = Gate::new();
    let fixture = mixed(60);
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut loading = fixture.window_with(config);
    loading.until("the list", |app| app.selection.visible().len() == 63);
    save(&mut loading, "03-loading");
    drop(loading);

    let mut grid = window(&fixture, (1440.0, 900.0), 2.0);
    grid.until("everything", all_loaded);
    grid.app().sort.key = SortKey::Name;
    grid.press(Key::ArrowRight);
    grid.press(Key::ArrowDown);
    save(&mut grid, "04-mixed-2x");
    grid.press_with(Modifiers::SHIFT, Key::ArrowDown);
    grid.press_with(Modifiers::SHIFT, Key::ArrowRight);
    save(&mut grid, "05-multi-selection-2x");
    let name = grid.shown()[1].clone();
    let cell = |window: &Window, name: &str| {
        use egui_kittest::kittest::Queryable;
        window.harness.get_by_label_contains(name).rect()
    };
    let rect = cell(&grid, &name);
    grid.harness
        .hover_at(rect.left_bottom() + vec2(60.0, -14.0));
    grid.harness.run_steps(60);
    save(&mut grid, "06-hovered-stars-2x");
    grid.press(Key::O);
    save(&mut grid, "12-original-look");
    grid.press(Key::Space);
    grid.until("the large image", all_loaded);
    save(&mut grid, "07-loupe");
    grid.press(Key::Escape);
    grid.app().quit = Quit::AskFailed;
    save(&mut grid, "08-quit");
    drop(grid);

    let mut small = window(&fixture, (900.0, 600.0), 1.0);
    small.until("everything", all_loaded);
    small.app().settings.thumbnail_size = 130.0;
    small.press(Key::ArrowRight);
    small.press(Key::ArrowRight);
    save(&mut small, "09-small-1x");
    small.app().filter.edited = Some(false);
    small.app().filter.reject = RejectFilter::Hide;
    small.app().filter.labels.insert("Red".into());
    small.press(Key::Num5);
    small.app().settings.folders_width = 420.0;
    small.app().settings.details_width = 520.0;
    save(&mut small, "11-small-filtered-1x");

    let mut large = window(&fixture, (2560.0, 1400.0), 1.0);
    large.until("everything", all_loaded);
    large.press(Key::ArrowRight);
    save(&mut large, "10-large-1x");

    let lost: Vec<_> = (0..6500)
        .map(|n| {
            let name = format!("/Drive/Shoots/2026/Autumn/20260102_{n:06}.cr3");
            format!("{name}: 3 stars, label Red. The app closed before this was saved.")
        })
        .collect();
    for (name, count) in [("13-few-lost", 2), ("14-many-lost", 6500)] {
        let note = fixture.config.path().join("unsaved.txt");
        fs::write(note, lost[..count].join("\n")).unwrap();
        let mut window = window(&fixture, (900.0, 600.0), 1.0);
        window.until("everything", all_loaded);
        window.press(Key::ArrowRight);
        save(&mut window, name);
    }
    all_problems(&lost);
}

/// Lost ratings of this run and the last one, and a message about undo.
fn all_problems(lost: &[String]) {
    let fixture = Fixture::new();
    for n in 0..12 {
        fixture.photo(&format!("20260102_{n:06}.jpg"), [40, 90, 160]);
    }
    fs::write(fixture.config.path().join("unsaved.txt"), lost.join("\n")).unwrap();
    let mut config = fixture.window_config();
    config.library.decoder = "/does/not/exist".into();
    let mut window = Window::new(config, vec2(900.0, 600.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (12, 12));
    let folder = fixture.folder.path();
    let permissions = |mode| {
        fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
    };
    permissions(0o500);
    window.press(Key::ArrowRight);
    for _ in 1..12 {
        window.press_with(Modifiers::SHIFT, Key::ArrowRight);
    }
    window.press(Key::Num3);
    window.until("the errors", |app| app.library.errors().len() == 12);
    permissions(0o700);
    window.press(Key::Num4);
    window.press_with(CMD, Key::Z);
    save(&mut window, "15-all-problems");
}

#[test]
#[ignore = "needs CULLER_SAMPLES and CULLER_FRAMES"]
fn real_photos() {
    let fixture = Fixture::new();
    for entry in fs::read_dir(folder_from("CULLER_SAMPLES")).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            fs::copy(
                &path,
                fixture.path(path.file_name().unwrap().to_str().unwrap()),
            )
            .unwrap();
        }
    }
    let mut window = window(&fixture, (1440.0, 900.0), 2.0);
    window.until("everything", all_loaded);
    window.press(Key::ArrowRight);
    window.press(Key::ArrowRight);
    save(&mut window, "20-samples-2x");
    window.app().settings.thumbnail_size = 320.0;
    save(&mut window, "21-samples-large-2x");
}
