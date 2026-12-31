//! The menu of a photo, and handing photos to other apps. No real app is started:
//! what the system would do is written down here instead.

#[path = "open_in/moving.rs"]
mod moving;
mod support;
#[path = "support/window.rs"]
mod window;

use std::fs;
use std::sync::Mutex;
use std::sync::atomic::Ordering;

use culler_app::app::Mode;
use culler_app::app::open_in::{App as OtherApp, Done, OtherApps, is_gone};
use culler_app::command::Command;
use culler_app::quit::Quit;
use culler_app::tree::Chosen;
use eframe::egui::accesskit::Role;
use eframe::egui::{
    Event, Key, Modifiers, Options, PointerButton, Pos2, Rect, ViewportCommand, ViewportEvent,
    ViewportId, vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use support::exif::Exif;
use support::*;
use window::{CMD, Window};

const NONE: Modifiers = Modifiers::NONE;
const OPEN_IN: &str = "Open in";
const LOOKING: &str = "Looking for apps…";
const FINDER: &str = "Show in Finder";
const OTHER: &str = "Other…";
const BUTTON: &str = "Open in another app, and more";

/// What was asked of the system.
#[derive(Default)]
struct Asked {
    /// The app, the files, and the ratings that were in their sidecars then.
    opened: Vec<(String, Vec<String>, Vec<Option<Rating>>)>,
    done: Vec<Done>,
    shown: Vec<Vec<String>>,
    chosen: Vec<Chosen>,
    looked_for: Vec<Vec<String>>,
    /// Whether these are gone.
    asked_for: Vec<String>,
}

type Kinds = Vec<(&'static str, Vec<String>)>;

/// A computer with these apps, in the order in which the system names them.
struct Mac {
    fixture: Fixture,
    asked: Arc<Mutex<Asked>>,
    /// For each kind of file, the names of its apps.
    apps: Arc<Mutex<Kinds>>,
    /// While this is locked, no app is found.
    gate: Arc<Mutex<()>>,
    /// While this is locked, the drive of the apps called "Far…" does not answer.
    far: Arc<Mutex<()>>,
    /// The same for that of the photos.
    drive: Arc<Mutex<()>>,
}

fn file_names(files: &[PathBuf]) -> Vec<String> {
    let name = |file: &PathBuf| file.file_name().unwrap().to_str().unwrap().to_owned();
    files.iter().map(name).collect()
}

impl Mac {
    fn new(fixture: Fixture) -> Self {
        let mac = Self {
            fixture,
            asked: Arc::default(),
            apps: Arc::default(),
            gate: Arc::default(),
            far: Arc::default(),
            drive: Arc::default(),
        };
        mac.has("jpg", &["Viewer", "Studio", "Albums", "Darkroom"]);
        mac
    }

    /// The place of an app, which is made there.
    fn app(&self, name: &str) -> PathBuf {
        let path = self.fixture.config.path().join(format!("{name}.app"));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn has(&self, kind: &'static str, names: &[&str]) {
        names.iter().for_each(|name| drop(self.app(name)));
        let names = names.iter().map(|&name| name.to_owned()).collect();
        self.apps.lock().unwrap().push((kind, names));
    }

    fn config(&self) -> culler_app::app::Config {
        let mut config = self.fixture.window_config();
        let place = self.fixture.config.path().to_owned();
        let (apps, gate) = (Arc::clone(&self.apps), Arc::clone(&self.gate));
        let (far, drive) = (Arc::clone(&self.far), Arc::clone(&self.drive));
        let [looked, opened, shown, chosen, asked] = [(); 5].map(|()| Arc::clone(&self.asked));
        config.other_apps = OtherApps {
            apps_for: Arc::new(move |files| {
                looked.lock().unwrap().looked_for.push(file_names(files));
                drop(gate.lock().unwrap());
                let kind = files[0].extension().unwrap().to_str().unwrap();
                let apps = apps.lock().unwrap();
                let names = apps.iter().rev().find(|(other, _)| *other == kind);
                let app = |name: &String| OtherApp {
                    path: place.join(format!("{name}.app")),
                    name: name.clone(),
                };
                names.map_or(Vec::new(), |(_, names)| names.iter().map(app).collect())
            }),
            open: Arc::new(move |app, files, may_ask, done| {
                if !may_ask() {
                    return;
                }
                let app = app.file_stem().unwrap().to_str().unwrap().to_owned();
                let ratings = files
                    .iter()
                    .map(|file| rating_in(&file.with_extension("xmp")));
                let ratings = ratings.collect();
                let mut asked = opened.lock().unwrap();
                asked.opened.push((app, file_names(files), ratings));
                asked.done.push(done);
            }),
            show: Arc::new(move |files, may_ask| {
                if may_ask() {
                    shown.lock().unwrap().shown.push(file_names(files));
                }
            }),
            choose: Arc::new(move |done| chosen.lock().unwrap().chosen.push(done)),
            is_gone: Arc::new(move |file| {
                let name = file.file_name().unwrap().to_str().unwrap().to_owned();
                asked.lock().unwrap().asked_for.push(name.clone());
                if name.starts_with("Far") {
                    drop(far.lock().unwrap());
                } else if !name.ends_with(".app") {
                    drop(drive.lock().unwrap());
                }
                is_gone(file)
            }),
        };
        config
    }

    fn window(&self, count: usize) -> Window {
        self.sized(count, 1200.0, 800.0, 1.0)
    }

    fn sized(&self, count: usize, width: f32, height: f32, scale: f32) -> Window {
        let mut window = Window::new(self.config(), vec2(width, height), scale);
        window.app().open(self.fixture.folder.path().to_owned());
        window.until("the photos", |app| app.library.progress() == (count, count));
        window.harness.run_steps(4);
        window
    }

    /// What was opened, without the ratings.
    fn opened(&self) -> Vec<(String, Vec<String>)> {
        let asked = self.asked.lock().unwrap();
        let opened = asked.opened.iter();
        opened
            .map(|(app, files, _)| (app.clone(), files.clone()))
            .collect()
    }

    #[track_caller]
    fn until_opened(&self, window: &mut Window, count: usize) {
        window.until("the photos to be handed over", |_| {
            self.asked.lock().unwrap().opened.len() == count
        });
    }

    /// What was shown in the Finder last.
    #[track_caller]
    fn take_shown(&self, window: &mut Window) -> Vec<String> {
        window.until("the Finder", |_| {
            !self.asked.lock().unwrap().shown.is_empty()
        });
        self.asked.lock().unwrap().shown.pop().unwrap()
    }
}

fn five() -> Mac {
    Mac::new(Fixture::with(&[
        "a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg",
    ]))
}

fn select(window: &mut Window, names: &[&str]) {
    let ids: Vec<_> = names.iter().map(|name| window.id(name)).collect();
    window.app().selection.clear();
    for id in ids {
        window.app().selection.toggle(id);
    }
    window.harness.run_steps(2);
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_all_by_label_contains(text).count() > 0
}

/// Opens the menu of a photo in the grid, and in it the list of apps.
#[track_caller]
fn open_list(window: &mut Window, photo: &str) {
    open_menu(window, photo);
    show_list(window);
}

#[track_caller]
fn open_menu(window: &mut Window, photo: &str) {
    let at = middle_of(window, photo);
    window.harness.run_steps(30);
    click_at(window, at, PointerButton::Secondary);
}

/// Its cell also says how it is rated.
#[track_caller]
fn middle_of(window: &Window, photo: &str) -> Pos2 {
    let mut cells = window.harness.get_all_by_role(Role::ListBoxOption);
    let is_it = |cell: &egui_kittest::Node| {
        let label = cell.accesskit_node().label();
        label.is_some_and(|label| label.starts_with(&format!("{photo}.")))
    };
    cells.find(is_it).expect("the cell").rect().center()
}

#[track_caller]
fn show_list(window: &mut Window) {
    window.harness.get_by_label(OPEN_IN).click();
    window.harness.run_steps(3);
    let start = Instant::now();
    while has(window, LOOKING) {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    window.harness.run_steps(2);
}

fn top(window: &Window, label: &str) -> f32 {
    window.harness.get_by_label(label).rect().top()
}

fn half(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: NONE,
    }
}

fn click_at(window: &mut Window, pos: Pos2, button: PointerButton) {
    window.harness.hover_at(pos);
    window.harness.run_steps(2);
    for pressed in [true, false] {
        window.harness.event(half(pos, button, pressed));
        window.harness.step();
    }
    window.harness.run_steps(2);
}

fn double_click(window: &mut Window, at: Pos2) {
    window.harness.hover_at(at);
    window.harness.run_steps(2);
    for _ in 0..2 {
        for pressed in [true, false] {
            let event = half(at, PointerButton::Primary, pressed);
            window.harness.input_mut().events.push(event);
        }
        window.harness.run_steps(2);
    }
    window.harness.run_steps(4);
}

/// Keys that would do something to a photo, in the next frame.
fn press_all(window: &mut Window) {
    for key in [Key::Num3, Key::X, Key::Num6, Key::ArrowRight] {
        for pressed in [true, false] {
            window.harness.input_mut().events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: NONE,
            });
        }
    }
}

#[track_caller]
fn assert_nothing_marked(window: &mut Window) {
    let photos = window.app().library.photos().iter();
    let mut marks = photos.map(|photo| (photo.xmp.rating, photo.xmp.label.clone()));
    assert!(marks.all(|mark| mark == (None, None)));
}

fn opened(app: &str, files: &[&str]) -> (String, Vec<String>) {
    let files = files.iter().map(|&file| file.to_owned()).collect();
    (app.to_owned(), files)
}

// What it lists

#[test]
fn the_default_app_comes_first_then_those_used_last_then_the_others() {
    let mac = five();
    let mut config = mac.config();
    config.settings.recent_apps = vec![mac.app("Elsewhere"), mac.app("Studio")];
    let mut window = mac.fixture.window_with(config);
    window.until("the photos", |app| app.library.progress() == (5, 5));
    select(&mut window, &["a"]);
    open_list(&mut window, "a");
    let order = [
        "Viewer (default)",
        "Elsewhere",
        "Studio",
        "Albums",
        "Darkroom",
        OTHER,
    ];
    let tops = order.map(|label| top(&window, label));
    assert!(tops.is_sorted_by(|a, b| a < b), "{tops:?}");
    let order = [
        OPEN_IN,
        FINDER,
        "Compare C",
        "Copy name Shift+Cmd+C",
        "Rename… Shift+Cmd+R",
    ];
    let tops = order.map(|label| top(&window, label));
    assert!(tops.is_sorted_by(|a, b| a < b), "{tops:?}");
}

#[test]
fn photos_of_two_kinds_have_the_apps_that_open_both() {
    let mac = five();
    mac.fixture.write("f.cr3", b"raw");
    mac.has("cr3", &["Darkroom", "Studio", "Raw"]);
    let mut window = mac.window(6);
    select(&mut window, &["a", "f"]);
    open_list(&mut window, "a");
    for (name, is_there) in [
        ("Studio", true),
        ("Darkroom", true),
        ("Raw", false),
        ("Albums", false),
    ] {
        assert_eq!(has(&window, name), is_there, "{name}");
    }
    assert!(
        !has(&window, "(default)"),
        "the default app does not open both"
    );
    // One question for each kind, about one photo.
    let mut looked_for = mac.asked.lock().unwrap().looked_for.clone();
    looked_for.sort();
    assert_eq!(looked_for, [["a.jpg"], ["f.cr3"]]);
}

#[test]
fn nothing_moves_when_the_apps_are_found() {
    let mac = five();
    let gate = Arc::clone(&mac.gate);
    let closed = gate.lock().unwrap();
    let mut window = mac.window(5);
    window.right_click("a.jpg");
    window.harness.get_by_label(OPEN_IN).click();
    window.harness.run_steps(4);
    assert!(has(&window, LOOKING));
    let before = [OTHER, OPEN_IN, FINDER].map(|label| window.harness.get_by_label(label).rect());
    drop(closed);
    window.until_text("Viewer");
    window.harness.run_steps(3);
    let after = [OTHER, OPEN_IN, FINDER].map(|label| window.harness.get_by_label(label).rect());
    assert_eq!(after, before);
    // They are known from then on.
    window.press(Key::Escape);
    let _closed = gate.lock().unwrap();
    window.right_click("b.jpg");
    window.harness.get_by_label(OPEN_IN).click();
    window.harness.run_steps(4);
    assert!(has(&window, "Viewer (default)") && !has(&window, LOOKING));
}

#[test]
fn without_any_app_there_is_still_a_way() {
    let mac = five();
    mac.has("jpg", &[]);
    let mut window = mac.window(5);
    open_list(&mut window, "a");
    assert!(has(&window, "No app was found"));
    window.harness.get_by_label(OTHER);
}

#[test]
fn a_long_list_fits_the_smallest_window() {
    let mac = five();
    let names: Vec<_> = (10..50).map(|number| format!("App {number}")).collect();
    mac.has("jpg", &names.iter().map(String::as_str).collect::<Vec<_>>());
    let mut window = mac.sized(5, 900.0, 600.0, 1.0);
    window.harness.run_steps(30);
    // Near the lower right corner.
    let cell = window.cell("a.jpg").rect();
    click_at(
        &mut window,
        pos_in(cell, 0.95, 0.9),
        PointerButton::Secondary,
    );
    show_list(&mut window);
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 600.0));
    for label in [
        OPEN_IN,
        FINDER,
        "Taken at the same moment…",
        "App 10 (default)",
        OTHER,
    ] {
        let rect = window.harness.get_by_label(label).rect();
        assert!(screen.contains_rect(rect), "{label} {rect:?}");
    }
    // The rest of the list is reached by scrolling.
    let at = window
        .harness
        .get_by_label("App 10 (default)")
        .rect()
        .center();
    window.harness.hover_at(at);
    let other = top(&window, OTHER);
    for _ in 0..40 {
        window.harness.event(Event::MouseWheel {
            unit: eframe::egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -60.0),
            phase: eframe::egui::TouchPhase::Move,
            source: eframe::egui::MouseWheelSource::Wheel,
            modifiers: NONE,
        });
        window.harness.step();
    }
    window.harness.run_steps(10);
    let last = window.harness.get_by_label("App 49").rect();
    assert!(last.bottom() <= other && last.top() > 0.0, "{last:?}");
    assert_eq!(top(&window, OTHER), other);
    window.harness.get_by_label("App 49").click();
    mac.until_opened(&mut window, 1);
    assert_eq!(mac.opened(), [opened("App 49", &["a.jpg"])]);
}

fn pos_in(rect: Rect, x: f32, y: f32) -> Pos2 {
    rect.min + vec2(rect.width() * x, rect.height() * y)
}

// Which photos

#[test]
fn it_is_about_the_selection_or_about_another_photo_alone() {
    let mac = five();
    let mut window = mac.window(5);
    select(&mut window, &["a", "b", "c"]);
    open_list(&mut window, "b");
    assert!(has(&window, "3 photos"));
    window.harness.get_by_label("Studio").click();
    mac.until_opened(&mut window, 1);
    // All in one request.
    assert_eq!(
        mac.opened(),
        [opened("Studio", &["a.jpg", "b.jpg", "c.jpg"])]
    );
    let focus = window.app().selection.focused();
    open_list(&mut window, "e");
    window.harness.get_by_label("Viewer (default)").click();
    mac.until_opened(&mut window, 2);
    assert_eq!(mac.opened()[1], opened("Viewer", &["e.jpg"]));
    assert_eq!(window.selected(), ["a", "b", "c"]);
    assert_eq!(window.app().selection.focused(), focus);
    assert_nothing_marked(&mut window);
}

#[test]
fn of_a_pair_the_raw_is_handed_over() {
    let mac = five();
    mac.fixture.write("a.cr3", b"raw");
    mac.has("cr3", &["Raw"]);
    let mut window = mac.window(5);
    let id = window.id("a");
    window.app().selection.click(id);
    window.harness.run_steps(2);
    window.press(Key::Space);
    window.click(BUTTON);
    show_list(&mut window);
    window.harness.get_by_label("Raw (default)").click();
    mac.until_opened(&mut window, 1);
    assert_eq!(mac.opened(), [opened("Raw", &["a.cr3"])]);
}

fn burst() -> Mac {
    let fixture = Fixture::new();
    for (name, millis) in [("a", 0), ("b", 200), ("c", 400), ("d", 20_000)] {
        let image = RgbImage::from_pixel(60, 40, Rgb(RED));
        let exif = Exif::at(millis).model("Camera 7");
        fixture.write(&format!("{name}.jpg"), jpeg(&image, Some(exif.bytes())));
    }
    Mac::new(fixture)
}

#[test]
fn a_closed_stack_hands_over_the_photo_it_shows() {
    let mac = burst();
    let mut window = mac.window(4);
    window.until("the stack", |app| app.selection.visible().len() == 2);
    window.press_with(CMD, Key::A);
    open_menu(&mut window, "d");
    assert!(has(&window, "2 photos, not the 2 hidden in their stacks"));
    show_list(&mut window);
    window.harness.get_by_label("Studio").click();
    mac.until_opened(&mut window, 1);
    assert_eq!(mac.opened(), [opened("Studio", &["a.jpg", "d.jpg"])]);
    // Open, with two of its photos selected.
    select(&mut window, &["a"]);
    window.press(Key::G);
    select(&mut window, &["b", "c"]);
    open_menu(&mut window, "c");
    window.harness.get_by_label("2 photos");
    window.harness.get_by_label(FINDER).click();
    assert_eq!(mac.take_shown(&mut window), ["b.jpg", "c.jpg"]);
}

#[test]
fn it_works_in_the_loupe_in_full_screen_and_in_compare() {
    let mac = five();
    let mut window = mac.window(5);
    let middle = Pos2::new(560.0, 450.0);
    let shown = |window: &mut Window, expected: &[&str]| {
        window.harness.run_steps(30);
        click_at(window, middle, PointerButton::Secondary);
        window.harness.get_by_label(FINDER).click();
        window.harness.run_steps(3);
        assert_eq!(mac.take_shown(window), expected);
    };
    select(&mut window, &["b"]);
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    shown(&mut window, &["b.jpg"]);
    assert!(window.app().loupe_view().unwrap().is_fit());
    window.press(Key::F);
    shown(&mut window, &["b.jpg"]);
    assert!(window.app().is_full_screen());
    window.press(Key::Escape);
    window.press(Key::Escape);
    select(&mut window, &["b", "c", "d"]);
    window.press(Key::C);
    let all = ["b.jpg", "c.jpg", "d.jpg"];
    shown(&mut window, &all);
    assert_eq!(window.app().mode, Mode::Compare);
    window.click(BUTTON);
    window.click(FINDER);
    assert_eq!(mac.take_shown(&mut window), all);
    window.press(Key::F);
    shown(&mut window, &["d.jpg"]);
    // The way back from there, by the same menu.
    click_at(&mut window, middle, PointerButton::Secondary);
    window.click("Back to comparing C");
    assert_eq!(window.app().mode, Mode::Compare);
    assert_eq!(window.app().compared().len(), 3);
    click_at(&mut window, middle, PointerButton::Secondary);
    window.click("Stop comparing C");
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(window.selected(), ["b", "c", "d"]);
}

#[test]
fn full_screen_has_a_button_too() {
    let mac = five();
    let mut window = mac.window(5);
    select(&mut window, &["b"]);
    window.press(Key::F);
    window.harness.hover_at(Pos2::new(600.0, 2.0));
    window.harness.run_steps(3);
    window.harness.get_by_label(BUTTON).click();
    window.harness.run_steps(3);
    window.harness.get_by_label(FINDER).click();
    assert_eq!(mac.take_shown(&mut window), ["b.jpg"]);
}

#[test]
fn a_photo_that_went_while_the_menu_was_open_is_left_out() {
    let mac = five();
    let mut window = mac.window(5);
    select(&mut window, &["a", "b", "c", "d"]);
    open_list(&mut window, "a");
    fs::remove_file(mac.fixture.path("b.jpg")).unwrap();
    window.app().library.refocused();
    window.until("the deletion", |app| app.library.photos().len() == 4);
    window.harness.run_steps(2);
    assert!(has(&window, "3 photos"));
    // This one goes without anybody noticing.
    fs::remove_file(mac.fixture.path("c.jpg")).unwrap();
    window.harness.get_by_label("Studio").click();
    mac.until_opened(&mut window, 1);
    assert_eq!(mac.opened(), [opened("Studio", &["a.jpg", "d.jpg"])]);
}

// Handing them over

#[test]
fn more_than_twenty_are_opened_only_after_a_question() {
    let names: Vec<_> = (10..35).map(|number| format!("p{number}.jpg")).collect();
    let fixture = Fixture::with(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let mac = Mac::new(fixture);
    let mut window = mac.window(25);
    let choose = |window: &mut Window| {
        open_list(window, "p10");
        window.harness.get_by_label("Studio").click();
        window.harness.run_steps(3);
    };
    window.press_with(CMD, Key::A);
    const QUESTION: &str = "Open 25 photos in Studio?";
    choose(&mut window);
    window.harness.get_by_label(QUESTION);
    for _ in 0..3 {
        press_all(&mut window);
        window.harness.step();
    }
    window.press(Key::Escape);
    assert!(!has(&window, QUESTION));
    choose(&mut window);
    window.click("Cancel");
    window.harness.run_steps(20);
    assert_eq!(mac.opened(), []);
    assert!(window.app().settings.recent_apps.is_empty());
    choose(&mut window);
    window.click("Open");
    mac.until_opened(&mut window, 1);
    assert_eq!(mac.opened(), [("Studio".to_owned(), names.clone())]);
    assert_nothing_marked(&mut window);
    // Twenty are not many.
    let names: Vec<_> = names.iter().map(|name| &name[..3]).collect();
    select(&mut window, &names[..20]);
    choose(&mut window);
    mac.until_opened(&mut window, 2);
}

#[test]
fn the_other_app_finds_the_last_rating_on_disk() {
    let mac = five();
    // A rating is saved only once the photo has been read.
    let slow = Gate::new();
    let mut config = mac.config();
    config.library.decoder = slow.decoder();
    let mut window = mac.fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 5);
    select(&mut window, &["a", "b"]);
    open_list(&mut window, "a");
    window.app().run(Command::Rate(4));
    window.harness.get_by_label("Studio").click();
    let start = Instant::now();
    window.harness.run_steps(6);
    assert_eq!(mac.opened(), []);
    slow.open();
    mac.until_opened(&mut window, 1);
    let asked = mac.asked.lock().unwrap();
    // On a very busy computer, it may have been too late for that.
    if start.elapsed() < Duration::from_secs(2) {
        assert_eq!(asked.opened[0].2, [Some(Rating::Stars(4)); 2]);
    }
}

#[test]
fn ratings_that_take_too_long_do_not_hold_the_photos_back() {
    let mac = five();
    let slow = Gate::new();
    let mut config = mac.config();
    config.library.decoder = slow.decoder();
    let mut window = mac.fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 5);
    window.press(Key::ArrowRight);
    window.press(Key::Num4);
    assert_eq!(window.app().library.pending_saves(), 1);
    open_list(&mut window, "a");
    window.harness.get_by_label("Studio").click();
    let start = Instant::now();
    window.harness.run_steps(3);
    assert!(start.elapsed() < Duration::from_secs(1), "nothing waits");
    assert_eq!(mac.opened(), []);
    // Another photo is not held back by that one.
    open_list(&mut window, "b");
    window.harness.get_by_label("Albums").click();
    mac.until_opened(&mut window, 1);
    assert_eq!(mac.opened(), [opened("Albums", &["b.jpg"])]);
    mac.until_opened(&mut window, 2);
    assert!(start.elapsed() >= Duration::from_secs(2));
    assert_eq!(mac.opened()[1], opened("Studio", &["a.jpg"]));
    window.harness.run_steps(2);
    assert!(has(&window, "still being saved"));
    slow.open();
}

#[test]
fn what_goes_wrong_is_said_whenever_that_is() {
    let mac = five();
    let mut window = mac.window(5);
    open_list(&mut window, "a");
    window.harness.get_by_label("Studio").click();
    mac.until_opened(&mut window, 1);
    // The system has not answered. All goes on.
    window.harness.run_steps(20);
    open_list(&mut window, "b");
    window.harness.get_by_label("Albums").click();
    mac.until_opened(&mut window, 2);
    let done: Vec<_> = std::mem::take(&mut mac.asked.lock().unwrap().done);
    done[1](None);
    done[0](Some("It is damaged.".into()));
    window.until_text("Studio could not open the photo. It is damaged.");
    assert_eq!(window.app().settings.recent_apps.len(), 2);
}

// The apps used last

#[test]
fn the_apps_used_last_are_remembered_the_newest_first() {
    let mac = five();
    mac.has("jpg", &["A", "B", "C", "D", "E", "F"]);
    let mut window = mac.window(5);
    for (index, name) in ["A", "B", "C", "D", "E", "F", "D"].into_iter().enumerate() {
        open_list(&mut window, "a");
        let label = if name == "A" { "A (default)" } else { name };
        window.harness.get_by_label(label).click();
        mac.until_opened(&mut window, index + 1);
    }
    let recent = file_names(&window.app().settings.recent_apps);
    assert_eq!(recent, ["D.app", "F.app", "E.app", "C.app", "B.app"]);
}

#[test]
fn an_app_that_is_gone_is_forgotten() {
    let mac = five();
    let mut config = mac.config();
    let (gone, there) = (mac.app("Gone"), mac.app("Elsewhere"));
    config.settings.recent_apps = vec![gone.clone(), there.clone(), mac.app("Studio")];
    fs::remove_dir(&gone).unwrap();
    let mut window = mac.fixture.window_with(config);
    window.until("the photos", |app| app.library.progress() == (5, 5));
    open_list(&mut window, "a");
    window.until("it to be forgotten", |app| {
        app.settings.recent_apps.len() == 2
    });
    window.harness.run_steps(2);
    assert!(!has(&window, "Gone"));
    // This one goes later, and the system says so.
    window.harness.get_by_label("Elsewhere").click();
    mac.until_opened(&mut window, 1);
    fs::remove_dir(&there).unwrap();
    let done = mac.asked.lock().unwrap().done.pop().unwrap();
    done(Some("“Elsewhere.app” is no longer there.".into()));
    window.until("it to be forgotten", |app| {
        app.settings.recent_apps.len() == 1
    });
    window.until_text("no longer there");
}

#[test]
fn another_app_can_be_chosen() {
    let mac = five();
    let mut window = mac.window(5);
    let choose = |window: &mut Window, app: Option<PathBuf>| {
        open_list(window, "c");
        window.harness.get_by_label(OTHER).click();
        window.harness.run_steps(3);
        let chosen = mac.asked.lock().unwrap().chosen.pop().unwrap();
        chosen(app);
        window.harness.run_steps(3);
    };
    choose(&mut window, None);
    window.harness.run_steps(10);
    assert_eq!(mac.opened(), []);
    let app = mac.app("Elsewhere");
    choose(&mut window, Some(app.clone()));
    mac.until_opened(&mut window, 1);
    assert_eq!(mac.opened(), [opened("Elsewhere", &["c.jpg"])]);
    assert_eq!(window.app().settings.recent_apps, [app]);
}

// Nothing else happens

#[test]
fn no_key_acts_while_it_is_open_or_when_it_closes() {
    let mac = five();
    let mut window = mac.window(5);
    select(&mut window, &["b"]);
    let focus = window.app().selection.focused();
    for closing in ["Escape", "an entry", "an app", "beside it"] {
        window.harness.run_steps(30);
        let cell = window.cell("a.jpg").rect();
        click_at(&mut window, cell.center(), PointerButton::Secondary);
        for _ in 0..3 {
            press_all(&mut window);
            window.harness.step();
        }
        show_list(&mut window);
        for _ in 0..3 {
            press_all(&mut window);
            window.harness.step();
        }
        // The arrow keys were for the menu, and may have closed the list.
        if closing == "an app" && !has(&window, "Studio") {
            show_list(&mut window);
        }
        let at = match closing {
            "an entry" => window.harness.get_by_label(FINDER).rect().center(),
            "an app" => window.harness.get_by_label("Studio").rect().center(),
            _ => window.cell("e.jpg").rect().center(),
        };
        press_all(&mut window);
        if closing == "Escape" {
            window.harness.input_mut().events.push(Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: NONE,
            });
            window.harness.step();
        } else {
            window.harness.hover_at(at);
            window.harness.step();
            for pressed in [true, false] {
                let event = half(at, PointerButton::Primary, pressed);
                window.harness.input_mut().events.push(event);
            }
            press_all(&mut window);
            window.harness.step();
        }
        window.harness.run_steps(3);
        assert!(!has(&window, FINDER), "{closing}");
        assert_nothing_marked(&mut window);
        assert_eq!(window.selected(), ["b"], "{closing}");
        assert_eq!(window.app().selection.focused(), focus, "{closing}");
    }
    window.press(Key::Num3);
    assert_eq!(window.rating("b"), Some(Rating::Stars(3)));
}

#[test]
fn a_double_click_on_an_entry_reaches_no_photo() {
    let mac = five();
    let mut window = mac.window(5);
    let slowly = |options: &mut Options| options.input_options.max_double_click_delay = 1.0;
    window.harness.ctx.options_mut(slowly);
    select(&mut window, &["b", "c"]);
    for in_list in [false, true] {
        window.harness.run_steps(80);
        let cell = window.cell("a.jpg").rect();
        click_at(
            &mut window,
            pos_in(cell, 0.1, 0.2),
            PointerButton::Secondary,
        );
        if in_list {
            show_list(&mut window);
        }
        window.harness.run_steps(80);
        let label = if in_list { "Studio" } else { FINDER };
        let at = window.harness.get_by_label(label).rect().center();
        double_click(&mut window, at);
        assert_eq!(window.app().mode, Mode::Grid);
        assert_eq!(window.selected(), ["b", "c"], "{label}");
    }
}

// What is said

const CLOSE: &str = "Close this message";

/// Opens a photo in an app that cannot, and says why.
fn fail(mac: &Mac, window: &mut Window, (photo, app): (&str, &str), why: &str) {
    let count = mac.opened().len();
    open_list(window, photo);
    window.harness.get_by_label(app).click();
    mac.until_opened(window, count + 1);
    let done = mac.asked.lock().unwrap().done.pop().unwrap();
    done(Some(why.into()));
    window.until_text(why);
}

#[test]
fn an_error_stays_until_it_is_closed() {
    let mac = five();
    fs::create_dir(mac.fixture.path("other")).unwrap();
    let mut window = mac.window(5);
    fail(&mac, &mut window, ("a", "Studio"), "It is damaged.");
    // Nor does the next one take its place.
    fail(&mac, &mut window, ("a", "Albums"), "It is too large.");
    select(&mut window, &["b"]);
    window.press(Key::Num3);
    window.press_with(CMD, Key::Z);
    window.app().open(mac.fixture.path("other"));
    window.harness.run_steps(5);
    for text in ["Studio could not", "Albums could not"] {
        assert!(has(&window, text), "{text}");
    }
    let first = |window: &Window| {
        let mut buttons = window.harness.get_all_by_label(CLOSE);
        buttons.next().unwrap().rect().center()
    };
    for left in ["Albums could not", ""] {
        window.harness.run_steps(80);
        let at = first(&window);
        click_at(&mut window, at, PointerButton::Primary);
        assert!(!has(&window, "Studio could not"));
        assert_eq!(has(&window, "Albums could not"), !left.is_empty());
    }
}

#[test]
fn the_click_that_closes_an_error_reaches_no_photo() {
    let mac = five();
    let mut window = mac.window(5);
    let slowly = |options: &mut Options| options.input_options.max_double_click_delay = 1.0;
    window.harness.ctx.options_mut(slowly);
    for full_screen in [false, true] {
        fail(&mac, &mut window, ("a", "Studio"), "It is damaged.");
        select(&mut window, &["b"]);
        if full_screen {
            window.press(Key::F);
            assert!(has(&window, "It is damaged."));
        }
        window.harness.run_steps(80);
        let at = window.harness.get_by_label(CLOSE).rect().center();
        double_click(&mut window, at);
        assert!(!has(&window, "It is damaged."));
        assert_eq!(window.app().is_full_screen(), full_screen);
        assert_eq!(window.selected(), ["b"]);
        if full_screen {
            // What a click on so small a photo leads to.
            assert!(!has(&window, "Already shown"));
        }
    }
}

#[test]
fn it_is_said_how_many_photos_were_left_out() {
    let mac = five();
    let mut window = mac.window(5);
    select(&mut window, &["a", "b", "c", "d"]);
    open_list(&mut window, "a");
    fs::remove_file(mac.fixture.path("b.jpg")).unwrap();
    window.harness.get_by_label("Studio").click();
    mac.until_opened(&mut window, 1);
    window.until_text("1 photo was left out because it is no longer there.");
    window.click(CLOSE);
    let mut window = mac.window(4);
    select(&mut window, &["a", "c", "d", "e"]);
    open_menu(&mut window, "a");
    for name in ["c.jpg", "d.jpg"] {
        fs::remove_file(mac.fixture.path(name)).unwrap();
    }
    window.harness.get_by_label(FINDER).click();
    assert_eq!(mac.take_shown(&mut window), ["a.jpg", "e.jpg"]);
    window.until_text("2 photos were left out because they are no longer there.");
    // Of these, none is left.
    let mut window = mac.window(2);
    open_menu(&mut window, "e");
    fs::remove_file(mac.fixture.path("e.jpg")).unwrap();
    window.harness.get_by_label(FINDER).click();
    window.until_text("The photo is no longer there.");
    assert!(mac.asked.lock().unwrap().shown.is_empty());
}

#[test]
fn an_app_on_a_drive_that_does_not_answer_holds_nothing_up() {
    let mac = five();
    let mut config = mac.config();
    config.settings.recent_apps = vec![mac.app("Far"), mac.app("Studio")];
    let mut window = mac.fixture.window_with(config);
    window.until("the photos", |app| app.library.progress() == (5, 5));
    let far = Arc::clone(&mac.far);
    let _silent = far.lock().unwrap();
    for _ in 0..3 {
        open_list(&mut window, "a");
        for name in ["Viewer (default)", "Far", "Studio", "Albums"] {
            window.harness.get_by_label(name);
        }
        window.press(Key::Escape);
    }
    // It is not asked again while it has not answered.
    let asked = mac.asked.lock().unwrap().asked_for.clone();
    assert_eq!(asked.iter().filter(|name| *name == "Far.app").count(), 1);
}

/// Whether the menu that is open names the keys for comparing, copying names and
/// renaming.
#[track_caller]
fn assert_keys(window: &Window, place: &str, [compare, copy, rename]: [bool; 3]) {
    let keys = [
        ("ompar", " C", compare),
        ("Copy", " Shift+Cmd+C", copy),
        ("Rename", " Shift+Cmd+R", rename),
    ];
    for (entry, keys, expected) in keys {
        let entries = window.harness.query_all_by_label_contains(entry);
        let labels = entries.filter_map(|node| node.accesskit_node().label());
        let labels: Vec<_> = labels.collect();
        assert!(!labels.is_empty(), "{place}: {entry}");
        let is_named = labels.iter().any(|label| label.ends_with(keys));
        assert_eq!(is_named, expected, "{place}: {labels:?}");
    }
}

#[test]
fn a_key_is_named_only_if_it_acts_on_the_same_photos() {
    let mac = five();
    let mut window = mac.window(5);
    let middle = Pos2::new(560.0, 450.0);
    let open_here = |window: &mut Window| {
        window.harness.run_steps(30);
        click_at(window, middle, PointerButton::Secondary);
    };
    open_menu(&mut window, "a");
    assert_keys(&window, "the grid, nothing selected", [false; 3]);
    window.press(Key::Escape);
    select(&mut window, &["b", "c", "d"]);
    open_menu(&mut window, "c");
    assert_keys(&window, "the grid, on the selection", [true; 3]);
    window.press(Key::Escape);
    open_menu(&mut window, "a");
    assert_keys(&window, "the grid, beside the selection", [false; 3]);
    window.press(Key::Escape);
    // There, C is for the selection, and the others are for the photo shown.
    window.press(Key::Space);
    assert_eq!(window.app().mode, Mode::Loupe);
    open_here(&mut window);
    assert_keys(&window, "the loupe, of three", [false, true, true]);
    window.press(Key::Escape);
    window.press(Key::F);
    open_here(&mut window);
    assert_keys(&window, "full screen, of three", [false, true, true]);
    window.press(Key::Escape);
    window.press(Key::Escape);
    window.press(Key::Escape);
    assert_eq!(window.app().mode, Mode::Grid);
    window.press(Key::C);
    open_here(&mut window);
    assert_keys(&window, "compare", [true; 3]);
    window.press(Key::Escape);
    window.press(Key::F);
    open_here(&mut window);
    // C leads back to all of them, and so does its entry.
    assert_keys(&window, "full screen from compare", [true, false, false]);
    window.press(Key::Escape);
    window.press(Key::Escape);
    window.press(Key::Escape);
    select(&mut window, &["b"]);
    window.press(Key::Space);
    open_here(&mut window);
    assert_keys(&window, "the loupe, of one", [true; 3]);
}

#[test]
fn no_key_counts_in_the_frame_in_which_the_question_comes() {
    let names: Vec<_> = (10..35).map(|number| format!("p{number}.jpg")).collect();
    let fixture = Fixture::with(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let mac = Mac::new(fixture);
    let mut window = mac.window(25);
    window.press_with(CMD, Key::A);
    open_list(&mut window, "p10");
    window.harness.get_by_label(OTHER).click();
    window.harness.run_steps(5);
    let focus = window.app().selection.focused();
    let chosen = mac.asked.lock().unwrap().chosen.pop().unwrap();
    chosen(Some(mac.app("Elsewhere")));
    press_all(&mut window);
    for event in [Event::Text("?".into()), escape()] {
        window.harness.input_mut().events.push(event);
    }
    window.harness.step();
    window.harness.run_steps(3);
    window.harness.get_by_label("Open 25 photos in Elsewhere?");
    assert_nothing_marked(&mut window);
    assert_eq!(window.app().selection.focused(), focus);
    assert!(!has(&window, "Move between photos"));
    window.press(Key::Escape);
    // Nor if it comes from the menu, with the key in the frame of the click.
    open_list(&mut window, "p10");
    let at = window.harness.get_by_label("Studio").rect().center();
    window.harness.hover_at(at);
    window.harness.run_steps(2);
    for pressed in [true, false] {
        let event = half(at, PointerButton::Primary, pressed);
        window.harness.input_mut().events.push(event);
    }
    window.harness.input_mut().events.push(escape());
    window.harness.step();
    window.harness.run_steps(3);
    window.harness.get_by_label("Open 25 photos in Studio?");
}

fn escape() -> Event {
    Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: NONE,
    }
}

// Quitting

/// Draws a frame in which the window is asked to close.
fn ask_to_close(window: &mut Window) {
    let viewports = &mut window.harness.input_mut().viewports;
    let root = viewports.get_mut(&ViewportId::ROOT).unwrap();
    root.events.push(ViewportEvent::Close);
    window.harness.step();
    let viewports = &mut window.harness.input_mut().viewports;
    viewports.get_mut(&ViewportId::ROOT).unwrap().events.clear();
}

fn sent(window: &Window, command: &ViewportCommand) -> bool {
    let output = &window.harness.output().viewport_output[&ViewportId::ROOT];
    output.commands.contains(command)
}

/// Draws frames for a while, in which the window must stay.
#[track_caller]
fn assert_stays(window: &mut Window) {
    for _ in 0..10 {
        window.harness.step();
        assert!(!sent(window, &ViewportCommand::Close));
        assert!(window.app().quit.is_open());
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// `a` has just been rated, which is saved once the gate is open, and is to be
/// opened in an app.
fn with_waiting(mac: &Mac, slow: &Gate) -> Window {
    let mut config = mac.config();
    config.library.decoder = slow.decoder();
    let mut window = mac.fixture.window_with(config);
    window.until("the list", |app| app.selection.visible().len() == 5);
    window.press(Key::ArrowRight);
    window.press(Key::Num4);
    open_list(&mut window, "a");
    window.harness.get_by_label("Studio").click();
    window.harness.run_steps(2);
    assert_eq!(mac.opened(), []);
    window
}

#[test]
fn photos_that_wait_for_their_ratings_are_handed_over_before_the_end() {
    let (mac, slow) = (five(), Gate::new());
    let mut window = with_waiting(&mac, &slow);
    let drive = Arc::clone(&mac.drive);
    let silent = drive.lock().unwrap();
    ask_to_close(&mut window);
    assert!(sent(&window, &ViewportCommand::CancelClose));
    slow.open();
    window.until("the save", |app| app.library.pending_saves() == 0);
    // Saved, but macOS was not asked yet.
    assert_stays(&mut window);
    assert!(has(&window, "Opening photos"));
    assert_eq!(mac.opened(), []);
    drop(silent);
    mac.until_opened(&mut window, 1);
    // Nor has it taken them yet.
    assert_stays(&mut window);
    let done = mac.asked.lock().unwrap().done.pop().unwrap();
    done(None);
    window.until("the end", |app| app.quit == Quit::Now);
    assert!(sent(&window, &ViewportCommand::Close));
    let asked = mac.asked.lock().unwrap();
    assert_eq!(asked.opened[0].2, [Some(Rating::Stars(4))]);
}

#[test]
fn an_app_that_never_answers_does_not_keep_the_window() {
    let mac = five();
    let mut window = mac.window(5);
    open_list(&mut window, "a");
    window.harness.get_by_label("Studio").click();
    window.harness.run_steps(2);
    ask_to_close(&mut window);
    assert!(sent(&window, &ViewportCommand::CancelClose));
    mac.until_opened(&mut window, 1);
    let start = Instant::now();
    window.until("the end", |app| app.quit == Quit::Now);
    assert!(start.elapsed() < Duration::from_secs(4));
    assert!(sent(&window, &ViewportCommand::Close));
}

#[test]
fn ratings_that_take_too_long_end_the_waiting_when_the_app_quits() {
    let (mac, slow) = (five(), Gate::new());
    let mut window = with_waiting(&mac, &slow);
    ask_to_close(&mut window);
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(2500) {
        window.harness.step();
        assert!(!has(&window, "The other app may not"));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(mac.opened(), []);
    // If the user stays after all, they are not forgotten.
    window.harness.get_by_label("Do not quit").click();
    mac.until_opened(&mut window, 1);
    window.until_text("still being saved");
    slow.open();
}

/// Two photos are on their way to an app, and one of them is gone. The app quits,
/// and only then is it found out what went wrong.
fn quitting_with_problems(mac: &Mac, is_logout: bool) -> Window {
    let mut window = mac.window(5);
    let drive = Arc::clone(&mac.drive);
    let silent = drive.lock().unwrap();
    select(&mut window, &["a", "b"]);
    open_list(&mut window, "a");
    window.harness.get_by_label("Studio").click();
    window.harness.run_steps(2);
    fs::remove_file(mac.fixture.path("b.jpg")).unwrap();
    window.app().is_logout.store(is_logout, Ordering::SeqCst);
    ask_to_close(&mut window);
    assert!(sent(&window, &ViewportCommand::CancelClose));
    window.harness.run_steps(3);
    assert!(window.app().quit.is_open());
    drop(silent);
    mac.until_opened(&mut window, 1);
    window
}

#[test]
fn a_problem_ends_the_quitting_so_that_it_can_be_read() {
    let mac = five();
    let mut window = quitting_with_problems(&mac, false);
    window.until("staying", |app| app.quit == Quit::No);
    window.until_text("1 photo was left out");
    // Again, and now the app says no.
    ask_to_close(&mut window);
    window.harness.run_steps(3);
    let done = mac.asked.lock().unwrap().done.pop().unwrap();
    done(Some("It is damaged.".into()));
    window.until("staying", |app| app.quit == Quit::No);
    window.until_text("Studio could not open the photo. It is damaged.");
    window.harness.run_steps(10);
    assert_eq!(window.app().quit, Quit::No);
    assert!(!sent(&window, &ViewportCommand::Close));
    // What has been shown holds nothing up.
    ask_to_close(&mut window);
    assert!(!sent(&window, &ViewportCommand::CancelClose));
    assert_eq!(window.app().quit, Quit::Now);
}

#[test]
fn a_problem_does_not_hold_up_a_logout() {
    let mac = five();
    let mut window = quitting_with_problems(&mac, true);
    window.harness.run_steps(10);
    assert!(window.app().quit.is_open(), "it still waits for the answer");
    let done = mac.asked.lock().unwrap().done.pop().unwrap();
    done(Some("It is damaged.".into()));
    window.until("the end", |app| app.quit == Quit::Now);
    assert!(sent(&window, &ViewportCommand::Close));
}

#[test]
fn a_logout_that_was_called_off_is_forgotten() {
    let mac = five();
    let mut window = quitting_with_problems(&mac, true);
    window.click("Do not quit");
    assert_eq!(window.app().quit, Quit::No);
    ask_to_close(&mut window);
    window.harness.run_steps(3);
    let done = mac.asked.lock().unwrap().done.pop().unwrap();
    done(Some("It is damaged.".into()));
    window.until("staying", |app| app.quit == Quit::No);
}

#[test]
fn a_frame_comes_when_the_waiting_for_an_answer_is_over() {
    let mac = five();
    let mut window = mac.window(5);
    open_list(&mut window, "a");
    window.harness.get_by_label("Studio").click();
    mac.until_opened(&mut window, 1);
    window.harness.run_steps(20);
    // Otherwise, a logout much later would be called off.
    let output = &window.harness.output().viewport_output[&ViewportId::ROOT];
    let delay = output.repaint_delay;
    assert!(delay <= Duration::from_secs(2), "{delay:?}");
}

#[test]
fn quitting_can_be_called_off_while_photos_are_handed_over() {
    let mac = five();
    let mut window = mac.window(5);
    let drive = Arc::clone(&mac.drive);
    let silent = drive.lock().unwrap();
    open_list(&mut window, "a");
    window.harness.get_by_label("Studio").click();
    window.harness.run_steps(2);
    ask_to_close(&mut window);
    window.harness.run_steps(3);
    window.click("Do not quit");
    assert_eq!(window.app().quit, Quit::No);
    drop(silent);
    mac.until_opened(&mut window, 1);
    window.harness.run_steps(10);
    assert_eq!(window.app().quit, Quit::No);
}

/// `cargo test --release -p culler-app --test open_in time -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn time_of_a_frame_with_6000_photos_selected() {
    let fixture = Fixture::new();
    let photo = jpeg(&RgbImage::from_pixel(6, 4, Rgb(RED)), None);
    for number in 0..6000 {
        fixture.write(&format!("{number:05}.jpg"), &photo);
    }
    let mut config = fixture.window_config();
    config.settings.thumbnail_size = *culler_app::settings::THUMBNAIL_SIZES.start();
    let mut window = Window::new(config, vec2(1440.0, 900.0), 1.0);
    window.app().open(fixture.folder.path().to_owned());
    let start = Instant::now();
    while window.app().library.progress() != (6000, 6000) {
        window.harness.step();
        assert!(start.elapsed() < Duration::from_secs(120));
    }
    for what in ["none", "all"] {
        if what == "all" {
            window.press_with(CMD, Key::A);
        }
        window.harness.run_steps(60);
        let cells = window.harness.get_all_by_role(Role::ListBoxOption).count();
        let mut times: Vec<_> = (0..200)
            .map(|_| {
                let start = Instant::now();
                window.harness.step();
                start.elapsed()
            })
            .collect();
        times.sort();
        println!(
            "{what} selected, {cells} cells: {:?}, at most {:?}",
            times[100], times[199]
        );
    }
}

/// A made-up landscape.
fn scene(number: u32) -> Vec<u8> {
    let image = RgbImage::from_fn(900, 600, |x, y| {
        let hill = 380.0 + 60.0 * (x as f32 / (90.0 + 25.0 * number as f32)).sin();
        let (dx, dy) = (x as f32 - 200.0 - 120.0 * number as f32, y as f32 - 150.0);
        match () {
            () if dx.hypot(dy) < 60.0 => Rgb([250, 240, 200]),
            () if y as f32 > hill => Rgb([40, 90 + (number * 20) as u8, 60]),
            () => Rgb([90, 140 + (y / 8) as u8, 210]),
        }
    });
    jpeg(&image, None)
}

#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames() {
    let folder = PathBuf::from(std::env::var_os("CULLER_FRAMES").unwrap());
    let fixture = Fixture::new();
    for number in 0..24 {
        fixture.write(&format!("IMG_21{number:02}.jpg"), scene(number % 5));
    }
    let mac = Mac::new(fixture);
    let names = [
        "Viewer",
        "Affinity",
        "Browser",
        "Camera Raw Studio with a Very Long Name 2026",
        "Collage",
        "Darkroom",
        "Gallery",
        "Kaleidoscope",
        "Lightbox",
        "Pixels",
        "Preview Plus",
        "Studio",
    ];
    mac.has("jpg", &names);
    for (width, height, scale) in [
        (900.0, 600.0, 1.0),
        (900.0, 600.0, 2.0),
        (1440.0, 900.0, 2.0),
    ] {
        let save = |window: &mut Window, what: &str| {
            window.harness.run_steps(8);
            let image = window.harness.render().unwrap();
            let file = format!("{what}-{width}-{scale}x.png");
            image.save(folder.join(file)).unwrap();
        };
        let mut window = mac.sized(24, width, height, scale);
        window.app().settings.recent_apps = vec![mac.app("Studio"), mac.app("Elsewhere")];
        select(&mut window, &["IMG_2100", "IMG_2101", "IMG_2102"]);
        let closed = mac.gate.lock().unwrap();
        open_menu(&mut window, "IMG_2100");
        window.harness.get_by_label(OPEN_IN).click();
        save(&mut window, "looking");
        drop(closed);
        window.until_text("Viewer");
        save(&mut window, "found");
        window.press(Key::Escape);
        open_list(&mut window, "IMG_2100");
        save(&mut window, "grid");
        window.press(Key::Escape);
        window.press_with(CMD, Key::A);
        open_list(&mut window, "IMG_2100");
        window.harness.get_by_label("Browser").click();
        save(&mut window, "question");
        window.press(Key::Escape);
        select(&mut window, &["IMG_2100"]);
        let long = "The file is in a format that this version of the app does not know, \
                    or it was changed while it was being read.";
        fail(&mac, &mut window, ("IMG_2100", "Studio"), "It is damaged.");
        fail(&mac, &mut window, ("IMG_2100", "Browser"), long);
        save(&mut window, "problems");
        window.press(Key::F);
        save(&mut window, "problems-full-screen");
        window.press(Key::Escape);
        while window.harness.query_all_by_label(CLOSE).count() > 0 {
            let at = window
                .harness
                .get_all_by_label(CLOSE)
                .next()
                .unwrap()
                .rect();
            window.harness.run_steps(80);
            click_at(&mut window, at.center(), PointerButton::Primary);
        }
        select(&mut window, &["IMG_2101"]);
        window.press(Key::Space);
        window.click(BUTTON);
        show_list(&mut window);
        save(&mut window, "loupe");
        window.press(Key::Escape);
        window.press(Key::F);
        window.harness.hover_at(Pos2::new(width / 2.0, 2.0));
        window.harness.run_steps(3);
        window.click(BUTTON);
        show_list(&mut window);
        save(&mut window, "full-screen");
        window.press(Key::Escape);
        window.press(Key::Escape);
        window.press(Key::Escape);
        select(&mut window, &["IMG_2100", "IMG_2101", "IMG_2102"]);
        window.press(Key::C);
        window.harness.run_steps(30);
        click_at(
            &mut window,
            Pos2::new(width / 2.0, height / 2.0),
            PointerButton::Secondary,
        );
        show_list(&mut window);
        save(&mut window, "compare");
    }
}
