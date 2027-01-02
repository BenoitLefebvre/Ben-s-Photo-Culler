//! Dragging photos to folders and out of the window.

mod support;
#[path = "support/window.rs"]
mod window;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use culler_app::app::drag::{DragDone, DragResult, DragSystem};
use culler_app::app::{Config, Mode};
use culler_app::command::Command;
use culler_app::files::How;
use culler_app::tree::{Root, Tab};
use culler_core::{Section, Sharpness, Value};
use eframe::App as _;
use eframe::egui::accesskit::Role;
use eframe::egui::{
    CursorIcon, DroppedFile, Event, HoveredFile, Key, Modifiers, PointerButton, Pos2, RawInput,
    Rect, Vec2, pos2, vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use support::*;
use window::{CMD, Window};

const OUTSIDE: Pos2 = pos2(-40.0, 300.0);
const NOT_HERE: &str = "Not here";

/// What was handed over, with the text for the pointer.
type Started = (Vec<PathBuf>, String);

/// A stand-in for macOS.
#[derive(Clone, Default)]
struct System {
    started: Rc<RefCell<Vec<Started>>>,
    done: Rc<RefCell<Option<DragDone>>>,
    pointer: Rc<Cell<Option<Pos2>>>,
    keys: Rc<Cell<Modifiers>>,
    refuses: Rc<Cell<bool>>,
    ends: Rc<Cell<usize>>,
}

impl System {
    fn drag(&self) -> DragSystem {
        let (all, pointer, keys) = (self.clone(), self.pointer.clone(), self.keys.clone());
        let ends = Rc::clone(&self.ends);
        DragSystem {
            start: Box::new(move |_, files, label, done| {
                let started = (files.to_vec(), label.to_owned());
                all.started.borrow_mut().push(started);
                if all.refuses.get() {
                    return false;
                }
                let before = all.done.replace(Some(done));
                assert!(before.is_none(), "one drag at a time");
                true
            }),
            pointer: Box::new(move |_| pointer.get()),
            modifiers: Box::new(move || keys.get()),
            end_input: Box::new(move |_| ends.set(ends.get() + 1)),
        }
    }

    fn started(&self) -> Vec<Started> {
        self.started.borrow().clone()
    }
}

/// Six photos, `a` with a RAW and a sidecar, and folders to drag them to.
struct Desk {
    fixture: Fixture,
    /// Another drive with the name `Drive`, and a folder on it.
    drive: TempDir,
    system: System,
}

impl Desk {
    fn new() -> Self {
        let names = ["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg", "f.jpg"];
        let fixture = Fixture::with(&names);
        fixture.write("a.cr3", "a raw file");
        fixture.write("a.xmp", sidecar(r#"xmp:Rating="4""#));
        for name in ["Out/Deep", "Picks"] {
            fs::create_dir_all(fixture.path(name)).unwrap();
        }
        let drive = tempfile::tempdir().unwrap();
        fs::create_dir(drive.path().join("Backup")).unwrap();
        Self {
            fixture,
            drive,
            system: System::default(),
        }
    }

    fn config(&self) -> Config {
        let mut config = self.fixture.window_config();
        let folder = self.fixture.config.path();
        config.library.journal = Some(folder.join("file-work.jsonl"));
        config.drag = self.system.drag();
        let volumes = [
            (self.fixture.folder.path(), "Disk"),
            (self.drive.path(), "Drive"),
        ];
        let volumes = volumes.map(|(path, name)| Root {
            path: path.to_owned(),
            name: name.to_owned(),
        });
        config.volumes = Arc::new(move || volumes.to_vec());
        config
    }

    #[track_caller]
    fn window(&self) -> Window {
        self.window_with(self.config())
    }

    #[track_caller]
    fn window_with(&self, config: Config) -> Window {
        let mut window = Window::new(config, vec2(1000.0, 700.0), 1.0);
        window.app().settings.thumbnail_size = 130.0;
        window.app().settings.shows_details = false;
        window.app().open(self.fixture.folder.path().to_owned());
        window.until("the photos", |app| {
            app.library.progress() == (6, 6)
                && (app.library.photos().iter()).all(|photo| app.library.is_read(photo.id))
        });
        // The list is sorted, and the volumes are known.
        std::thread::sleep(Duration::from_millis(350));
        window.harness.run_steps(6);
        window
    }

    fn path(&self, name: &str) -> PathBuf {
        self.fixture.path(name)
    }

    fn names(&self) -> Vec<String> {
        names(self.fixture.folder.path())
    }
}

/// The files in `folder`.
fn names(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap().map(Result::unwrap);
    let files = entries.filter(|entry| entry.path().is_file());
    let mut names: Vec<_> = files
        .map(|entry| entry.file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn select(window: &mut Window, names: &[&str]) {
    let ids: Vec<_> = names.iter().map(|name| window.id(name)).collect();
    let selection = &mut window.app().selection;
    selection.click(ids[0]);
    for id in &ids[1..] {
        selection.toggle(*id);
    }
    window.harness.run_steps(3);
}

/// The lowest or rightmost node with this name.
#[track_caller]
fn place(window: &Window, role: Role, is_it: impl Fn(&str, Rect) -> bool) -> Rect {
    let nodes = window.harness.get_all_by_role(role);
    let fitting = nodes.filter(|node| {
        let label = node.accesskit_node().label();
        label.is_some_and(|label| is_it(&label, node.rect()))
    });
    fitting.last().expect("it is shown").rect()
}

fn cell(window: &Window, photo: &str) -> Pos2 {
    let start = format!("{photo}.");
    // Clear of the marks below.
    let rect = place(window, Role::ListBoxOption, |name, _| {
        name.starts_with(&start)
    });
    rect.center() - vec2(0.0, 20.0)
}

fn tile(window: &Window, folder: &str) -> Pos2 {
    let name = format!("{folder}, folder");
    place(window, Role::ListBoxOption, |it, _| it == name).center()
}

fn has_row(window: &Window, folder: &str) -> bool {
    let mut nodes = window
        .harness
        .query_all_by_role_and_label(Role::ListBoxOption, folder);
    nodes.next().is_some()
}

fn row(window: &Window, folder: &str) -> Pos2 {
    place(window, Role::ListBoxOption, |it, _| it == folder).center()
}

fn part(window: &Window, folder: &str) -> Pos2 {
    let is_it = |name: &str, rect: Rect| name == folder && rect.height() == 22.0;
    place(window, Role::Button, is_it).center()
}

fn primary(pos: Pos2, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    }
}

fn button(window: &mut Window, pos: Pos2, pressed: bool) {
    let held = window.harness.ctx.input(|input| input.modifiers);
    window.harness.event(primary(pos, pressed, held));
    window.harness.step();
}

fn move_to(window: &mut Window, pos: Pos2) {
    window.harness.hover_at(pos);
    window.harness.run_steps(2);
}

/// Presses on a photo, and holds it over `to`.
fn drag(window: &mut Window, photo: &str, to: Pos2) {
    window.harness.run_steps(30);
    let from = cell(window, photo);
    move_to(window, from);
    button(window, from, true);
    move_to(window, from + (to - from) / 2.0);
    move_to(window, to);
}

fn drop_photos(window: &mut Window, at: Pos2) {
    button(window, at, false);
    window.harness.run_steps(2);
}

fn keys(window: &mut Window, keys: Modifiers) {
    window.harness.event(Event::ModifiersChanged(keys));
    window.harness.run_steps(2);
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_all_by_label_contains(text).count() > 0
}

/// What the pointer says.
fn plate(window: &Window) -> Option<String> {
    let labels = window.harness.query_all_by_role(Role::Label);
    // No other text over the folders and photos is that high.
    let is_plate = |it: &egui_kittest::Node| {
        let value = it.accesskit_node().value().unwrap_or_default();
        it.rect().height() == 26.0 && !value.starts_with("Measured at")
    };
    let mut plates = labels.filter(is_plate);
    plates.next()?.accesskit_node().value()
}

#[track_caller]
fn assert_plate(window: &mut Window, text: &str) {
    // On a slow computer it follows some frames later.
    let start = Instant::now();
    while plate(window).as_deref() != Some(text) && start.elapsed() < LIMIT {
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(plate(window).as_deref(), Some(text));
}

fn has_plate(window: &Window) -> bool {
    plate(window).is_some()
}

#[track_caller]
fn until_done(window: &mut Window) {
    window.until("the end of the work", |app| {
        !app.is_file_dialog_open() && !app.library.is_working_on_files()
    });
    window.harness.run_steps(6);
}

/// Nothing was ordered, and nothing comes later.
#[track_caller]
fn assert_idle(window: &mut Window, desk: &Desk) {
    window.harness.run_steps(6);
    assert!(!window.app().is_file_dialog_open());
    assert!(!window.app().library.is_working_on_files());
    assert_eq!(desk.names().len(), 8, "{:?}", desk.names());
    assert!(!has_plate(window));
}

fn cursor(window: &Window) -> CursorIcon {
    window.harness.output().platform_output.cursor_icon
}

#[test]
fn a_selected_photo_takes_the_selection_along_and_undo_brings_it_back() {
    let desk = Desk::new();
    let mut window = desk.window();
    let before = desk.names();
    select(&mut window, &["a", "b", "c"]);
    let to = tile(&window, "Out");
    drag(&mut window, "b", to);
    assert_plate(&mut window, "Move 3 photos");
    assert_eq!(cursor(&window), CursorIcon::Grabbing);
    assert_eq!(desk.names(), before, "nothing happens before it is let go");
    drop_photos(&mut window, to);
    assert!(!has_plate(&window));
    until_done(&mut window);
    let out = desk.path("Out");
    assert_eq!(names(&out), ["a.cr3", "a.jpg", "a.xmp", "b.jpg", "c.jpg"]);
    assert!(has(&window, "3 photos moved."));
    window.harness.run_steps(60);
    window.click("Undo");
    until_done(&mut window);
    assert_eq!(desk.names(), before);
    assert_eq!(names(&out), [""; 0]);
}

#[test]
fn another_photo_goes_alone_and_leaves_the_selection() {
    let desk = Desk::new();
    let mut window = desk.window();
    select(&mut window, &["a", "b"]);
    let to = tile(&window, "Out");
    drag(&mut window, "d", to);
    assert_plate(&mut window, "Move 1 photo");
    assert_eq!(window.selected(), ["a", "b"]);
    drop_photos(&mut window, to);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), ["d.jpg"]);
    assert_eq!(window.selected(), ["a", "b"]);
}

#[test]
fn a_small_tremble_is_a_click() {
    let desk = Desk::new();
    let mut window = desk.window();
    select(&mut window, &["a", "b"]);
    let at = cell(&window, "d");
    window.harness.run_steps(30);
    move_to(&mut window, at);
    let now = window.harness.ctx.input(|input| input.time);
    window.harness.input_mut().time = Some(now);
    button(&mut window, at, true);
    let near = at + vec2(3.0, 4.0);
    move_to(&mut window, near);
    assert!(!has_plate(&window));
    button(&mut window, near, false);
    window.harness.input_mut().time = None;
    window.harness.run_steps(6);
    assert_eq!(window.selected(), ["d"]);
    assert_idle(&mut window, &desk);
}

#[test]
fn the_pointer_says_what_would_happen() {
    let desk = Desk::new();
    let mut window = desk.window();
    window.app().settings.favorites = vec![desk.path("Picks"), desk.drive.path().join("Backup")];
    window.click("Favorites");
    select(&mut window, &["a", "b"]);
    let nowhere = cell(&window, "e");
    drag(&mut window, "a", nowhere);
    assert_plate(&mut window, "2 photos");
    let picks = row(&window, "Picks");
    move_to(&mut window, picks);
    assert_plate(&mut window, "Move 2 photos");
    keys(&mut window, Modifiers::ALT);
    assert_plate(&mut window, "Copy 2 photos");
    assert_eq!(cursor(&window), CursorIcon::Copy);
    keys(&mut window, CMD);
    assert_plate(&mut window, "Move 2 photos");
    keys(&mut window, Modifiers::NONE);
    let backup = row(&window, "Backup");
    move_to(&mut window, backup);
    assert_plate(&mut window, "Copy 2 photos to Drive");
    keys(&mut window, CMD);
    assert_plate(&mut window, "Move 2 photos to Drive");
    keys(&mut window, Modifiers::ALT | CMD);
    assert_plate(&mut window, "Copy 2 photos to Drive");
    window.press(Key::Escape);
    button(&mut window, backup, false);
    assert_idle(&mut window, &desk);
}

#[test]
fn option_copies_and_command_moves() {
    for (held, stays, said) in [
        (Modifiers::ALT, true, "1 photo copied."),
        (CMD, false, "1 photo moved."),
    ] {
        let desk = Desk::new();
        let mut window = desk.window();
        let to = tile(&window, "Out");
        drag(&mut window, "b", to);
        keys(&mut window, held);
        drop_photos(&mut window, to);
        until_done(&mut window);
        assert_eq!(names(&desk.path("Out")), ["b.jpg"]);
        assert_eq!(desk.path("b.jpg").exists(), stays);
        assert!(has(&window, said));
    }
}

#[test]
fn folders_take_photos_in_every_tab_and_in_the_path() {
    let desk = Desk::new();
    let mut window = desk.window();
    window.app().settings.favorites = vec![desk.path("Picks")];
    window.app().go_to(desk.path("Out"));
    window.until("the folder", |app| app.library.is_listed());
    desk.fixture.photo("Out/x.jpg", BLUE);
    desk.fixture.photo("Out/y.jpg", BLUE);
    desk.fixture.photo("Out/z.jpg", BLUE);
    desk.fixture.photo("Out/w.jpg", BLUE);
    window.app().open(desk.path("Out"));
    window.until("the photos", |app| app.library.progress() == (4, 4));
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run_steps(6);

    window.app().settings.tab = Tab::Favorites;
    window.harness.run_steps(3);
    let to = row(&window, "Picks");
    drag(&mut window, "w", to);
    drop_photos(&mut window, to);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Picks")), ["w.jpg"]);

    for (tab, root, photo) in [(Tab::Places, "Photos", "x"), (Tab::Volumes, "Disk", "y")] {
        window.app().settings.tab = tab;
        window.harness.run_steps(3);
        let to = row(&window, root);
        drag(&mut window, photo, to);
        assert_plate(&mut window, "Move 1 photo");
        drop_photos(&mut window, to);
        until_done(&mut window);
        assert!(desk.path(&format!("{photo}.jpg")).exists());
    }

    let to = part(&window, "Disk");
    drag(&mut window, "z", to);
    drop_photos(&mut window, to);
    until_done(&mut window);
    assert!(desk.path("z.jpg").exists());
    assert_eq!(names(&desk.path("Out")), [""; 0]);
}

#[test]
fn the_folder_that_the_photos_are_in_refuses_them() {
    let desk = Desk::new();
    let mut window = desk.window();
    for to in [row(&window, "Photos"), part(&window, "Disk")] {
        for held in [Modifiers::NONE, Modifiers::ALT, CMD] {
            drag(&mut window, "b", to);
            keys(&mut window, held);
            assert_plate(&mut window, NOT_HERE);
            assert_eq!(cursor(&window), CursorIcon::NotAllowed);
            drop_photos(&mut window, to);
            keys(&mut window, Modifiers::NONE);
            assert_idle(&mut window, &desk);
        }
    }
}

#[test]
fn photos_of_several_folders_leave_only_those_they_are_not_in() {
    let desk = Desk::new();
    desk.fixture.photo("Out/x.jpg", BLUE);
    let mut config = desk.config();
    config.settings.include_subfolders = true;
    let mut window = Window::new(config, vec2(1000.0, 700.0), 1.0);
    window.app().settings.thumbnail_size = 130.0;
    window.app().settings.shows_details = false;
    window.app().open(desk.fixture.folder.path().to_owned());
    window.until("the photos", |app| app.library.progress() == (7, 7));
    std::thread::sleep(Duration::from_millis(350));
    window.click("Open the folder Photos");
    window.until("the folders", |_| true);
    let start = Instant::now();
    while !has_row(&window, "Out") {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    select(&mut window, &["x", "b"]);
    let to = row(&window, "Out");
    drag(&mut window, "b", to);
    assert_plate(&mut window, "Move 1 photo");
    drop_photos(&mut window, to);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), ["b.jpg", "x.jpg"]);
}

#[test]
fn a_dimmed_favorite_refuses() {
    let desk = Desk::new();
    let mut window = desk.window();
    let gone = desk.path("Gone");
    window.app().settings.favorites = vec![gone.clone()];
    window.click("Favorites");
    window.until_text("Gone: ");
    let to = row(&window, "Gone: This folder was not found.");
    drag(&mut window, "b", to);
    assert_plate(&mut window, "This folder was not found.");
    drop_photos(&mut window, to);
    assert_idle(&mut window, &desk);
    assert!(!gone.exists());
}

#[test]
fn a_closed_folder_opens_after_a_while() {
    let desk = Desk::new();
    let mut window = desk.window();
    let root = row(&window, "Photos");
    window.harness.run_steps(30);
    let from = cell(&window, "b");
    move_to(&mut window, from);
    button(&mut window, from, true);
    move_to(&mut window, from + vec2(20.0, 0.0));
    // From here on, the clock goes only as it is told.
    let start = window.harness.ctx.input(|input| input.time);
    let at = |window: &mut Window, seconds: f64, pos: Pos2| {
        window.harness.input_mut().time = Some(start + seconds);
        window.harness.hover_at(pos);
        window.harness.step();
        std::thread::sleep(Duration::from_millis(100));
        window.harness.run_steps(2);
        has_row(window, "Out")
    };
    assert!(!at(&mut window, 1.0, root));
    assert!(!at(&mut window, 1.6, root + vec2(4.0, 0.0)));
    // Away and back: it begins anew.
    assert!(!at(&mut window, 1.65, from));
    assert!(!at(&mut window, 2.0, root));
    assert!(!at(&mut window, 2.6, root));
    at(&mut window, 2.8, root);
    let limit = Instant::now();
    while !has_row(&window, "Out") {
        assert!(limit.elapsed() < LIMIT);
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    window.harness.input_mut().time = None;
    let out = row(&window, "Out");
    move_to(&mut window, out);
    drop_photos(&mut window, out);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), ["b.jpg"]);
}

#[test]
fn the_list_scrolls_while_photos_are_held_at_its_edge() {
    let desk = Desk::new();
    let folders: Vec<_> = (0..60).map(|number| format!("Many/F{number}")).collect();
    for folder in &folders {
        fs::create_dir_all(desk.path(folder)).unwrap();
    }
    let mut window = desk.window();
    window.app().settings.favorites = folders.iter().map(|name| desk.path(name)).collect();
    window.click("Favorites");
    assert!(has_row(&window, "F0") && !has_row(&window, "F59"));
    let first = row(&window, "F0");
    let section = window.harness.get_by_label("Add a group").rect();
    let bottom = pos2(first.x, section.top() - 20.0);
    drag(&mut window, "b", bottom);
    window.harness.run_steps(80);
    assert!(has_row(&window, "F59") && !has_row(&window, "F0"));
    move_to(&mut window, first);
    window.harness.run_steps(80);
    assert!(has_row(&window, "F0"));
    drop_photos(&mut window, first);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Many/F0")), ["b.jpg"]);
    let order = window.app().settings.favorites.clone();
    assert_eq!(order[0], desk.path("Many/F0"), "no favorite was moved");
}

#[test]
fn photos_go_to_a_folder_that_was_scrolled_to_above_the_filters() {
    to_a_folder_above_the_filters(vec2(1000.0, 700.0), false, false);
}

#[test]
fn photos_of_tight_rows_go_to_a_folder_that_was_scrolled_to_above_the_filters() {
    for is_low in [false, true] {
        to_a_folder_above_the_filters(vec2(1000.0, 700.0), true, is_low);
        to_a_folder_above_the_filters(vec2(900.0, 600.0), true, is_low);
    }
}

fn to_a_folder_above_the_filters(size: Vec2, is_tight: bool, is_low: bool) {
    let desk = Desk::new();
    let folders: Vec<_> = (0..60).map(|number| format!("Many/F{number}")).collect();
    for folder in &folders {
        fs::create_dir_all(desk.path(folder)).unwrap();
    }
    let mut window = desk.window();
    window.harness.set_size(size);
    window.app().settings.thumbnails_only = is_tight;
    window.app().settings.folds_more_filters = is_low;
    window.app().settings.favorites = folders.iter().map(|name| desk.path(name)).collect();
    window.click("Favorites");
    window.harness.run_steps(12);
    let section = window.harness.get_by_label("Add a group").rect().top() - 7.0;
    let x = row(&window, "F0").x;
    // On the section, nothing scrolls and nothing is hit.
    drag(&mut window, "b", pos2(x, section + 12.0));
    window.harness.run_steps(40);
    assert!(has_row(&window, "F0") && !has_row(&window, "F59"));
    // At the lower edge of the list, it goes to the end.
    let edge = pos2(x, section - 8.0);
    move_to(&mut window, edge);
    window.harness.run_steps(60);
    assert!(has_row(&window, "F59") && !has_row(&window, "F0"));
    let last = row(&window, "F59");
    assert!(last.y < section, "{last:?}");
    move_to(&mut window, last);
    assert!(has(&window, "Move 1 photo"));
    drop_photos(&mut window, last);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Many/F59")), ["b.jpg"]);
    assert!(!desk.path("b.jpg").exists());
    assert!(!window.app().filter.is_on());
    assert_eq!(window.app().settings.folds_more_filters, is_low);
}

#[test]
fn escape_calls_off_only_the_drag() {
    let desk = Desk::new();
    let mut window = desk.window();
    select(&mut window, &["a", "b"]);
    let to = tile(&window, "Out");
    drag(&mut window, "a", to);
    window.press(Key::Escape);
    assert!(!has_plate(&window));
    move_to(&mut window, to + vec2(5.0, 0.0));
    assert!(!has_plate(&window), "it stays off while the button is down");
    move_to(&mut window, OUTSIDE);
    drop_photos(&mut window, to);
    assert_idle(&mut window, &desk);
    assert_eq!(desk.system.started(), []);
    assert_eq!(window.selected(), ["a", "b"]);
}

#[test]
fn no_key_acts_during_a_drag() {
    let desk = Desk::new();
    let mut window = desk.window();
    select(&mut window, &["b", "c"]);
    let to = tile(&window, "Out");
    drag(&mut window, "b", to);
    for key in [Key::Num3, Key::X, Key::ArrowRight, Key::Space, Key::Num6] {
        window.press(key);
    }
    window.press_with(CMD, Key::Backspace);
    window.press_with(CMD, Key::A);
    window.press_with(CMD, Key::F);
    window.harness.event(Event::Text("?".into()));
    window.harness.run_steps(2);
    assert_eq!(window.app().mode, Mode::Grid);
    assert_eq!(window.selected(), ["b", "c"]);
    assert_eq!(window.rating("b"), None);
    assert!(!window.app().is_file_dialog_open());
    assert_plate(&mut window, "Move 2 photos");
    // Also in the frame in which the photos are let go, and in the one in which
    // they are pulled.
    let key = Event::Key {
        key: Key::Num3,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let release = Event::PointerButton {
        pos: to,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    };
    window
        .harness
        .input_mut()
        .events
        .extend([release, key.clone()]);
    window.harness.step();
    until_done(&mut window);
    window.harness.key_up(Key::Num3);
    assert_eq!(names(&desk.path("Out")), ["b.jpg", "c.jpg"], "no sidecars");
    let from = cell(&window, "d");
    window.harness.run_steps(30);
    move_to(&mut window, from);
    button(&mut window, from, true);
    let pull = Event::PointerMoved(from + vec2(30.0, 0.0));
    window.harness.input_mut().events.extend([pull, key]);
    window.harness.step();
    window.harness.key_up(Key::Num3);
    drop_photos(&mut window, from);
    assert_eq!(window.rating("d"), None);
    // And afterwards they do again.
    select(&mut window, &["d"]);
    window.press(Key::Num3);
    assert_eq!(window.rating("d"), Some(Rating::Stars(3)));
}

#[test]
fn a_photo_that_disappears_is_left_out() {
    let desk = Desk::new();
    let mut window = desk.window();
    select(&mut window, &["b", "c"]);
    let to = tile(&window, "Out");
    drag(&mut window, "b", to);
    fs::remove_file(desk.path("c.jpg")).unwrap();
    window.until("the news", |app| app.library.photos().len() == 5);
    window.harness.run_steps(2);
    assert_plate(&mut window, "Move 1 photo");
    drop_photos(&mut window, to);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), ["b.jpg"]);

    // Without any, there is no drag.
    let to = tile(&window, "Out");
    drag(&mut window, "d", to);
    fs::remove_file(desk.path("d.jpg")).unwrap();
    window.until("the news", |app| app.library.photos().len() == 3);
    window.harness.run_steps(2);
    assert!(!has_plate(&window));
    drop_photos(&mut window, to);
    window.harness.run_steps(6);
    assert!(!window.app().is_file_dialog_open());
}

#[test]
fn another_folder_ends_the_drag() {
    let desk = Desk::new();
    let mut window = desk.window();
    let to = row(&window, "Photos");
    let over = cell(&window, "e");
    drag(&mut window, "b", over);
    window.app().open(desk.path("Out"));
    window.until("the folder", |app| app.library.is_listed());
    move_to(&mut window, to);
    assert!(!has_plate(&window));
    drop_photos(&mut window, to);
    assert_idle(&mut window, &desk);
}

/// The volume or a new folder may come just before the button is let go.
#[test]
fn a_folder_that_comes_under_a_resting_pointer_gets_nothing() {
    let desk = Desk::new();
    let mut window = desk.window();
    window.app().settings.favorites = vec![desk.path("Out"), desk.path("Picks")];
    window.click("Favorites");
    let to = row(&window, "Picks");
    drag(&mut window, "b", to);
    assert_plate(&mut window, "Move 1 photo");
    window.app().settings.favorites.swap(0, 1);
    button(&mut window, to, false);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), [""; 0]);
    assert_eq!(
        names(&desk.path("Picks")),
        ["b.jpg"],
        "it goes as was shown"
    );
}

/// The pointer goes on before the next frame is drawn.
fn let_go_and_move_on(window: &mut Window, at: Pos2, to: Pos2) {
    let release = primary(at, false, Modifiers::NONE);
    let events = [release, Event::PointerMoved(to)];
    window.harness.input_mut().events.extend(events);
    window.harness.step();
}

#[test]
fn a_click_moves_nothing_wherever_the_pointer_goes_next() {
    let desk = Desk::new();
    let mut window = desk.window();
    select(&mut window, &["a", "c"]);
    window.harness.run_steps(30);
    let (from, to) = (cell(&window, "b"), tile(&window, "Out"));
    move_to(&mut window, from);
    let now = window.harness.ctx.input(|input| input.time);
    window.harness.input_mut().time = Some(now);
    button(&mut window, from, true);
    let_go_and_move_on(&mut window, from, to);
    window.harness.input_mut().time = None;
    window.harness.run_steps(6);
    assert_eq!(window.selected(), ["b"]);
    assert_idle(&mut window, &desk);
}

/// Nobody saw what would happen.
#[test]
fn a_drag_within_one_frame_moves_nothing() {
    let desk = Desk::new();
    let mut window = desk.window();
    window.harness.run_steps(30);
    let (from, to) = (cell(&window, "b"), tile(&window, "Out"));
    move_to(&mut window, from);
    button(&mut window, from, true);
    let_go_and_move_on(&mut window, to, to);
    assert_idle(&mut window, &desk);
}

#[test]
fn a_drag_that_was_only_outside_so_far_moves_nothing() {
    let desk = Desk::new();
    desk.system.refuses.set(true);
    let mut window = desk.window();
    let (from, to) = (cell(&window, "b"), tile(&window, "Out"));
    move_to(&mut window, from);
    button(&mut window, from, true);
    move_to(&mut window, OUTSIDE);
    assert_eq!(desk.system.started().len(), 1);
    let_go_and_move_on(&mut window, to, to);
    assert_idle(&mut window, &desk);
    assert!(desk.path("b.jpg").exists());
}

#[test]
fn photos_go_where_the_button_was_let_go() {
    let desk = Desk::new();
    let mut window = desk.window();
    window.app().settings.favorites = vec![desk.path("Out"), desk.path("Picks")];
    window.click("Favorites");
    let (out, picks) = (row(&window, "Out"), row(&window, "Picks"));
    drag(&mut window, "b", out);
    assert_plate(&mut window, "Move 1 photo");
    let_go_and_move_on(&mut window, out, picks);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), ["b.jpg"]);
    assert_eq!(names(&desk.path("Picks")), [""; 0]);
}

/// It does not look as if the button had stayed down.
#[test]
fn a_press_in_the_frame_of_the_drop_does_not_go_on_with_it() {
    let desk = Desk::new();
    let mut window = desk.window();
    let (out, next) = (tile(&window, "Out"), cell(&window, "d"));
    drag(&mut window, "b", out);
    let events = [(out, false), (next, true)];
    let events = events.map(|(pos, pressed)| primary(pos, pressed, Modifiers::NONE));
    window.harness.input_mut().events.extend(events);
    window.harness.step();
    let picks = tile(&window, "Picks");
    move_to(&mut window, picks);
    drop_photos(&mut window, picks);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), ["b.jpg"]);
    assert_eq!(names(&desk.path("Picks")), [""; 0]);
}

#[test]
fn the_keys_count_that_are_held_when_the_button_goes_up() {
    let desk = Desk::new();
    let mut window = desk.window();
    let to = tile(&window, "Out");
    drag(&mut window, "b", to);
    keys(&mut window, Modifiers::ALT);
    assert_plate(&mut window, "Copy 1 photo");
    let release = primary(to, false, Modifiers::ALT);
    let events = [release, Event::ModifiersChanged(Modifiers::NONE)];
    window.harness.input_mut().events.extend(events);
    window.harness.step();
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), ["b.jpg"]);
    assert!(desk.path("b.jpg").exists());
}

// Out of the window.

#[derive(Debug)]
struct Dropped(PathBuf);

impl DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        panic!("it is not to be read")
    }
}

/// Drags until the pointer has left the window. The window does not see it any
/// more, as in a drag of the system.
fn drag_out(window: &mut Window, photo: &str) {
    drag(window, photo, pos2(3.0, 300.0));
    window.harness.event(Event::PointerGone);
    window.harness.step();
}

/// The system holds the files over the window.
fn hover(window: &mut Window, system: &System, at: Pos2) {
    system.pointer.set(Some(at));
    let files = system.started.borrow().last().unwrap().0.clone();
    let hovered = files.into_iter().map(|path| HoveredFile {
        path: Some(path),
        ..HoveredFile::default()
    });
    window.harness.input_mut().hovered_files = hovered.collect();
    window.harness.run_steps(2);
}

/// How the drag ends: all of it is there in the same frame.
fn end(window: &mut Window, system: &System, dropped: &[PathBuf], was_dropped: bool) {
    end_at(window, system, dropped, was_dropped, system.pointer.get());
}

/// The same, where the pointer may be elsewhere by then. No key is held any more.
fn end_at(
    window: &mut Window,
    system: &System,
    dropped: &[PathBuf],
    was_dropped: bool,
    at: Option<Pos2>,
) {
    let done = system.done.take().expect("a drag that runs");
    done(DragResult {
        was_dropped,
        at,
        keys: system.keys.take(),
    });
    let input = window.harness.input_mut();
    input.hovered_files.clear();
    for path in dropped {
        input.dropped_files.push(Arc::new(Dropped(path.clone())));
    }
    let release = Event::PointerButton {
        pos: pos2(-10.0, -10.0),
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    };
    input.events.extend([release, Event::PointerGone]);
    window.harness.step();
    window.harness.run_steps(2);
}

#[test]
fn the_files_are_handed_over_once_when_the_pointer_leaves() {
    let desk = Desk::new();
    let mut window = desk.window();
    select(&mut window, &["a", "b"]);
    drag(&mut window, "a", pos2(3.0, 300.0));
    assert_eq!(desk.system.started(), [], "not inside the window");
    move_to(&mut window, OUTSIDE);
    let files = vec![desk.path("a.cr3"), desk.path("b.jpg")];
    let expected = [(files, "2 photos".to_owned())];
    assert_eq!(desk.system.started(), expected, "no JPEG of a, no sidecar");
    move_to(&mut window, OUTSIDE - vec2(50.0, 0.0));
    window.harness.run_steps(6);
    assert_eq!(desk.system.started().len(), 1);
    assert!(!has_plate(&window));
    // Another app has taken them.
    end(&mut window, &desk.system, &[], true);
    assert_idle(&mut window, &desk);
    // The next one works too, and one that nobody takes.
    drag_out(&mut window, "c");
    let last = desk.system.started().pop().unwrap();
    assert_eq!(last, (vec![desk.path("c.jpg")], "1 photo".to_owned()));
    end(&mut window, &desk.system, &[], false);
    assert_idle(&mut window, &desk);
    window.press(Key::Num2);
    assert_eq!(window.rating("b"), Some(Rating::Stars(2)));
}

#[test]
fn photos_that_come_back_move_as_if_they_had_never_left() {
    for (held, at, plate, stays) in [
        (Modifiers::NONE, "tile", "Move 2 photos", false),
        (Modifiers::ALT, "row", "Copy 2 photos", true),
    ] {
        let desk = Desk::new();
        let mut window = desk.window();
        window.app().settings.favorites = vec![desk.path("Out")];
        window.click("Favorites");
        select(&mut window, &["b", "c"]);
        drag_out(&mut window, "b");
        desk.system.keys.set(held);
        let to = match at {
            "tile" => tile(&window, "Out"),
            _ => row(&window, "Out"),
        };
        hover(&mut window, &desk.system, to);
        assert_plate(&mut window, plate);
        window.harness.key_press(Key::Num5);
        window.harness.run_steps(3);
        assert_eq!(window.rating("b"), None);
        let files = [desk.path("b.jpg"), desk.path("c.jpg")];
        end(&mut window, &desk.system, &files, true);
        until_done(&mut window);
        assert_eq!(names(&desk.path("Out")), ["b.jpg", "c.jpg"]);
        assert_eq!(desk.path("b.jpg").exists(), stays);
        assert_eq!(window.app().settings.favorites, [desk.path("Out")]);
        assert_eq!(desk.system.started().len(), 1);
    }
}

#[test]
fn what_comes_back_to_no_folder_does_nothing() {
    let desk = Desk::new();
    let mut window = desk.window();
    window.app().settings.favorites = vec![desk.path("Out")];
    window.click("Favorites");
    let row = row(&window, "Out");
    let file = [desk.path("b.jpg")];
    // Below the favorites, over a photo, and on the title bar.
    for at in [
        row + vec2(0.0, 200.0),
        cell(&window, "e"),
        pos2(300.0, -12.0),
    ] {
        drag_out(&mut window, "b");
        hover(&mut window, &desk.system, at);
        end(&mut window, &desk.system, &file, true);
        assert_idle(&mut window, &desk);
        assert_eq!(window.app().settings.favorites, [desk.path("Out")]);
        assert_eq!(window.app().settings.tab, Tab::Favorites);
    }
    // Called off while it is over the folder.
    drag_out(&mut window, "b");
    hover(&mut window, &desk.system, row);
    assert_plate(&mut window, "Move 1 photo");
    end(&mut window, &desk.system, &[], false);
    assert_idle(&mut window, &desk);
}

#[test]
fn what_other_apps_drop_is_theirs() {
    let desk = Desk::new();
    let mut window = desk.window();
    window.click("Favorites");
    drag_out(&mut window, "b");
    end(&mut window, &desk.system, &[], true);
    // A folder from Finder becomes a favorite, also after a drag of ours.
    let at = pos2(100.0, 300.0);
    desk.system.pointer.set(Some(at));
    let folder = desk.path("Picks");
    let input = window.harness.input_mut();
    input.dropped_files.push(Arc::new(Dropped(folder.clone())));
    window.harness.step();
    window.until("the favorite", |app| !app.settings.favorites.is_empty());
    assert_eq!(window.app().settings.favorites, [folder]);
}

#[test]
fn a_drag_that_the_system_refuses_goes_on_in_the_window() {
    let desk = Desk::new();
    let mut window = desk.window();
    desk.system.refuses.set(true);
    let to = tile(&window, "Out");
    drag(&mut window, "b", OUTSIDE);
    window.harness.run_steps(6);
    assert_eq!(desk.system.started().len(), 1, "it is not asked again");
    move_to(&mut window, to);
    assert_plate(&mut window, "Move 1 photo");
    drop_photos(&mut window, to);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), ["b.jpg"]);
    // Let go outside, nothing happens.
    drag(&mut window, "c", OUTSIDE);
    button(&mut window, OUTSIDE, false);
    window.harness.run_steps(3);
    assert!(!window.app().is_file_dialog_open());
    assert!(desk.path("c.jpg").exists());
}

#[test]
fn no_photo_is_moved_while_the_system_has_it() {
    let desk = Desk::new();
    let mut window = desk.window();
    drag_out(&mut window, "b");
    let (ids, to) = (vec![window.id("b")], desk.path("Out"));
    window.app().transfer(ids, to, How::Move);
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(600) {
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(desk.path("b.jpg").exists());
    end(&mut window, &desk.system, &[], true);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), ["b.jpg"]);
}

#[test]
fn photos_from_outside_go_where_they_were_let_go() {
    let desk = Desk::new();
    let mut window = desk.window();
    window.app().settings.favorites = vec![desk.path("Out"), desk.path("Picks")];
    window.click("Favorites");
    let (out, picks) = (row(&window, "Out"), row(&window, "Picks"));
    drag_out(&mut window, "b");
    desk.system.keys.set(Modifiers::ALT);
    hover(&mut window, &desk.system, out);
    desk.system.pointer.set(Some(picks));
    let file = [desk.path("b.jpg")];
    end_at(&mut window, &desk.system, &file, true, Some(out));
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), ["b.jpg"]);
    assert_eq!(names(&desk.path("Picks")), [""; 0]);
    assert!(desk.path("b.jpg").exists(), "Option was held");
}

#[test]
fn what_is_dropped_before_the_end_is_told_is_not_forgotten() {
    let desk = Desk::new();
    let mut window = desk.window();
    window.app().settings.favorites = vec![desk.path("Out")];
    window.click("Favorites");
    let out = row(&window, "Out");
    drag_out(&mut window, "b");
    hover(&mut window, &desk.system, out);
    let input = window.harness.input_mut();
    input.hovered_files.clear();
    let file = Arc::new(Dropped(desk.path("b.jpg")));
    input.dropped_files.push(file);
    window.harness.step();
    window.harness.input_mut().dropped_files.clear();
    end(&mut window, &desk.system, &[], true);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), ["b.jpg"]);
}

/// A frame around all of them says that they take what is dropped.
#[test]
fn the_favorites_do_not_offer_to_take_our_own_photos() {
    let desk = Desk::new();
    let mut window = desk.window();
    window.app().settings.favorites = vec![desk.path("Out")];
    window.click("Favorites");
    drag_out(&mut window, "b");
    let at = row(&window, "Out") + vec2(0.0, 100.0);
    let has_frame = |window: &mut Window| {
        let image = window.harness.render().unwrap();
        // The left edge of the panel, below the folders.
        let mut pixels = (0..4).map(|x| image.get_pixel(x, at.y as u32 + 60).0);
        pixels.any(|[red, green, blue, _]| red < 120 && green > 150 && blue > 150)
    };
    hover(&mut window, &desk.system, at);
    assert!(has_plate(&window) && !has_frame(&mut window));
    end(&mut window, &desk.system, &[], false);
    // It is for folders from another app.
    window.harness.input_mut().hovered_files = vec![HoveredFile::default()];
    window.harness.run_steps(2);
    assert!(has_frame(&mut window));
}

/// Accents come back in one form and may be on the drive in the other.
#[test]
fn names_with_accents_are_known_when_they_come_back() {
    let desk = Desk::new();
    desk.fixture.photo("b\u{e9}.jpg", BLUE);
    fs::remove_file(desk.path("f.jpg")).unwrap();
    let mut window = desk.window();
    window.app().settings.favorites = vec![desk.path("Out")];
    window.click("Favorites");
    drag_out(&mut window, "b\u{e9}");
    let to = row(&window, "Out");
    hover(&mut window, &desk.system, to);
    let spelled = desk.path("be\u{301}.jpg");
    end(&mut window, &desk.system, &[spelled], true);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")).len(), 1);
    assert_eq!(window.app().settings.favorites, [desk.path("Out")]);
}

#[test]
fn ratings_are_saved_before_the_photos_leave() {
    let desk = Desk::new();
    let mut config = desk.config();
    let start = config.drag.start;
    let (saved, sidecar) = (Rc::new(Cell::new(false)), desk.path("b.xmp"));
    let was_saved = Rc::clone(&saved);
    config.drag.start = Box::new(move |frame, files, label, done| {
        was_saved.set(sidecar.exists());
        start(frame, files, label, done)
    });
    let mut window = desk.window_with(config);
    select(&mut window, &["b"]);
    window.harness.run_steps(30);
    let from = cell(&window, "b");
    move_to(&mut window, from);
    button(&mut window, from, true);
    window.harness.hover_at(OUTSIDE);
    let id = window.id("b");
    window.app().library.mark(&[id], rate(5));
    let start = Instant::now();
    while desk.system.started().is_empty() {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
    }
    let is_late = start.elapsed() > Duration::from_millis(100);
    assert!(saved.get() || is_late, "the rating is on disk");
    end(&mut window, &desk.system, &[], true);
}

/// A pair, whose sidecar is there, and a photo that has none yet.
#[test]
fn a_rating_given_just_before_the_drop_goes_along_and_comes_back() {
    let desk = Desk::new();
    let mut window = desk.window();
    select(&mut window, &["a", "b"]);
    let to = tile(&window, "Out");
    drag(&mut window, "b", to);
    let ids = [window.id("a"), window.id("b")];
    window.app().library.mark(&ids, rate(5));
    assert!(window.app().library.pending_saves() > 0);
    drop_photos(&mut window, to);
    until_done(&mut window);
    window.until("the ratings", |app| app.library.pending_saves() == 0);
    let out = desk.path("Out");
    let files = ["a.cr3", "a.jpg", "a.xmp", "b.jpg", "b.xmp"];
    assert_eq!(names(&out), files);
    let is_five = |folder: &Path| {
        ["a.xmp", "b.xmp"].iter().all(|name| {
            let data = culler_xmp::parse(&fs::read(folder.join(name)).unwrap()).unwrap();
            data.rating == rate(5).rating
        })
    };
    assert!(is_five(&out));
    window.app().run(Command::Undo);
    until_done(&mut window);
    assert!(is_five(desk.fixture.folder.path()));
    assert_eq!(names(&out), [""; 0]);
    assert_eq!(window.app().library.errors(), [""; 0]);
}

#[test]
fn ratings_that_take_too_long_do_not_hold_the_photos_back() {
    let desk = Desk::new();
    let slow = Gate::new();
    let mut config = desk.config();
    config.library.decoder = slow.decoder();
    let mut window = Window::new(config, vec2(1000.0, 700.0), 1.0);
    window.app().settings.thumbnail_size = 130.0;
    window.app().open(desk.fixture.folder.path().to_owned());
    window.until("the list", |app| app.selection.visible().len() == 6);
    select(&mut window, &["b"]);
    window.press(Key::Num4);
    assert_eq!(window.app().library.pending_saves(), 1);
    drag(&mut window, "b", pos2(3.0, 300.0));
    let start = Instant::now();
    window.harness.hover_at(OUTSIDE);
    window.harness.step();
    if start.elapsed() < Duration::from_millis(90) {
        assert_eq!(desk.system.started(), [], "it waits a little");
    }
    while desk.system.started().is_empty() {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(start.elapsed() >= Duration::from_millis(100));
    assert_eq!(window.app().library.pending_saves(), 1);
    end(&mut window, &desk.system, &[], true);
    slow.open();
}

#[test]
fn the_end_of_the_drag_reaches_egui() {
    let desk = Desk::new();
    let mut window = desk.window();
    let ctx = window.harness.ctx.clone();
    let mut raw = RawInput::default();
    window.app().raw_input_hook(&ctx, &mut raw);
    assert_eq!(desk.system.ends.get(), 1);
}

#[test]
fn with_nothing_selected_only_the_photo_under_the_pointer_goes() {
    let desk = Desk::new();
    let mut window = desk.window();
    window.press_with(CMD, Key::A);
    window.press_with(CMD, Key::D);
    assert_eq!(window.selected(), [""; 0]);
    let to = tile(&window, "Out");
    drag(&mut window, "b", to);
    assert_plate(&mut window, "Move 1 photo");
    // Cmd is held for a move, and D is no key then.
    window.press_with(CMD, Key::D);
    window.press_with(CMD, Key::A);
    assert_eq!(window.selected(), [""; 0]);
    drop_photos(&mut window, to);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), ["b.jpg"]);
    assert_eq!(window.selected(), [""; 0]);
    // No key is for a photo that nobody has selected.
    window.press(Key::Num3);
    window.press(Key::X);
    for name in ["a", "c", "d", "e", "f"] {
        let expected = (name == "a").then_some(Rating::Stars(4));
        assert_eq!(window.rating(name), expected, "{name}");
    }
}

/// `c` and `e` are blurred, `d` does not say where its focus was.
fn measured_desk() -> Desk {
    let desk = Desk::new();
    for name in ["a.cr3", "a.xmp"] {
        fs::remove_file(desk.path(name)).unwrap();
    }
    for (name, blur) in [("a", 0.3), ("b", 0.3), ("c", 3.0), ("e", 3.0), ("f", 0.3)] {
        let photo = sharp::discs(blur);
        desk.fixture.write(&format!("{name}.jpg"), photo);
    }
    desk.fixture.write("d.jpg", sharp::without_focus(0.3));
    desk
}

const fn sharpness(sharpness: Sharpness) -> (Section, Value) {
    (Section::Sharpness, Value::Sharpness(sharpness))
}

#[test]
fn photos_that_are_found_blurred_during_a_drag_do_not_go_along() {
    let desk = measured_desk();
    let gate = Gate::for_sharpness();
    let mut config = desk.config();
    config.library.decoder = gate.decoder();
    let mut window = desk.window_with(config);
    window.filter_by(&[sharpness(Sharpness::Blurred), sharpness(Sharpness::NotSure)]);
    window.until("the first", |app| app.selection.visible().len() == 1);
    assert_eq!(window.shown(), ["d"]);
    let to = tile(&window, "Out");
    drag(&mut window, "d", to);
    assert_plate(&mut window, "Move 1 photo");
    // Now others come, before and after it.
    gate.open();
    window.until("the others", |app| app.selection.visible().len() == 3);
    window.harness.run_steps(4);
    assert_eq!(window.shown(), ["c", "d", "e"]);
    assert_plate(&mut window, "Move 1 photo");
    drop_photos(&mut window, to);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), ["d.jpg"]);
    assert_eq!(window.shown(), ["c", "e"]);
}

#[test]
fn a_photo_that_the_filter_hides_during_its_drag_still_goes_where_it_is_let_go() {
    let desk = measured_desk();
    let mut window = desk.window();
    window.filter_by(&[sharpness(Sharpness::Blurred)]);
    window.until("the blurred ones", |app| app.selection.visible().len() == 2);
    select(&mut window, &["c"]);
    let to = tile(&window, "Out");
    drag(&mut window, "e", to);
    assert_plate(&mut window, "Move 1 photo");
    desk.fixture.write("e.jpg", sharp::discs(0.3));
    window.until("the new answer", |app| app.selection.visible().len() == 1);
    window.harness.run_steps(4);
    assert_eq!(window.shown(), ["c"]);
    assert_plate(&mut window, "Move 1 photo");
    drop_photos(&mut window, to);
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), ["e.jpg"]);
    assert_eq!(window.selected(), ["c"]);
}

#[test]
fn what_is_typed_during_a_drag_goes_neither_into_a_field_nor_to_a_photo() {
    let desk = Desk::new();
    let mut window = desk.window();
    select(&mut window, &["b", "c"]);
    window.press_with(CMD, Key::F);
    window.harness.event(Event::Text("jpg".into()));
    window.harness.run_steps(3);
    assert!(window.harness.ctx.text_edit_focused());
    let to = tile(&window, "Out");
    drag(&mut window, "b", to);
    assert_plate(&mut window, "Move 2 photos");
    for (key, text) in [(Key::Num5, "5"), (Key::X, "x")] {
        window.press(key);
        window.harness.event(Event::Text(text.into()));
        window.harness.run_steps(2);
    }
    let field = |window: &Window| {
        let mut fields = window.harness.query_all_by_role(Role::TextInput);
        fields.next().and_then(|node| node.accesskit_node().value())
    };
    assert_eq!(field(&window).as_deref(), Some("jpg"));
    // That ends the drag, and not the search.
    window.press(Key::Escape);
    assert!(!has_plate(&window));
    button(&mut window, to, false);
    window.harness.run_steps(2);
    assert_eq!(field(&window).as_deref(), Some("jpg"));
    assert_eq!(names(&desk.path("Out")), [""; 0]);
    let ratings = ["b", "c"].map(|name| window.rating(name));
    assert_eq!(ratings, [None, None]);
    assert_eq!(window.selected(), ["b", "c"]);
}

#[test]
fn a_drag_ends_the_name_of_a_new_folder_and_both_are_done() {
    let desk = Desk::new();
    let mut window = desk.window();
    let to = tile(&window, "Out");
    new_folder(&mut window, pos2(700.0, 660.0));
    drag(&mut window, "b", to);
    let at = tile(&window, "Out");
    move_to(&mut window, at);
    // Its tile stays where it is until the button is let go.
    let mine = desk.path("Mine");
    window.until("the name", |_| mine.is_dir());
    window.press(Key::X);
    assert_plate(&mut window, "Move 1 photo");
    drop_photos(&mut window, at);
    let moved = desk.path("Out/b.jpg");
    window.until("the move", |app| moved.exists() && !app.is_naming_folder());
    until_done(&mut window);
    assert_eq!(names(&desk.path("Out")), ["b.jpg"]);
    for name in ["c", "d", "e", "f"] {
        assert_eq!(window.rating(name), None);
    }
}

/// Makes a folder from the menu at this place, and types its name without ending
/// that. Returns where the name is typed.
#[track_caller]
fn new_folder(window: &mut Window, at: Pos2) -> Pos2 {
    const FIELD: &str = "Name of the new folder";
    window.harness.run_steps(30);
    move_to(window, at);
    for pressed in [true, false] {
        window.harness.event(Event::PointerButton {
            pos: at,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        window.harness.step();
    }
    window.harness.run_steps(2);
    window.click("New folder");
    window.until_text(FIELD);
    window.harness.run_steps(2);
    window.harness.event(Event::Text("Mine".into()));
    window.harness.run_steps(2);
    let field = window.harness.get_by_role_and_label(Role::TextInput, FIELD);
    field.rect().center()
}

/// The press that begins the drag also ends the name. The tile and the row keep
/// their place, and what is dropped there goes to the folder under its new name.
#[test]
fn photos_go_to_a_folder_whose_name_was_just_typed_and_undo_takes_both_back() {
    for is_in_row in [false, true] {
        for waits_for_name in [false, true] {
            let when = format!("row: {is_in_row}, waits: {waits_for_name}");
            let desk = Desk::new();
            let mut window = desk.window();
            let parent = if is_in_row { "Picks" } else { "" };
            let menu = if is_in_row {
                // Its parent has to be open for that.
                window.click("Open the folder Photos");
                let start = Instant::now();
                while !has_row(&window, "Picks") {
                    assert!(start.elapsed() < LIMIT);
                    window.harness.step();
                    std::thread::sleep(Duration::from_millis(5));
                }
                row(&window, "Picks")
            } else {
                pos2(700.0, 660.0)
            };
            let to = new_folder(&mut window, menu);
            let mine = desk.path(parent).join("Mine");
            drag(&mut window, "b", to);
            if waits_for_name {
                window.until("the name", |_| mine.is_dir());
                window.harness.run_steps(2);
            }
            assert_plate(&mut window, "Move 1 photo");
            drop_photos(&mut window, to);
            window.until("the end", |app| {
                !app.is_naming_folder()
                    && !app.is_file_dialog_open()
                    && !app.library.is_working_on_files()
            });
            window.harness.run_steps(6);
            assert!(!has(&window, "is missing"), "{when}");
            assert_eq!(names(&mine), ["b.jpg"], "{when}");
            // The photo comes back first, then the folder goes.
            window.app().run(Command::Undo);
            until_done(&mut window);
            assert!(desk.path("b.jpg").exists() && mine.is_dir(), "{when}");
            assert_eq!(names(&mine), [""; 0], "{when}");
            window.app().run(Command::Undo);
            until_done(&mut window);
            assert!(!mine.exists(), "{when}");
            assert!(!desk.path(parent).join("New folder").exists(), "{when}");
            assert_eq!(desk.names().len(), 8, "{when}");
            assert_eq!(window.app().library.errors(), [""; 0], "{when}");
        }
    }
}

/// The same window, but as a filmstrip.
#[track_caller]
fn strip(desk: &Desk, config: Config) -> Window {
    let mut window = desk.window_with(config);
    window.click("Filmstrip");
    window.harness.run_steps(3);
    window
}

/// Rates what is highlighted, and drags `photo` to `to` in the very next frames.
/// Gives when the key was pressed.
fn rate_and_drag(window: &mut Window, photo: &str, to: Pos2) -> Instant {
    window.harness.run_steps(30);
    let from = cell(window, photo);
    move_to(window, from);
    let start = Instant::now();
    for pressed in [true, false] {
        window.harness.input_mut().events.push(Event::Key {
            key: Key::Num5,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
    }
    window.harness.step();
    assert_eq!(window.rating(photo), rate(5).rating);
    button(window, from, true);
    window.harness.hover_at(from + (to - from) / 2.0);
    window.harness.step();
    window.harness.hover_at(to);
    window.harness.step();
    start
}

fn is_five(folder: &Path, names: &[&str]) -> bool {
    names.iter().all(|name| {
        let data = fs::read(folder.join(name)).unwrap();
        culler_xmp::parse(&data).unwrap().rating == rate(5).rating
    })
}

/// A pair with a sidecar, and a photo that has none yet.
#[test]
fn a_rating_goes_along_from_the_filmstrip_to_a_folder_and_comes_back() {
    let desk = Desk::new();
    let mut window = strip(&desk, desk.config());
    window.app().settings.tab = Tab::Favorites;
    window.app().settings.favorites = vec![desk.path("Picks")];
    window.harness.run_steps(3);
    select(&mut window, &["a", "b"]);
    let to = row(&window, "Picks");
    rate_and_drag(&mut window, "b", to);
    drop_photos(&mut window, to);
    until_done(&mut window);
    window.until("the ratings", |app| app.library.pending_saves() == 0);
    let picks = desk.path("Picks");
    let files = ["a.cr3", "a.jpg", "a.xmp", "b.jpg", "b.xmp"];
    assert_eq!(names(&picks), files);
    assert!(is_five(&picks, &["a.xmp", "b.xmp"]));
    // The next photo is on screen, with no rating.
    assert_eq!(window.selected(), ["c"]);
    assert_eq!(window.rating("c"), None);
    window.app().run(Command::Undo);
    until_done(&mut window);
    assert!(is_five(desk.fixture.folder.path(), &["a.xmp", "b.xmp"]));
    assert_eq!(names(&picks), [""; 0]);
    assert!(!desk.path("c.xmp").exists());
    assert_eq!(window.app().library.errors(), [""; 0]);
}

#[test]
fn a_rating_is_saved_before_a_photo_leaves_the_filmstrip_for_another_app() {
    let desk = Desk::new();
    let mut config = desk.config();
    let start = config.drag.start;
    let (saved, folder) = (Rc::new(Cell::new(false)), desk.path(""));
    let was_saved = Rc::clone(&saved);
    config.drag.start = Box::new(move |frame, files, label, done| {
        let is_there = folder.join("b.xmp").exists();
        was_saved.set(is_there && is_five(&folder, &["a.xmp", "b.xmp"]));
        start(frame, files, label, done)
    });
    let mut window = strip(&desk, config);
    select(&mut window, &["a", "b"]);
    let start = rate_and_drag(&mut window, "b", OUTSIDE);
    while desk.system.started().is_empty() {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
    }
    let is_late = start.elapsed() > Duration::from_millis(100);
    assert!(saved.get() || is_late, "the ratings are on disk");
    let files = vec![desk.path("a.cr3"), desk.path("b.jpg")];
    assert_eq!(desk.system.started(), [(files, "2 photos".to_owned())]);
    end(&mut window, &desk.system, &[], true);
    window.until("the ratings", |app| app.library.pending_saves() == 0);
    assert_eq!(window.selected(), ["a", "b"]);
    assert!(is_five(&desk.path(""), &["a.xmp", "b.xmp"]));
    assert_eq!(desk.names().len(), 9, "only b.xmp is new");
}
