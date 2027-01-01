//! Everything that opens over the photos, in the least window that the zoom leaves.

mod support;
#[path = "support/window.rs"]
mod window;

use std::cell::RefCell;
use std::sync::Mutex;

use culler_app::app::open_in::App as OtherApp;
use culler_app::files::{How, Order};
use culler_app::quit::Quit;
use culler_app::title_bar::TitleBar;
use culler_app::tree::Chosen;
use culler_app::ui_zoom::LEAST_WINDOW;

use culler_core::files::OnClash;
use eframe::egui::accesskit::Role;
use eframe::egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, Vec2, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use support::exif::Exif;
use support::*;
use window::{CMD, Window};

const LIGHTROOM: &str = r#"xmp:CreatorTool="Adobe Photoshop Lightroom Classic 16.0.1 (Macintosh)""#;
/// As long as such names get.
const CAMERAS: [&str; 2] = ["Canon EOS R5m2", "FUJIFILM GFX100S II"];
const REFRESHED: &str = "Folder refreshed";
const SHORTCUTS: &str = "Keyboard shortcuts (?)";

type Controls = Vec<(String, Rect)>;

/// What can be clicked or used, and where.
fn controls(window: &Window) -> Controls {
    let roles = [
        Role::Button,
        Role::CheckBox,
        Role::RadioButton,
        Role::ComboBox,
        Role::TextInput,
        Role::SpinButton,
    ];
    let all = roles.into_iter().flat_map(|role| {
        let all = window.harness.query_all_by_role(role);
        all.map(|it| {
            let name = it.accesskit_node().label().unwrap_or_default();
            (name, it.rect())
        })
    });
    all.collect()
}

fn texts(window: &Window) -> Controls {
    let all = window.harness.query_all_by_role(Role::Label);
    let all = all.filter_map(|it| {
        let node = it.accesskit_node();
        Some((node.label().or(node.value())?, it.rect()))
    });
    all.collect()
}

/// Four moments with bursts from two cameras, and some of all there is to say about them.
fn photos() -> Fixture {
    let fixture = Fixture::new();
    for n in 0..24_u32 {
        let camera = CAMERAS[n as usize % 2];
        let millis = n / 6 * 20_000 + n % 6 / 2 * 300 + n % 2 * 9_000;
        let exif = Exif::at(millis).model(camera).serial("0815");
        let image = RgbImage::from_pixel(90, 60, Rgb(if n % 2 == 0 { RED } else { BLUE }));
        fixture.write(
            &format!("IMG_{:04}.jpg", 4200 + n),
            jpeg(&image, Some(exif.bytes())),
        );
        let rating = if n % 5 == 0 {
            r#" xmp:Rating="-1""#
        } else {
            ""
        };
        let text = sidecar(&format!("{LIGHTROOM}{rating}"));
        fixture.write(&format!("IMG_{:04}.xmp", 4200 + n), text);
    }
    fixture
}

struct Small {
    window: Window,
    /// Answers which folder the photos go to.
    target: Arc<Mutex<Vec<Chosen>>>,
    before: Controls,
}

impl Small {
    fn new(fixture: &Fixture, scale: f32) -> Self {
        let mut config = fixture.window_config();
        config.library.journal = Some(fixture.config.path().join("file-work.jsonl"));
        config.settings.shows_folders = true;
        config.settings.shows_details = true;
        config.settings.thumbnail_size = 130.0;
        let target = Arc::new(Mutex::new(Vec::new()));
        let asked = Arc::clone(&target);
        config.choose_target = Arc::new(move |_, _, chosen| {
            asked.lock().unwrap().push(chosen);
        });
        config.fetch_release = Arc::new(|answered| {
            answered(Some(br#"{"tag_name": "v900.10.10"}"#.to_vec()));
        });
        let place = fixture.config.path().to_owned();
        config.other_apps.apps_for = Arc::new(move |_| {
            let app = |n| OtherApp {
                path: place.join(format!("Studio {n}.app")),
                name: format!("Studio {n}"),
            };
            (0..30).map(app).collect()
        });
        let mut window = Window::new(config, LEAST_WINDOW, scale);
        window.app().title_bar = TitleBar {
            buttons_end: 79.0,
            ..TitleBar::default()
        };
        window.app().open(fixture.folder.path().to_owned());
        window.until("the photos", |app| {
            let mut all = app.library.photos().iter();
            app.library.progress() == (24, 24) && all.all(|photo| app.library.is_read(photo.id))
        });
        std::thread::sleep(Duration::from_millis(400));
        window.harness.run_ok();
        Self {
            window,
            target,
            before: Vec::new(),
        }
    }

    /// Notes what is there, so that what opens next is known from it.
    fn mark(&mut self) {
        self.window.harness.run_steps(30);
        self.before = controls(&self.window);
        self.before.extend(texts(&self.window));
    }

    #[track_caller]
    fn click_at(&mut self, pos: Pos2, button: PointerButton) {
        self.window.harness.event(Event::PointerMoved(pos));
        self.window.harness.step();
        for pressed in [true, false] {
            self.window.harness.event(Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            });
            self.window.harness.step();
        }
        self.window.harness.run_steps(6);
    }

    #[track_caller]
    fn menu_of(&mut self, cell: &str) {
        let cells = self.window.harness.query_all_by_role(Role::ListBoxOption);
        let mut cells = cells.filter(|it| {
            let label = it.accesskit_node().label();
            label.is_some_and(|label| label.starts_with(cell))
        });
        let at = cells.next().expect("the cell").rect().center();
        drop(cells);
        self.click_at(at, PointerButton::Secondary);
    }

    fn is_new(&self, it: &(String, Rect)) -> bool {
        !self.before.contains(it)
    }

    /// All that has come since `mark` is on screen, each control beside the others. These
    /// are among them.
    #[track_caller]
    fn check(&mut self, what: &str, names: &[&str]) {
        self.window.harness.run_steps(12);
        let screen = Rect::from_min_size(Pos2::ZERO, LEAST_WINDOW);
        let new: Controls = controls(&self.window);
        let new: Controls = new.into_iter().filter(|it| self.is_new(it)).collect();
        for name in names {
            let has = new.iter().any(|(it, _)| it.starts_with(name));
            assert!(has, "{what}: no {name} in {new:?}");
        }
        for (n, (name, place)) in new.iter().enumerate() {
            assert!(screen.contains_rect(*place), "{what}: {name} at {place:?}");
            for (other, there) in &new[n + 1..] {
                let shared = place.intersect(*there);
                let is_over = shared.width() > 0.5 && shared.height() > 0.5;
                assert!(!is_over, "{what}: {name} {place:?}, {other} {there:?}");
            }
        }
        let texts = texts(&self.window);
        for (text, place) in texts.iter().filter(|it| self.is_new(it)) {
            let is_in =
                screen.x_range().contains(place.left()) && screen.x_range().contains(place.right());
            assert!(is_in, "{what}: {text} at {place:?}");
        }
        if what == "shortcuts" {
            // The keys are texts as well. Nothing is written over them.
            let new: Vec<_> = texts.iter().filter(|it| self.is_new(it)).collect();
            assert!(new.len() > 60);
            for (n, (text, place)) in new.iter().enumerate() {
                for (other, there) in &new[n + 1..] {
                    let shared = place.shrink(0.5).intersect(*there);
                    assert!(!shared.is_positive(), "{text} {place:?}, {other} {there:?}");
                }
            }
        }
        self.save(what);
        // The key to read the folder again is not for what is below.
        self.window.press_with(CMD, Key::R);
        let is_reading = self.window.app().library.is_reading_again();
        let news = self.window.harness.query_all_by_label_contains(REFRESHED);
        assert!(!is_reading && news.count() == 0, "{what}: Cmd+R");
    }

    /// With `CULLER_FRAMES=<folder>`, also keeps a picture.
    fn save(&mut self, what: &str) {
        let Some(folder) = std::env::var_os("CULLER_FRAMES").map(PathBuf::from) else {
            return;
        };
        std::thread::sleep(Duration::from_millis(300));
        self.window.harness.run_steps(8);
        fs::create_dir_all(&folder).unwrap();
        let image = self.window.harness.render().unwrap();
        let scale = self.window.harness.ctx.pixels_per_point();
        let name = format!("least-{}-{scale}x.png", what.replace(' ', "-"));
        image.save(folder.join(name)).unwrap();
    }

    fn close(&mut self) {
        self.window.press(Key::Escape);
        self.window.press(Key::Escape);
    }

    fn choose(&mut self, entry: &str) {
        self.window.harness.run_steps(30);
        self.window.harness.get_by_role(Role::ComboBox).click();
        self.window.harness.run();
        self.window.click(entry);
    }
}

#[test]
fn all_that_opens_over_the_photos_fits_the_least_window() {
    let scales = match std::env::var_os("CULLER_FRAMES") {
        Some(_) => vec![1.0, 2.0],
        None => vec![1.0],
    };
    for scale in scales {
        all_that_opens(scale);
    }
}

fn all_that_opens(scale: f32) {
    let fixture = photos();
    let mut small = Small::new(&fixture, scale);

    small.mark();
    small.window.click(SHORTCUTS);
    small.check("shortcuts", &[]);
    small.close();

    small.mark();
    let version = format!("Version {}", env!("CARGO_PKG_VERSION"));
    let version = version.rsplit_once('.').unwrap().0;
    let at = small.window.harness.get_by_label_contains(version).rect();
    small.click_at(at.center(), PointerButton::Primary);
    small.window.click("Check now");
    small.check("version", &["Check for updates", "Check now"]);
    small.close();

    small.window.press_with(CMD, Key::A);
    small.mark();
    small.window.press_with(CMD | Modifiers::SHIFT, Key::R);
    small.window.until("the names", |app| app.has_names());
    small.check(
        "rename",
        &["Cancel", "Rename", "Include", "Camera clocks", "Save"],
    );
    small.close();

    small.mark();
    small.window.press_with(CMD, Key::Backspace);
    small.window.until_text("to the Trash?");
    small.window.until_text("in Lightroom");
    small.check("trash", &["Cancel", "Move to Trash", "Include"]);
    small.close();

    // So many that it asks before it opens them.
    small.mark();
    small.window.click("Options for stacks");
    small.check("stacks", &["Open all stacks"]);
    small.window.click("Open all stacks");
    small.close();
    small.window.press_with(CMD, Key::A);

    small.mark();
    small.menu_of("IMG_4202");
    let menu = [
        "Open in",
        "Rename",
        "Move to…",
        "Move to Trash",
        "Move 5 rejects",
    ];
    small.check("photo menu", &menu);
    small.window.harness.get_by_label("Open in").click();
    small.window.until_text("Studio 4");
    // The list of apps scrolls.
    let list = small
        .window
        .harness
        .get_by_label_contains("Studio 0")
        .rect();
    let other = small.window.harness.get_by_label("Other…").rect();
    let screen = Rect::from_min_size(Pos2::ZERO, LEAST_WINDOW).shrink(2.0);
    assert!(
        screen.contains_rect(list) && screen.contains_rect(other),
        "{other:?}"
    );
    small.save("open in");
    small.window.harness.run_steps(30);
    small
        .window
        .harness
        .get_by_label_contains("Studio 0")
        .click();
    small.window.until_text("Open 24 photos");
    small.check("open many", &["Open", "Cancel"]);
    small.close();

    let row = small
        .window
        .harness
        .get_by_role_and_label(Role::ListBoxOption, "Photos");
    let at = row.rect().center();
    // Which shows the star of the row.
    small.window.harness.event(Event::PointerMoved(at));
    small.mark();
    small.click_at(at, PointerButton::Secondary);
    small.check("folder menu", &["New folder"]);
    fs::create_dir(fixture.path("Best")).unwrap();
    small.window.click("New folder");
    small.window.until_text("Name of the new folder");
    small.window.press_with(CMD, Key::A);
    small.window.harness.event(Event::Text("Best".into()));
    small.window.press(Key::Enter);
    small.window.until_text("There is already something named");
    small.check("new folder", &["Name of the new folder"]);
    small.close();

    small.mark();
    small.menu_of("IMG_4202");
    small.window.click("Move to…");
    small.check("move where", &["Cancel", "Choose the folder"]);
    let other = tempfile::tempdir().unwrap();
    fs::write(other.path().join("IMG_4202.jpg"), "another").unwrap();
    let chosen = small.target.lock().unwrap().remove(0);
    chosen(Some(other.path().to_owned()));
    small.window.until_text("Add a number");
    small.check(
        "move",
        &["Cancel", "Skip 1", "Add a number", "Choose another"],
    );
    small.close();

    small.mark();
    small.choose("Camera clocks…");
    small.check("clocks", &["Apply", "Cancel", "Reset"]);
    small.close();

    let pair = [small.window.id("IMG_4206"), small.window.id("IMG_4213")];
    small.window.app().selection.click(pair[0]);
    small.window.app().selection.toggle(pair[1]);
    small.mark();
    small.choose("Taken at the same moment…");
    let cards = CAMERAS.map(|camera| format!("The {camera} is right"));
    small.check("moment", &["Cancel", "Correct the", &cards[0], &cards[1]]);
    small.window.click(&cards[0]);
    small.check("moment answered", &["Cancel", "Correct the", &cards[0]]);
    small.close();

    // A rating that waits for photos that are being moved.
    let held = fixture.path("IMG_4206.jpg");
    let mover = small.window.app().library.freeze(&[held]);
    small.window.press(Key::Num3);
    let library = &mut small.window.app().library;
    let to = other.path().to_owned();
    let order = Order::Transfer { to, how: How::Move };
    library.prepare_files(&pair, order, OnClash::Skip).unwrap();
    let plan = RefCell::new(None);
    small.window.until("the plan", |app| {
        *plan.borrow_mut() = app.library.take_prepared();
        plan.borrow().is_some()
    });
    let plan = plan.into_inner().unwrap().plan;
    small.window.app().library.run_files(plan);
    let until = Some(Instant::now());
    for (what, quit, buttons) in [
        (
            "quit files",
            Quit::AskFiles { errors: 0, until },
            vec![
                "Stop after this photo",
                "Wait",
                "Do not quit",
                "Quit anyway",
            ],
        ),
        (
            "quit unsaved",
            Quit::AskUnsaved { errors: 0 },
            vec!["Keep waiting", "Do not quit", "Quit anyway"],
        ),
        (
            "quit failed",
            Quit::AskFailed,
            vec!["Do not quit", "Quit anyway"],
        ),
    ] {
        small.mark();
        small.window.app().quit = quit;
        small.check(what, &buttons);
        small.window.app().quit = Quit::No;
        small.window.harness.run_steps(3);
    }
    drop(mover);

    // With none of them open, it is for the folder.
    small.window.press_with(CMD, Key::R);
    small.window.until_text(REFRESHED);
}

/// What the app waits for when it is to close, with nothing left to save.
#[test]
fn the_end_with_photos_on_their_way_fits_the_least_window() {
    let fixture = photos();
    let mut small = Small::new(&fixture, 1.0);
    let held = fixture.path("IMG_4206.jpg");
    let _mover = small.window.app().library.freeze(&[held]);
    small.menu_of("IMG_4206");
    small.window.harness.get_by_label("Open in").click();
    small.window.until_text("Studio 4");
    small.window.harness.run_steps(30);
    let app = small.window.harness.get_by_label_contains("Studio 0");
    app.click();
    small.window.harness.run_steps(30);
    let until = Instant::now() + Duration::from_secs(3600);
    for (what, quit, buttons) in [
        (
            "quit opening",
            Quit::Saving { until, errors: 0 },
            vec!["Do not quit"],
        ),
        (
            "quit opening late",
            Quit::AskUnsaved { errors: 0 },
            vec!["Do not quit", "Quit anyway"],
        ),
    ] {
        small.mark();
        small.window.app().quit = quit;
        small.window.until_text("Opening photos…");
        small.check(what, &buttons);
        small.window.app().quit = Quit::No;
        small.window.harness.run_steps(3);
    }
}

/// Ratings of a run before this one, for a folder that is missing and for the user.
#[test]
fn lists_of_ratings_leave_the_photos_their_room_in_the_least_window() {
    let fixture = photos();
    let gone = tempfile::tempdir().unwrap();
    let ratings = (0..12).map(|number| {
        serde_json::json!({
            "photo": gone.path().join("Gone").join(format!("x{number:02}.jpg")),
            "places": [], "is_copied": false, "size": 9, "modified": 0,
            "before": null, "marks": { "rating": { "stars": 4 }, "label": null },
        })
    });
    let content = serde_json::json!({ "version": 1, "ratings": ratings.collect::<Vec<_>>() });
    let note = fixture.config.path().join("held-ratings.json");
    fs::write(note, content.to_string()).unwrap();
    let lost = (0..12).map(|number| format!("lost{number:02}.jpg: 3 stars. The disk is full.\n"));
    let lost: String = lost.collect();
    fs::write(fixture.config.path().join("unsaved.txt"), lost).unwrap();
    let mut small = Small::new(&fixture, 1.0);
    small
        .window
        .until_text("These ratings were given before the app was cut off.");
    small.window.harness.run_steps(12);
    small.save("lists of ratings");
    let screen = Rect::from_min_size(Pos2::ZERO, LEAST_WINDOW);
    let controls = controls(&small.window);
    let names = ["Forget ratings", "Delete this list", "Copy list"];
    let buttons: Vec<_> = controls
        .iter()
        .filter(|(name, _)| names.contains(&name.as_str()))
        .collect();
    assert_eq!(buttons.len(), 4, "{buttons:?}");
    for (name, place) in &buttons {
        assert!(screen.contains_rect(*place), "{name} at {place:?}");
        for (other, there) in controls.iter().filter(|(_, there)| there != place) {
            let shared = place.intersect(*there);
            assert!(!shared.is_positive(), "{name} {place:?}, {other} {there:?}");
        }
    }
    let highest = buttons.iter().map(|(_, place)| place.top());
    let highest = highest.fold(f32::INFINITY, f32::min);
    let cells = small.window.harness.query_all_by_role(Role::ListBoxOption);
    let photos = cells.filter(|cell| {
        let label = cell.accesskit_node().label();
        label.is_some_and(|label| label.starts_with("IMG_")) && cell.rect().bottom() <= highest
    });
    assert!(photos.count() > 0, "no whole photo is left");
}

/// Gives the window `size`, in points at a zoom of 1, as on the screen.
fn fit(window: &mut Window, size: Vec2) {
    for _ in 0..4 {
        let zoom = window.harness.ctx.zoom_factor();
        window.harness.set_size(size / zoom);
        window.harness.step();
    }
}

/// While a photo of a burst is loading, a key was not used for lack of room.
#[test]
fn all_that_is_said_over_a_photo_fits_the_least_window() {
    for zoom in [1.0, 2.0] {
        let fixture = Fixture::new();
        // With more pixels than its large image.
        let image = RgbImage::from_pixel(6000, 400, Rgb(BLUE));
        for n in 0..3_u32 {
            let exif = Exif::at(n * 200).model(CAMERAS[0]);
            fixture.write(
                &format!("IMG_{:04}.jpg", 4200 + n),
                jpeg(&image, Some(exif.bytes())),
            );
        }
        let gate = Gate::for_full_size();
        let mut config = fixture.window_config();
        config.library.decoder = gate.decoder();
        config.settings.shows_folders = true;
        config.settings.shows_details = true;
        config.settings.shows_burst_number = true;
        config.settings.shows_folder_number = true;
        let size = LEAST_WINDOW * zoom;
        let mut window = Window::new(config, size, 1.0);
        window.app().open(fixture.folder.path().to_owned());
        window.until("the photos", |app| {
            let mut all = app.library.photos().iter();
            app.library.progress() == (3, 3) && all.all(|photo| app.library.is_read(photo.id))
        });
        window.until("the burst", |app| app.selection.visible().len() == 1);
        for _ in 0..10 {
            window.press_with(CMD, Key::Plus);
            fit(&mut window, size);
        }
        assert_eq!(window.harness.ctx.zoom_factor(), zoom);
        window.press(Key::ArrowRight);
        window.press(Key::Space);
        let id = window.app().selection.focused().expect("no photo");
        window.until("the large image", |app| {
            let image = app.library.current_image(id, Size::Large, Look::Edited);
            image.is_some()
        });
        window.press(Key::Z);
        window.until_text("Loading… ");
        fit(&mut window, vec2(LEAST_WINDOW.x, 230.0));
        window.harness.key_press(Key::Num3);
        window.harness.step();
        fit(&mut window, size);
        assert_eq!(window.harness.ctx.zoom_factor(), zoom);

        let screen = Rect::from_min_size(Pos2::ZERO, LEAST_WINDOW);
        let all = texts(&window);
        let counts = ["Photo 1 of 3 in this burst", "Photo 1 of 3"];
        let places = ["Loading… ", "The key was not", counts[0], counts[1]].map(|text| {
            let is_it = |it: &str| it == text || !counts.contains(&text) && it.starts_with(text);
            let place = all.iter().find(|(it, _)| is_it(it));
            let place = place.unwrap_or_else(|| panic!("{zoom}: no {text} in {all:?}"));
            // With the plate under it. The place of a count is that already.
            let margin = match text {
                "Loading… " => vec2(8.0, 4.0),
                "The key was not" => vec2(12.0, 7.0),
                _ => Vec2::ZERO,
            };
            (text, place.1.expand2(margin))
        });
        for (n, (text, place)) in places.iter().enumerate() {
            assert!(screen.contains_rect(*place), "{zoom}: {text} at {place:?}");
            for (other, there) in &places[n + 1..] {
                let shared = place.expand(3.0).intersect(*there);
                assert!(!shared.is_positive(), "{text} {place:?}, {other} {there:?}");
            }
        }
        if let Some(folder) = std::env::var_os("CULLER_FRAMES").map(PathBuf::from) {
            let image = window.harness.render().unwrap();
            let name = format!("least-loading-zoom-{zoom}.png");
            image.save(folder.join(name)).unwrap();
        }
    }
}

/// The longest things that are said when another app writes a sidecar while photos get
/// other names.
#[test]
fn what_a_refused_rename_says_can_be_read_in_the_least_window() {
    let fixture = photos();
    let mut small = Small::new(&fixture, 1.0);
    let (new, old) = ("IMG_4203.xmp", "20260102_120001-0500_IMG_4203.xmp");
    let refused = format!(
        "“IMG_4202.jpg” was not renamed: {new} was just written for the photo that is now \
         20260102_120001-0500_IMG_4203.jpg, which has {old} already; keep the \
         one you want under that name and move the other away, then try again."
    );
    let place = |name: &str| fixture.path(name).display().to_string();
    let left = format!(
        "{} was written after the work was cut off, so nothing of IMG_4203.jpg was changed. It is \
         for the photo that is now IMG_4203.jpg (before: 20260102_120001-0500_IMG_4203.jpg). \
         Move it away, choose Repair, and put it back when that is done, as {old}. If {old} is \
         there by then, keep the one you want. Its files are: {}, {}.",
        place(new),
        place("IMG_4203.jpg"),
        place(old)
    );
    let screen = Rect::from_min_size(Pos2::ZERO, LEAST_WINDOW);
    let place_of = |small: &Small, start: &str| {
        let all = texts(&small.window);
        let found = all.iter().find(|(text, _)| text.starts_with(start));
        found.unwrap_or_else(|| panic!("no {start} in {all:?}")).1
    };
    let buttons = ["Repair", "Show in Finder", "Dismiss", "Copy list"];
    let is_readable = |small: &Small, place: Rect| {
        assert!(screen.contains_rect(place), "{place:?}");
        let all = controls(&small.window).into_iter();
        for (name, there) in all.filter(|(name, _)| buttons.contains(&name.as_str())) {
            assert!(screen.contains_rect(there), "{name} at {there:?}");
            assert!(!place.intersect(there).is_positive(), "{place:?}, {name}");
        }
    };

    let library = &mut small.window.app().library;
    library.pretend_refused(refused.clone(), None);
    small.window.harness.run_steps(12);
    small.save("refused");
    is_readable(&small, place_of(&small, "“IMG_4202.jpg” was not renamed"));
    let cells = small.window.harness.query_all_by_role(Role::ListBoxOption);
    let lowest = place_of(&small, "“IMG_4202.jpg” was not renamed").top();
    let photos = cells.filter(|cell| {
        let label = cell.accesskit_node().label();
        label.is_some_and(|label| label.starts_with("IMG_")) && cell.rect().bottom() <= lowest
    });
    assert!(photos.count() > 0, "no whole photo is left");

    // With work that was cut off. That text scrolls.
    let library = &mut small.window.app().library;
    library.dismiss_errors();
    library.pretend_refused(refused.clone(), Some(vec![left.clone()]));
    small.window.harness.run_steps(12);
    small.save("refused and cut off");
    is_readable(&small, place_of(&small, "“IMG_4202.jpg” was not renamed"));
    let text = place_of(&small, &place(new));
    assert!(
        text.left() >= 0.0 && text.right() <= screen.right(),
        "{text:?}"
    );
    let all = controls(&small.window);
    for name in buttons {
        assert!(all.iter().any(|(it, _)| it == name), "{name}");
    }

    // There, it is only said that there is something to read.
    let library = &mut small.window.app().library;
    library.pretend_refused(String::new(), None);
    library.dismiss_errors();
    small.window.press(Key::ArrowRight);
    small.window.press(Key::F);
    small.window.harness.run_steps(4);
    let library = &mut small.window.app().library;
    library.pretend_refused(refused, Some(vec![left]));
    small.window.harness.run_steps(4);
    small.save("refused in full screen");
    is_readable(
        &small,
        place_of(&small, "1 problem with files. Esc shows more."),
    );
    is_readable(
        &small,
        place_of(&small, "Work on files was cut off. Esc shows"),
    );
    small.window.press(Key::Escape);
    small.window.until_text("was not renamed");
    is_readable(&small, place_of(&small, "“IMG_4202.jpg” was not renamed"));
}
