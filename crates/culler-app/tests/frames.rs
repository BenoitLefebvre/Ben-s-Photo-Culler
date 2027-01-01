//! Draws the window into image files, to look at. Not a test of anything.
//!
//! `CULLER_FRAMES=<new folder> cargo test -p culler-app --test frames -- --ignored`
//! For real photos, also set `CULLER_SAMPLES` to a folder of copies.

mod support;
#[path = "support/window.rs"]
mod window;

use std::sync::atomic::{AtomicBool, Ordering};

use culler_app::app::CullerApp;
use culler_app::icons;
use culler_app::quit::Quit;
use culler_app::tree::{ListVolumes, Root, Tab};
use culler_app::zoom::DefaultZoom;
use culler_core::{Aperture, Name, Section, Shutter, SortKey, Value};
use eframe::egui::{
    Event, HoveredFile, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton,
    TouchPhase, accesskit::Role, pos2, vec2,
};
use egui_kittest::kittest::Queryable;
use support::exif::Exif;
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
    let cell = |window: &Window, name: &str| window.harness.get_by_label_contains(name).rect();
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
    small.filter_by(&[
        (Section::Edits, Value::NotEdited),
        (Section::Labels, Value::Label(Label::Red)),
    ]);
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

/// Photos of many cameras, days and shapes.
fn varied() -> Fixture {
    let fixture = mixed(30);
    let cameras = [
        "Canon EOS R5",
        "Canon EOS R6 Mark II",
        "Camera with quite a long name, Special Edition",
        "NIKON Z 9",
    ];
    let lenses = [
        "RF24-105mm F4 L IS USM",
        "RF100-500mm F4.5-7.1 L IS USM",
        "NIKKOR Z 24-120mm f/4 S",
    ];
    for number in 0..40_usize {
        let (width, height) =
            [(600, 400), (400, 600), (500, 500), (640, 360), (600, 200)][number % 5];
        let image = RgbImage::from_pixel(width, height, Rgb([90, 120, number as u8 * 5]));
        let iso = [100, 200, 400, 800, 1600, 3200, 6400, 12_800][number % 8];
        let exposure = Exposure {
            aperture: Some([(28, 10), (4, 1), (8, 1), (11, 1), (18, 10)][number % 5]),
            shutter: Some([(1, 200), (1, 1000), (1, 60), (8, 10), (1, 4000), (30, 1)][number % 6]),
            focal: Some([(24, 1), (35, 1), (50, 1), (105, 1), (400, 1), (70, 1)][number % 6]),
            program: None,
        };
        let (camera, lens) = (cameras[number % 4], lenses[number % 3]);
        let exif = exposure_exif(camera, lens, iso, &exposure);
        let name = format!("varied_{number:02}.jpg");
        let path = fixture.write(&name, jpeg(&image, Some(exif)));
        let age = Duration::from_secs(number as u64 / 3 * 86_400);
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(std::time::SystemTime::now() - age)
            .unwrap();
    }
    fixture
}

fn show_filter(window: &mut Window, columns: &[Section]) {
    let settings = &mut window.app().settings;
    let titles = columns.iter().map(|section| section.title().to_owned());
    settings.filter_columns = titles.collect();
    settings.folds_more_filters = false;
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn filter_bar() {
    let usual = [
        Section::FileType,
        Section::Camera,
        Section::Lens,
        Section::Iso,
    ];
    let fixture = varied();
    let checks = [
        (Section::Ratings, Value::Stars(5)),
        (Section::Ratings, Value::Stars(3)),
        (Section::FileType, Value::Type("JPEG".into())),
        (Section::Lens, Value::Missing),
        (Section::Labels, Value::Missing),
        (Section::Labels, Value::Label(Label::Green)),
        (Section::Edits, Value::NotEdited),
        (Section::Iso, Value::Iso(400)),
    ];
    for (size, scale, name) in [
        ((900.0, 600.0), 1.0, "900-1x"),
        ((900.0, 600.0), 2.0, "900-2x"),
        ((1440.0, 900.0), 1.0, "1440-1x"),
        ((1440.0, 900.0), 2.0, "1440-2x"),
        ((2560.0, 1400.0), 1.0, "2560-1x"),
    ] {
        let mut window = window(&fixture, size, scale);
        window.until("everything", all_loaded);
        save(&mut window, &format!("50-hidden-{name}"));
        show_filter(&mut window, &usual);
        save(&mut window, &format!("51-no-checks-{name}"));
        window.filter_by(&checks[..4]);
        window.press(Key::ArrowRight);
        save(&mut window, &format!("52-two-and-two-{name}"));
        window.app().settings.pins_filter = true;
        window.filter_by(&checks);
        window.harness.get_by_label("Camera").hover();
        save(&mut window, &format!("53-many-checks-{name}"));
        window.click("Change the group Camera");
        save(&mut window, &format!("54-group-menu-{name}"));
        window.press(Key::Escape);
        show_filter(&mut window, &Section::ALL[2..]);
        window.app().settings.folds_more_filters = false;
        save(&mut window, &format!("55-all-groups-{name}"));
        window.app().settings.folds_more_filters = true;
        save(&mut window, &format!("56-hidden-with-checks-{name}"));
    }

    for number in 0..40 {
        let rating = format!(r#"xmp:Rating="{}""#, number % 6);
        fixture.write(&format!("varied_{number:02}.xmp"), sidecar(&rating));
    }
    let mut window = on_drive(&fixture, (1440.0, 900.0), 2.0);
    show_filter(&mut window, &usual);
    let camera = |name: &str| (Section::Camera, Value::Name(Name::new(name)));
    window.filter_by(&[
        checks[0].clone(),
        checks[1].clone(),
        camera("Canon EOS R5"),
        camera("Canon EOS R6 Mark II"),
    ]);
    for _ in 0..4 {
        window.press(Key::ArrowRight);
    }
    save(&mut window, "57-for-the-user-2x");
    drop(window);

    let gate = Gate::new();
    let mut config = fixture.window_config();
    config.library.decoder = gate.decoder();
    let mut loading = Window::new(config, vec2(900.0, 600.0), 1.0);
    loading.app().open(fixture.folder.path().to_owned());
    loading.until("the list", |app| app.selection.visible().len() > 60);
    show_filter(&mut loading, &[usual[0], usual[1], Section::DateModified]);
    loading.filter_by(&[(Section::Camera, Value::Missing)]);
    save(&mut loading, "58-not-read-yet-1x");
}

/// 60 photos with 400 keywords and a few copyright notices.
fn described() -> Fixture {
    let fixture = Fixture::new();
    let copyrights = [
        "",
        "© 2026 Someone",
        "© 2026 A Studio with a Long Name\nAll rights reserved, no use without permission",
    ];
    let common = ["Ceremony", "Été", "First dance", "Reception"];
    for number in 0..60_usize {
        let color = [90, 120, number as u8 * 4];
        fixture.photo(&format!("photo_{number:02}.jpg"), color);
        let mut keywords: Vec<_> = (number..400)
            .step_by(60)
            .map(|guest| format!("Guest {guest}"))
            .collect();
        let usual = common.iter().enumerate();
        let usual = usual.filter(|(place, _)| number % (place + 2) == 0);
        keywords.extend(usual.map(|(_, keyword)| (*keyword).to_owned()));
        if number % 9 == 0 {
            keywords.push("A keyword that is much longer than a column is wide".to_owned());
        }
        let keywords: Vec<_> = keywords.iter().map(String::as_str).collect();
        let text = about(&keywords, copyrights[number % 3]);
        fixture.write(&format!("photo_{number:02}.xmp"), text);
    }
    fixture
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn keyword_column() {
    let fixture = described();
    let columns = [Section::Keywords, Section::Copyright, Section::DateModified];
    let keyword = |text: &str| (Section::Keywords, Value::Name(Name::new(text)));
    for (size, scale, name) in [
        ((900.0, 600.0), 1.0, "900-1x"),
        ((900.0, 600.0), 2.0, "900-2x"),
        ((1440.0, 900.0), 2.0, "1440-2x"),
    ] {
        let mut window = window(&fixture, size, scale);
        window.until("everything", all_loaded);
        show_filter(&mut window, &columns);
        save(&mut window, &format!("60-keywords-{name}"));
        let list = window.harness.get_by_label("All keywords").rect();
        window
            .harness
            .hover_at(list.center_bottom() + vec2(0.0, 50.0));
        window.harness.event(Event::MouseWheel {
            source: MouseWheelSource::Unknown,
            unit: MouseWheelUnit::Point,
            delta: vec2(0.0, -20_000.0),
            phase: TouchPhase::Move,
            modifiers: Modifiers::NONE,
        });
        save(&mut window, &format!("61-end-{name}"));
        window.filter_by(&[keyword("été"), keyword("Ceremony")]);
        window.app().filter.all_keywords = true;
        window.harness.get_by_role(Role::TextInput).focus();
        window.harness.run();
        window.harness.event(Event::Text("guest 11".into()));
        save(&mut window, &format!("63-found-{name}"));
        window.harness.event(Event::Text("x".into()));
        window.app().filter = Default::default();
        save(&mut window, &format!("64-not-found-{name}"));
    }
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn exposure_columns() {
    let fixture = Fixture::new();
    let shutters = [
        (1, 4000),
        (1, 1000),
        (1, 500),
        (1, 200),
        (1, 60),
        (8, 10),
        (25, 10),
        (30, 1),
    ];
    for number in 0..40_usize {
        let (width, height) = [(600, 400), (400, 600)][usize::from(number % 5 == 1)];
        let color = [60 + number as u8 * 3, 110, 190 - number as u8 * 3];
        let image = RgbImage::from_pixel(width, height, Rgb(color));
        let exposure = Exposure {
            shutter: Some(shutters[number % 8]),
            aperture: Some([(95, 100), (18, 10), (28, 10), (4, 1), (8, 1), (11, 1)][number % 6]),
            focal: Some(
                [
                    (14, 1),
                    (24, 1),
                    (35, 1),
                    (70, 1),
                    (85, 1),
                    (200, 1),
                    (500, 1),
                ][number % 7],
            ),
            program: None,
        };
        let exposure = if number == 39 {
            Exposure {
                program: Some(9),
                ..Exposure::default()
            }
        } else {
            exposure
        };
        let exif = exposure_exif("Camera 7", "Lens 24-70mm", 400, &exposure);
        fixture.write(&format!("test_{number:02}.jpg"), jpeg(&image, Some(exif)));
    }
    let exposed = [Section::Aperture, Section::Shutter, Section::Focal];
    let columns = [&[Section::Camera], &exposed[..]].concat();
    let aperture = |number| Value::Aperture(Aperture::new(number).unwrap());
    let shutter = |seconds| Value::Shutter(Shutter::new(seconds).unwrap());
    let checks = [
        (Section::Aperture, aperture(1.8)),
        (Section::Aperture, aperture(2.8)),
        (Section::Shutter, shutter(1.0 / 1000.0)),
        (Section::Shutter, shutter(1.0 / 500.0)),
        (Section::Shutter, shutter(0.8)),
        (Section::Focal, Value::FocalRange(24, 49)),
        (Section::Focal, Value::Focal(85)),
    ];
    for (size, scale, name) in [
        ((900.0, 600.0), 1.0, "900-1x"),
        ((1440.0, 900.0), 1.0, "1440-1x"),
        ((1440.0, 900.0), 2.0, "1440-2x"),
    ] {
        let mut window = window(&fixture, size, scale);
        window.until("everything", all_loaded);
        show_filter(&mut window, &columns);
        save(&mut window, &format!("70-exposure-{name}"));
        window.filter_by(&checks);
        window.press(Key::ArrowRight);
        save(&mut window, &format!("71-exposure-checked-{name}"));
        window.app().settings.folds_more_filters = true;
        save(&mut window, &format!("72-exposure-hidden-{name}"));
    }
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn toolbar_filters() {
    let fixture = varied();
    for number in 0..40 {
        let label = match number % 4 {
            0 | 1 => r#" xmp:Label="Green""#,
            2 => r#" xmp:Label="Red""#,
            _ => "",
        };
        let marks = format!(r#"xmp:Rating="{}"{label}"#, (number * 7 + 3) % 6);
        fixture.write(&format!("varied_{number:02}.xmp"), sidecar(&marks));
    }
    let columns = [
        Section::Edits,
        Section::FileType,
        Section::Camera,
        Section::Aperture,
        Section::Shutter,
        Section::Focal,
    ];
    let checks = [
        (Section::Ratings, Value::Stars(5)),
        (Section::Ratings, Value::Stars(3)),
        (Section::Labels, Value::Label(Label::Green)),
    ];
    for (size, scale, name) in [
        ((900.0, 600.0), 1.0, "900-1x"),
        ((900.0, 600.0), 2.0, "900-2x"),
        ((1440.0, 900.0), 1.0, "1440-1x"),
        ((1440.0, 900.0), 2.0, "1440-2x"),
        ((2560.0, 1400.0), 1.0, "2560-1x"),
    ] {
        let mut window = window(&fixture, size, scale);
        window.until("everything", all_loaded);
        save(&mut window, &format!("80-toolbar-no-checks-{name}"));
        window.filter_by(&checks);
        // Past the folders.
        for _ in 0..4 {
            window.press(Key::ArrowRight);
        }
        save(&mut window, &format!("81-toolbar-hidden-{name}"));
        show_filter(&mut window, &columns);
        window.filter_by(
            &[
                &checks[..],
                &[
                    (Section::FileType, Value::Type("JPEG".into())),
                    (Section::Edits, Value::NotEdited),
                ],
            ]
            .concat(),
        );
        save(&mut window, &format!("82-toolbar-shown-{name}"));
        window.app().settings.folds_more_filters = true;
        save(&mut window, &format!("83-toolbar-hidden-with-more-{name}"));
        window.press(Key::Space);
        save(&mut window, &format!("84-loupe-{name}"));
    }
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

/// A drive with folders of all kinds, one of which has the mixed photos too.
fn drive() -> Fixture {
    let fixture = mixed(14);
    for name in [
        "2025/Selects",
        "2026/Selects",
        "Archive",
        "Un très long nom de dossier pour une séance de l'été au bord de la mer",
    ] {
        fs::create_dir_all(fixture.path(name)).unwrap();
    }
    fixture
}

/// The window with the folder of `fixture` as a volume and real icons.
fn on_drive(fixture: &Fixture, size: (f32, f32), scale: f32) -> Window {
    let volumes = [
        (Path::new("/"), "Macintosh HD"),
        (fixture.folder.path(), "Photo Drive"),
    ];
    let volumes = volumes.map(|(path, name)| Root {
        path: path.to_owned(),
        name: name.into(),
    });
    on_volumes(fixture, size, scale, Arc::new(move || volumes.to_vec()))
}

fn on_volumes(fixture: &Fixture, size: (f32, f32), scale: f32, volumes: ListVolumes) -> Window {
    let mut config = fixture.window_config();
    config.library.workers = 6;
    config.icons = icons::system();
    config.volumes = volumes;
    let home = std::env::home_dir().unwrap();
    let pictures = home.join("Pictures");
    config.places = [(home, "Home"), (pictures, "Pictures")]
        .map(|(path, name)| Root {
            path,
            name: name.into(),
        })
        .to_vec();
    let mut window = Window::new(config, vec2(size.0, size.1), scale);
    window.app().settings.tab = Tab::Volumes;
    window.harness.run_ok();
    std::thread::sleep(Duration::from_millis(100));
    window.harness.run_ok();
    window.app().go_to(fixture.folder.path().to_owned());
    window.until("everything", all_loaded);
    window
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn folders_and_paths() {
    let fixture = drive();
    let path = |name: &str| fixture.path(name);
    let long = "Un très long nom de dossier pour une séance de l'été au bord de la mer";
    let deep = "2026/Projets personnels/Bord de mer/Première journée/Matin avant le lever du soleil/\
                Boîtier A/Deuxième série/Sélection à revoir/Finale";
    fs::create_dir_all(path(deep)).unwrap();
    fs::copy(
        path("20260102_120001-0000_IMG_1001.jpg"),
        path(deep).join("a.jpg"),
    )
    .unwrap();

    let mut window = on_drive(&fixture, (1440.0, 900.0), 2.0);
    window.click("Open the folder Photo Drive");
    window.press(Key::ArrowRight);
    save(&mut window, "30-volumes-tiles-2x");
    window.right_click("2026, folder");
    save(&mut window, "31-tile-menu-2x");
    window.press(Key::Escape);
    window.app().settings.tab = Tab::Places;
    save(&mut window, "32-places-2x");
    window.app().settings.tab = Tab::Favorites;
    save(&mut window, "33-no-favorites-2x");
    window.app().settings.favorites = vec![
        path("2025/Selects"),
        path("2026/Selects"),
        path(long),
        path("Old Drive/Shoots"),
        path("Été d'or"),
        fixture.folder.path().to_owned(),
    ];
    window.harness.run_ok();
    window.harness.hover_at(pos2(120.0, 222.0));
    save(&mut window, "34-favorites-2x");
    window.harness.drag_at(pos2(120.0, 222.0));
    window.harness.step();
    window.harness.hover_at(pos2(120.0, 259.0));
    window.harness.step();
    window.harness.hover_at(pos2(120.0, 287.0));
    save(&mut window, "35-moving-a-favorite-2x");
    window.harness.drop_at(pos2(900.0, 400.0));
    window.harness.input_mut().hovered_files = vec![HoveredFile::default()];
    window.harness.hover_at(pos2(120.0, 500.0));
    save(&mut window, "36-dragging-in-2x");
    window.harness.input_mut().hovered_files.clear();
    window.filter_by(&[(Section::Ratings, Value::Stars(5))]);
    window.app().settings.thumbnail_size = 420.0;
    save(&mut window, "37-large-tiles-2x");
    window.app().go_to(path(deep));
    window.until("the photo", all_loaded);
    save(&mut window, "38-long-path-2x");
    drop(window);

    let mut small = on_drive(&fixture, (900.0, 600.0), 1.0);
    small.app().settings.thumbnail_size = 130.0;
    save(&mut small, "40-small-tiles-1x");
    small.app().go_to(path(deep));
    small.until("the photo", all_loaded);
    save(&mut small, "41-long-path-1x");
    small.click("Show the hidden folders");
    save(&mut small, "42-hidden-folders-1x");
    small.press(Key::Escape);
    small.app().go_to(path(long));
    small.until("the folder", |app| app.library.is_listed());
    small.app().settings.folders_width = 160.0;
    small.app().settings.tab = Tab::Favorites;
    small.app().settings.favorites = vec![path("2025/Selects"), path("2026/Selects"), path(long)];
    save(&mut small, "43-narrow-favorites-1x");
    small.app().go_to(fixture.folder.path().to_owned());
    small.until("everything", all_loaded);
    small.app().settings.shows_details = false;
    small.app().settings.thumbnail_size = 280.0;
    save(&mut small, "44-large-tiles-1x");
    drop(small);

    // Fewer folders, so that photos of both shapes are beside them.
    let few = mixed(14);
    let mut small = on_drive(&few, (900.0, 600.0), 1.0);
    small.app().settings.thumbnail_size = 130.0;
    small.app().settings.shows_details = false;
    save(&mut small, "45-small-tiles-and-photos-1x");
    drop(small);
    let mut large = on_drive(&few, (1920.0, 1200.0), 2.0);
    large.app().settings.thumbnail_size = 400.0;
    save(&mut large, "46-large-tiles-and-photos-2x");
    drop(large);
    folders_and_problems();
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn favorites_that_are_not_there() {
    let fixture = drive();
    let path = |name: &str| fixture.path(name);
    let long = "Un très long nom de dossier pour une séance de l'été au bord de la mer";
    let photos = fixture.folder.path().to_owned();
    let old = fixture.config.path().join("Old Drive");
    for (size, scale, width, name) in [
        ((900.0, 600.0), 1.0, 160.0, "50-narrow-1x"),
        ((900.0, 600.0), 1.0, 220.0, "51-usual-1x"),
        ((1440.0, 900.0), 2.0, 160.0, "52-narrow-2x"),
        ((1440.0, 900.0), 2.0, 220.0, "53-usual-2x"),
    ] {
        // One of the drives is there only at the start.
        let drives = [&photos, &old].map(|path| Root {
            path: path.clone(),
            name: culler_app::tree::name(path),
        });
        let is_start = AtomicBool::new(true);
        let list = move || match is_start.swap(false, Ordering::SeqCst) {
            true => drives.to_vec(),
            false => drives[..1].to_vec(),
        };
        let mut window = on_volumes(&fixture, size, scale, Arc::new(list));
        window.app().go_to(path("Archive"));
        window.app().settings.folders_width = width;
        window.app().settings.tab = Tab::Favorites;
        window.app().settings.favorites = vec![
            path("2025/Selects"),
            path("Archive"),
            path("2027/Selects"),
            path(long),
            old.join("Shoots"),
            path(&format!("{long}, deuxième partie")),
            fixture.folder.path().to_owned(),
        ];
        // The open one goes too, so that one of them is selected.
        fs::rename(path("Archive"), path("Archived")).unwrap();
        window.until_text("Archive: This folder was not found.");
        window.until_text("Shoots: This drive is not connected.");
        save(&mut window, name);
        window.harness.get_by_label_contains("Shoots:").hover();
        save(&mut window, &format!("{name}-pointed-at"));
        window.harness.get_by_label_contains("Archive:").hover();
        save(&mut window, &format!("{name}-other-reason"));
        let at = window
            .harness
            .get_by_label_contains("Archive:")
            .rect()
            .center();
        window.right_click("Archive: This folder was not found.");
        save(&mut window, &format!("{name}-menu"));
        window.press(Key::Escape);
        window.harness.run_steps(30);
        // An unavailable one on its way down.
        let from = window
            .harness
            .get_by_label_contains("Shoots:")
            .rect()
            .center();
        window.harness.hover_at(from);
        window.harness.step();
        save(&mut window, &format!("{name}-hand"));
        window.harness.drag_at(from);
        window.harness.step();
        for part in [0.5, 1.0] {
            window
                .harness
                .hover_at(from + (at - from) * part + vec2(12.0, 9.0) * part);
            window.harness.step();
        }
        save(&mut window, &format!("{name}-drag"));
        window.harness.key_press(Key::Escape);
        window.harness.step();
        window.harness.drop_at(from);
        window.harness.run_ok();
        fs::rename(path("Archived"), path("Archive")).unwrap();
    }
}

/// Folders with an error, the list of the last run and a message about undo.
fn folders_and_problems() {
    let fixture = mixed(14);
    let note = "/Shoots/Été/IMG_0001.CR3: 4 stars. The drive is full.";
    fs::write(fixture.config.path().join("unsaved.txt"), note).unwrap();
    let mut window = on_drive(&fixture, (900.0, 600.0), 1.0);
    window.app().settings.thumbnail_size = 130.0;
    let folder = fixture.folder.path();
    let permissions = |mode| {
        fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
    };
    permissions(0o500);
    // Two folders and four photos come before the pair.
    for _ in 0..7 {
        window.press(Key::ArrowRight);
    }
    window.press(Key::Num3);
    window.until("the error", |app| !app.library.errors().is_empty());
    permissions(0o700);
    // Its rating cannot be read, so undo cannot bring it back.
    window.press(Key::ArrowLeft);
    window.press(Key::ArrowLeft);
    window.press(Key::Num4);
    window.press_with(CMD, Key::Z);
    assert!(window.app().library.notice().is_some());
    window.press(Key::ArrowUp);
    window.press(Key::ArrowUp);
    save(&mut window, "47-tiles-and-problems-1x");
}

/// Pictures of a ball that flies on through each burst.
fn bursts() -> Fixture {
    let fixture = Fixture::new();
    let mut number = 1000;
    for (burst, count) in [1, 5, 1, 112, 2, 1, 4, 1, 3, 1, 1].into_iter().enumerate() {
        for shot in 0..count {
            let (width, height) = if burst == 6 { (400, 600) } else { (600, 400) };
            let hue = (burst * 53 % 160) as u8;
            let flown = (shot % 12) as f32 / 12.0;
            let ball = (width as f32 * (0.15 + flown * 0.7), height as f32 * 0.4);
            let image = RgbImage::from_fn(width, height, |x, y| {
                let away = (x as f32 - ball.0).hypot(y as f32 - ball.1);
                let light = (y * 120 / height) as u8;
                if away < 38.0 {
                    Rgb([230, 200, 90])
                } else if y > height * 2 / 3 {
                    Rgb([50 + hue / 3, 90, 50 + light / 4])
                } else {
                    Rgb([light + hue / 2, 90 + light / 2, 200 - hue / 2])
                }
            });
            let exif = Exif::at(burst as u32 * 20_000 + shot * 120).bytes();
            let name = format!("20260102_IMG_{number}");
            number += 1;
            fixture.write(&format!("{name}.jpg"), jpeg(&image, Some(exif)));
            let attributes = match (burst, shot) {
                (0, _) => r#"xmp:Rating="3""#,
                (1, 2) => r#"xmp:Rating="4" xmp:Label="Green""#,
                (1, 0) | (6, 3) => r#"xmp:Rating="-1""#,
                (6, 1) => r#"xmp:Rating="2""#,
                _ => continue,
            };
            fixture.write(&format!("{name}.xmp"), sidecar(attributes));
        }
    }
    fixture
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn stacks() {
    for (size, scale, name) in [
        ((900.0, 600.0), 1.0, "60-small-1x"),
        ((900.0, 600.0), 2.0, "61-small-2x"),
        ((1440.0, 900.0), 1.0, "62-usual-1x"),
        ((1440.0, 900.0), 2.0, "63-usual-2x"),
    ] {
        let fixture = bursts();
        let volume = Root {
            path: fixture.folder.path().to_owned(),
            name: "Photos".into(),
        };
        let volumes = Arc::new(move || vec![volume.clone()]);
        let mut window = on_volumes(&fixture, size, scale, volumes);
        if size.0 < 1000.0 {
            window.app().settings.thumbnail_size = 130.0;
        }
        window.until("everything", all_loaded);
        save(&mut window, &format!("{name}-closed"));
        window.press(Key::ArrowRight);
        window.press(Key::ArrowRight);
        window.press(Key::G);
        window.press_with(Modifiers::SHIFT, Key::ArrowRight);
        save(&mut window, &format!("{name}-open"));
        let label = "Open the stack of 112 at “20260102_IMG_1007.jpg”";
        window.harness.get_by_label(label).hover();
        save(&mut window, &format!("{name}-number"));
        window.press_with(Modifiers::SHIFT, Key::X);
        window
            .harness
            .get_by_label("Close the stack of 5 at “20260102_IMG_1005.jpg”")
            .hover();
        save(&mut window, &format!("{name}-rejected"));
        window.click("Options for stacks");
        save(&mut window, &format!("{name}-options"));
        window.press(Key::Escape);
        window.press_with(CMD, Key::A);
        save(&mut window, &format!("{name}-all"));
        window.click("Open all stacks");
        save(&mut window, &format!("{name}-all-open"));
    }
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn stacks_with_the_toolbar() {
    for (size, scale, name) in [
        ((900.0, 600.0), 1.0, "900-1x"),
        ((900.0, 600.0), 2.0, "900-2x"),
        ((1440.0, 900.0), 1.0, "1440-1x"),
        ((1440.0, 900.0), 2.0, "1440-2x"),
    ] {
        let fixture = bursts();
        let volume = Root {
            path: fixture.folder.path().to_owned(),
            name: "Photos".into(),
        };
        let volumes = Arc::new(move || vec![volume.clone()]);
        let mut window = on_volumes(&fixture, size, scale, volumes);
        if size.0 < 1000.0 {
            window.app().settings.thumbnail_size = 130.0;
        }
        window.filter_by(&[(Section::Ratings, Value::Missing)]);
        window.press(Key::ArrowRight);
        window.press(Key::G);
        save(&mut window, &format!("70-one-open-one-filter-{name}"));
        window.click("Options for stacks");
        save(&mut window, &format!("71-options-{name}"));
        window.press(Key::Escape);
        window.filter_by(&[(Section::FileType, Value::Type("JPEG".into()))]);
        save(&mut window, &format!("72-other-filter-{name}"));
    }
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn the_search_with_stacks() {
    for (size, scale, name) in [
        ((900.0, 600.0), 1.0, "900-1x"),
        ((900.0, 600.0), 2.0, "900-2x"),
        ((1440.0, 900.0), 1.0, "1440-1x"),
        ((1440.0, 900.0), 2.0, "1440-2x"),
    ] {
        let fixture = bursts();
        let mut window = window(&fixture, size, scale);
        window.until("the photos", all_loaded);
        window.harness.run_ok();
        let all: Vec<_> = window.app().library.photos().iter().collect();
        let names = all.iter().step_by(2).take(9).map(|photo| {
            let name = photo.primary.file_stem().unwrap();
            name.to_string_lossy().into_owned()
        });
        let names: Vec<_> = names.collect();
        window.press_with(CMD, Key::F);
        let list = names.join(", ") + ", 9998, 9999";
        window.harness.event(Event::Text(list));
        window.harness.run_ok();
        window.press(Key::Enter);
        window.press_with(CMD | Modifiers::SHIFT, Key::C);
        save(&mut window, &format!("80-search-and-stacks-{name}"));
        window.press(Key::N);
        window.press(Key::Num3);
        window.press(Key::N);
        save(&mut window, &format!("81-next-in-a-stack-{name}"));
    }
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn everything_together() {
    for (size, scale, name) in [
        ((900.0, 600.0), 1.0, "900-1x"),
        ((900.0, 600.0), 2.0, "900-2x"),
        ((1440.0, 900.0), 1.0, "1440-1x"),
        ((1440.0, 900.0), 2.0, "1440-2x"),
    ] {
        let fixture = Fixture::new();
        for number in 0..12_u32 {
            // Three of every four are a burst.
            let at = number / 4 * 5_000 + number % 4 * 200 + number % 4 / 3 * 2_000;
            let exif = support::exif::Exif::at(at).focus((600, 480), [60, 60, -120, 60]);
            let image = RgbImage::from_fn(600, 480, |x, y| match (x, y) {
                (400.., 0..160) => Rgb([255; 3]),
                (0..180, 400..) => Rgb([0; 3]),
                _ => Rgb([70, 90 + (y / 5) as u8, 60 + (number * 12) as u8]),
            });
            let bytes = jpeg(&image, Some(exif.bytes()));
            fixture.write(&format!("IMG_{:04}.jpg", 1000 + number), bytes);
        }
        let mut window = window(&fixture, size, scale);
        window.until("the photos", all_loaded);
        window.filter_by(&[(Section::Ratings, Value::Missing)]);
        window.press_with(CMD, Key::F);
        window.harness.event(Event::Text("IMG".into()));
        window.harness.run_ok();
        window.press(Key::Enter);
        window.press(Key::A);
        window.press(Key::W);
        window.harness.run_steps(10);
        save(&mut window, &format!("90-everything-{name}"));
        window.press(Key::ArrowRight);
        window.app().settings.default_zoom = DefaultZoom::Quadruple;
        window.press(Key::Space);
        window.press_with(Modifiers::SHIFT, Key::A);
        window.harness.run_steps(20);
        std::thread::sleep(std::time::Duration::from_secs(1));
        save(&mut window, &format!("91-everything-in-the-loupe-{name}"));
    }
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

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn the_search_by_name() {
    let paste = |window: &mut Window, text: &str| {
        window.press_with(CMD, Key::F);
        window.harness.event(Event::Paste(text.to_owned()));
        window.harness.run_ok();
    };
    for (name, size, scale) in [
        ("large", (1440.0, 900.0), 2.0),
        ("large-1x", (1440.0, 900.0), 1.0),
        ("small", (900.0, 600.0), 1.0),
        ("small-2x", (900.0, 600.0), 2.0),
    ] {
        let fixture = mixed(60);
        let mut window = window(&fixture, size, scale);
        window.until("the photos", all_loaded);
        window.press_with(CMD, Key::F);
        save(&mut window, &format!("search-{name}-1-empty"));
        paste(
            &mut window,
            "IMG_1000\nIMG_1003\nIMG_1004\nIMG_1007\nIMG_1012\nIMG_1014\nIMG_1031\n\
             IMG_1072\nIMG_1075\n1090",
        );
        window.press(Key::Enter);
        save(&mut window, &format!("search-{name}-2-list"));
        window.harness.get_by_label_contains("3 not found").click();
        window.harness.run_ok();
        save(&mut window, &format!("search-{name}-3-missing"));
        window.press(Key::Escape);
        window.filter_by(&[(Section::Ratings, Value::Stars(5))]);
        window.app().settings.folds_more_filters = false;
        save(&mut window, &format!("search-{name}-4-filter"));
        paste(&mut window, "IMG_1004");
        save(&mut window, &format!("search-{name}-5-hidden"));
        window.app().set_filter(Default::default());
        paste(&mut window, "beach");
        save(&mut window, &format!("search-{name}-6-nothing"));
        window.click("End the search");
        for _ in 0..2 {
            window.press(Key::N);
        }
        let photo = format!("{}.jpg", window.selected()[0]);
        window.harness.run_steps(30);
        window.cell(&photo).click_secondary();
        window.harness.run_ok();
        save(&mut window, &format!("search-{name}-7-menu"));
    }
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn new_folders() {
    for (size, scale) in [
        ((900.0, 600.0), 1.0),
        ((900.0, 600.0), 2.0),
        ((1440.0, 900.0), 1.0),
        ((1440.0, 900.0), 2.0),
    ] {
        let fixture = drive();
        let mut config = fixture.window_config();
        config.library.workers = 6;
        config.library.journal = Some(fixture.config.path().join("file-work.jsonl"));
        config.icons = icons::system();
        config.settings.thumbnail_size = 130.0;
        config.settings.favorites = vec![fixture.path("2025"), "/Volumes/Old Drive/Shoots".into()];
        let mut window = Window::new(config, vec2(size.0, size.1), scale);
        window.app().open(fixture.folder.path().to_owned());
        window.until("everything", all_loaded);
        window.click("Open the folder Photos");
        let tag = |name: &str| format!("80-{name}-{}-{scale}x", size.0);
        let field = "Name of the new folder";
        let wait = |window: &mut Window| {
            let start = Instant::now();
            while window.harness.query_by_label(field).is_none() {
                assert!(start.elapsed() < LIMIT);
                window.harness.step();
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        window.right_click("2025");
        save(&mut window, &tag("row-menu"));
        window.click("New folder");
        wait(&mut window);
        save(&mut window, &tag("row"));
        window.harness.event(Event::Text("SELECTS".into()));
        window.harness.run_steps(2);
        window.press(Key::Enter);
        window.until("the answer", |app| !app.library.is_working_on_files());
        save(&mut window, &tag("row-taken"));
        window.press(Key::Escape);

        window.harness.hover_at(pos2(size.0 * 0.5, size.1 - 45.0));
        window.right_click("Favorites");
        save(&mut window, &tag("tab-menu"));
        window.press(Key::Escape);
        window.app().settings.tab = Tab::Favorites;
        window.harness.run_ok();
        window.right_click("Shoots: This drive is not connected.");
        window.harness.run_steps(4);
        let entries = window.harness.get_all_by_label("New folder");
        let entry = entries.map(|entry| entry.rect()).next_back().unwrap();
        window.harness.hover_at(entry.center());
        window.harness.run_steps(8);
        save(&mut window, &tag("not-connected"));
        window.press(Key::Escape);

        window.app().settings.tab = Tab::Places;
        window.harness.run_ok();
        let area = window.harness.get_by_label("Archive, folder").rect();
        let gap = pos2(area.right() + 3.0, area.center().y);
        window.harness.hover_at(gap);
        window.harness.step();
        for pressed in [true, false] {
            window.harness.event(Event::PointerButton {
                pos: gap,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            window.harness.step();
        }
        save(&mut window, &tag("grid-menu"));
        let entries = window.harness.get_all_by_label("New folder");
        entries.last().unwrap().click();
        window.harness.run();
        wait(&mut window);
        save(&mut window, &tag("tile"));
        window.harness.event(Event::Text("a/b".into()));
        window.harness.run_steps(2);
        window.press(Key::Enter);
        save(&mut window, &tag("tile-problem"));
    }
}

/// Photos held over a tile, a row, a part of the path, and where they cannot go.
#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn dragging_photos() {
    for (size, scale, name) in [
        ((900.0, 600.0), 1.0, "small"),
        ((1440.0, 900.0), 2.0, "large"),
    ] {
        let fixture = mixed(24);
        let drive = tempfile::tempdir().unwrap();
        fs::create_dir(drive.path().join("Backup")).unwrap();
        let mut config = fixture.window_config();
        let volumes = [(fixture.folder.path(), "Disk"), (drive.path(), "Portable")];
        let volumes = volumes.map(|(path, name)| Root {
            path: path.to_owned(),
            name: name.into(),
        });
        config.volumes = Arc::new(move || volumes.to_vec());
        let mut window = Window::new(config, vec2(size.0, size.1), scale);
        let app = window.app();
        app.settings.favorites = vec![
            fixture.path("Selects"),
            drive.path().join("Backup"),
            fixture.path("Not here any more"),
        ];
        app.settings.tab = Tab::Favorites;
        app.settings.thumbnail_size = 150.0;
        app.settings.shows_details = size.0 > 1000.0;
        app.open(fixture.folder.path().to_owned());
        window.until("the photos", all_loaded);
        window.until_text("Not here any more: ");
        save(&mut window, &format!("drag-{name}-before"));
        let photos: Vec<_> = window.app().selection.visible()[..3].to_vec();
        window.app().selection.click(photos[0]);
        window.app().selection.extend_to(photos[2]);
        window.harness.run_steps(30);
        let at = |window: &Window, text: &str| {
            let node = window.harness.get_all_by_label_contains(text).last();
            node.unwrap().rect().center()
        };
        let from = at(&window, "IMG_1000") - vec2(0.0, 20.0);
        window.harness.hover_at(from);
        window.harness.run_steps(2);
        window.harness.event(Event::PointerButton {
            pos: from,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        window.harness.step();
        let nowhere = pos2(size.0 - 60.0, size.1 - 80.0);
        let path = window.harness.get_by_role_and_label(Role::Button, "Disk");
        let path = path.rect().center();
        for (to, what) in [
            (at(&window, "Selects, folder"), "tile"),
            (pos2(60.0, at(&window, "Backup").y), "row-of-another-drive"),
            (at(&window, "Not here any more: "), "row-refused"),
            (path, "path-not-here"),
            (nowhere, "nowhere"),
        ] {
            window.harness.hover_at(to);
            save(&mut window, &format!("drag-{name}-{what}"));
        }
        let row = window
            .harness
            .get_by_role_and_label(Role::ListBoxOption, "Selects");
        let to = pos2(60.0, row.rect().center().y);
        window.harness.hover_at(to);
        window
            .harness
            .event(Event::ModifiersChanged(Modifiers::ALT));
        save(&mut window, &format!("drag-{name}-row-with-option"));
    }
}
