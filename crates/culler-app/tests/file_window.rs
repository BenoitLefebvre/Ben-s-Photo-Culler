//! Moving, copying and trashing photos in the window.

mod support;
#[path = "support/window.rs"]
mod window;

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use culler_app::app::{Config, CullerApp, Mode};
use culler_app::command::Command;
use culler_app::files::{How, Order, TrashCan};
use culler_core::{Correction, PhotoId, Section, Sharpness, Value};
use culler_xmp::Label;
use eframe::egui::accesskit::Role;
use eframe::egui::{
    Event, Key, Modifiers, OutputCommand, PointerButton, Pos2, Rect, Shape, pos2, vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use support::exif::Exif;
use support::*;
use window::{CMD, Window};

const LIGHTROOM: &str = r#"xmp:CreatorTool="Adobe Photoshop Lightroom Classic 16.0.1 (Macintosh)""#;
const NO_TRASH: &str = "This drive has no Trash. Nothing was deleted.";
const MENU: &str = "Open in another app, and more";

type Answer = Box<dyn FnOnce(Option<PathBuf>) + Send>;

/// The app with stand-ins for the Trash and for the panel to choose a folder.
struct Desk {
    fixture: Fixture,
    /// Another folder, with the name `out`.
    out: PathBuf,
    /// Where the files are that went to the Trash.
    trash: PathBuf,
    _others: TempDir,
    /// What the panel said, and what answers it.
    asked: Arc<Mutex<Vec<(PathBuf, String, Answer)>>>,
    /// Files with this in their name cannot go to the Trash, for this reason.
    refused: Arc<Mutex<Option<(String, String)>>>,
    /// How many files were to go to the Trash.
    tries: Arc<AtomicUsize>,
}

impl Desk {
    fn new(fixture: Fixture) -> Self {
        let others = tempfile::tempdir().unwrap();
        // The app knows a Trash by its name, which is another one on Windows.
        let trash = if cfg!(windows) {
            "$Recycle.Bin"
        } else {
            ".Trash"
        };
        let (out, trash) = (others.path().join("out"), others.path().join(trash));
        fs::create_dir(&out).unwrap();
        fs::create_dir(&trash).unwrap();
        Self {
            fixture,
            out,
            trash,
            _others: others,
            asked: Arc::default(),
            refused: Arc::default(),
            tries: Arc::default(),
        }
    }

    fn with(names: &[&str]) -> Self {
        Self::new(Fixture::with(names))
    }

    fn config(&self) -> Config {
        let mut config = self.fixture.window_config();
        let folder = self.fixture.config.path();
        config.library.journal = Some(folder.join("file-work.jsonl"));
        let (trash, refused) = (self.trash.clone(), Arc::clone(&self.refused));
        let tries = Arc::clone(&self.tries);
        config.library.trash = TrashCan::new(move |file| {
            tries.fetch_add(1, Ordering::SeqCst);
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            if let Some((part, reason)) = &*refused.lock().unwrap()
                && name.contains(part)
            {
                return Err(reason.clone());
            }
            let place = trash.join(name);
            assert!(!place.exists());
            fs::rename(file, &place).unwrap();
            Ok(place)
        });
        let asked = Arc::clone(&self.asked);
        config.choose_target = Arc::new(move |start, text, chosen| {
            asked.lock().unwrap().push((start, text.to_owned(), chosen));
        });
        config
    }

    #[track_caller]
    fn window(&self, count: usize) -> Window {
        self.window_of(count, 900.0, 600.0, 1.0)
    }

    #[track_caller]
    fn window_of(&self, count: usize, width: f32, height: f32, scale: f32) -> Window {
        let window = Window::new(self.config(), vec2(width, height), scale);
        self.opened(window, count)
    }

    #[track_caller]
    fn window_with(&self, config: Config, count: usize) -> Window {
        self.opened(Window::new(config, vec2(900.0, 600.0), 1.0), count)
    }

    #[track_caller]
    fn opened(&self, mut window: Window, count: usize) -> Window {
        window.app().settings.thumbnail_size = 130.0;
        window.app().open(self.fixture.folder.path().to_owned());
        window.until("the photos", |app| all_read(app, count));
        std::thread::sleep(Duration::from_millis(350));
        window.harness.run_ok();
        window
    }

    #[track_caller]
    fn answer(&self, window: &mut Window, folder: Option<&Path>) {
        let (_, _, chosen) = self.asked.lock().unwrap().remove(0);
        chosen(folder.map(Path::to_owned));
        window.harness.run_steps(3);
    }

    fn names(&self) -> Vec<String> {
        names(self.fixture.folder.path())
    }

    fn refuse(&self, part: &str, reason: &str) {
        *self.refused.lock().unwrap() = Some((part.into(), reason.into()));
    }
}

fn all_read(app: &CullerApp, count: usize) -> bool {
    app.library.progress() == (count, count)
        && (app.library.photos().iter()).all(|photo| app.library.is_read(photo.id))
}

fn names(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = names.collect();
    names.sort();
    names
}

fn has(window: &Window, text: &str) -> bool {
    window.harness.query_all_by_label_contains(text).count() > 0
}

/// What is said, for a test that fails.
#[track_caller]
fn assert_has(window: &Window, text: &str) {
    let labels = window.harness.query_all_by_label_contains("");
    let labels: Vec<_> = labels.map(|it| it.accesskit_node().label()).collect();
    assert!(has(window, text), "no “{text}” in {labels:#?}");
}

fn has_button(window: &Window, name: &str) -> bool {
    let mut buttons = window.harness.query_all_by_role(Role::Button);
    buttons.any(|button| button.accesskit_node().label().as_deref() == Some(name))
}

#[track_caller]
fn click_button(window: &mut Window, name: &str) {
    window.harness.run_steps(30);
    window
        .harness
        .get_by_role_and_label(Role::Button, name)
        .click();
    window.harness.run_steps(3);
}

#[track_caller]
fn until_button(window: &mut Window, name: &str) {
    let start = Instant::now();
    let is_ready = |window: &Window| {
        let button = window.harness.query_by_role_and_label(Role::Button, name);
        button.is_some_and(|button| !button.accesskit_node().is_disabled())
    };
    while !is_ready(window) {
        if start.elapsed() > LIMIT {
            assert_has(window, name);
            panic!("{name} stays off");
        }
        window.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[track_caller]
fn until_done(window: &mut Window) {
    window.until("the start and the end", |app| {
        !app.is_file_dialog_open() && !app.library.is_working_on_files()
    });
    window.harness.run_steps(6);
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

fn click_at(window: &mut Window, pos: Pos2, button: PointerButton) {
    window.harness.run_steps(30);
    window.harness.hover_at(pos);
    window.harness.run_steps(2);
    for pressed in [true, false] {
        let modifiers = Modifiers::NONE;
        window.harness.event(Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers,
        });
        window.harness.run_steps(1);
    }
    window.harness.run_steps(4);
}

fn cell(window: &Window, photo: &str) -> Rect {
    let mut cells = window.harness.get_all_by_role(Role::ListBoxOption);
    let is_it = |cell: &egui_kittest::Node| {
        let label = cell.accesskit_node().label();
        label.is_some_and(|label| label.starts_with(&format!("{photo}.")))
    };
    cells.find(is_it).expect("the cell").rect()
}

/// Opens the menu of a photo and takes this entry.
#[track_caller]
fn choose(window: &mut Window, photo: &str, entry: &str) {
    let at = cell(window, photo).center();
    click_at(window, at, PointerButton::Secondary);
    window.harness.get_by_label_contains(entry).click();
    window.harness.run_steps(3);
}

fn trash(window: &mut Window) {
    window.press_with(CMD, Key::Backspace);
    window.harness.run_steps(3);
}

fn copied(window: &Window) -> Option<String> {
    let commands = &window.harness.output().platform_output.commands;
    commands.iter().find_map(|command| match command {
        OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    })
}

fn is_disabled(window: &Window, name: &str) -> bool {
    let button = window.harness.get_by_role_and_label(Role::Button, name);
    button.accesskit_node().is_disabled()
}

fn rejected(fixture: &Fixture, name: &str) {
    fixture.write(name, sidecar(r#"xmp:Rating="-1""#));
}

fn selected_ids(window: &mut Window) -> Vec<PhotoId> {
    window.app().selection.ids()
}

/// `a` is a pair with a sidecar.
fn four() -> Desk {
    let desk = Desk::with(&["a.jpg", "b.jpg", "c.jpg", "d.jpg"]);
    desk.fixture.write("a.cr3", "a raw file");
    desk.fixture.write("a.xmp", sidecar(r#"xmp:Rating="4""#));
    desk
}

#[test]
fn the_menu_moves_the_selection_to_the_chosen_folder_and_undo_brings_it_back() {
    let desk = four();
    let before = desk.names();
    let mut window = desk.window(4);
    select(&mut window, &["a", "b"]);
    choose(&mut window, "a", "Move to…");
    assert!(window.app().is_file_dialog_open());
    {
        let asked = desk.asked.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].1, "Choose the folder to move 2 photos to.");
        assert_eq!(asked[0].0, desk.fixture.folder.path());
    }
    // Until there is a folder, there is nothing to confirm.
    assert!(!has_button(&window, "Move 2 photos"));
    desk.answer(&mut window, Some(&desk.out));
    until_button(&mut window, "Move 2 photos");
    assert_has(&window, "“out”");
    assert_has(&window, "4 files");
    assert_eq!(desk.names(), before);
    click_button(&mut window, "Move 2 photos");
    until_done(&mut window);
    assert_eq!(names(&desk.out), ["a.cr3", "a.jpg", "a.xmp", "b.jpg"]);
    assert_eq!(desk.names(), ["c.jpg", "d.jpg"]);
    assert_has(&window, "2 photos moved.");
    window.harness.run_steps(60);
    window.click("Undo");
    until_done(&mut window);
    assert_eq!(desk.names(), before);
    assert_eq!(names(&desk.out), [""; 0]);
}

#[test]
fn copying_leaves_the_photos_and_the_next_choice_begins_in_the_last_folder() {
    let desk = four();
    let before = desk.names();
    let mut window = desk.window(4);
    select(&mut window, &["c"]);
    choose(&mut window, "c", "Copy to…");
    assert_eq!(
        desk.asked.lock().unwrap()[0].1,
        "Choose the folder to copy 1 photo to."
    );
    desk.answer(&mut window, Some(&desk.out));
    until_button(&mut window, "Copy 1 photo");
    // There is nothing beside the photo to tell.
    assert!(!has(&window, "files"));
    click_button(&mut window, "Copy 1 photo");
    until_done(&mut window);
    assert_eq!(names(&desk.out), ["c.jpg"]);
    assert_eq!(desk.names(), before);
    assert_has(&window, "1 photo copied.");
    choose(&mut window, "c", "Copy to…");
    assert_eq!(desk.asked.lock().unwrap()[0].0, desk.out);
}

#[test]
fn all_photos_that_the_filter_shows_go_if_the_user_says_so() {
    let desk = four();
    for name in ["b", "c"] {
        desk.fixture
            .write(&format!("{name}.xmp"), sidecar(r#"xmp:Rating="4""#));
    }
    let mut window = desk.window(4);
    window.filter_by(&[(Section::Ratings, Value::Stars(4))]);
    window.harness.run_steps(5);
    assert_eq!(window.shown(), ["a", "b", "c"]);
    select(&mut window, &["b"]);
    choose(&mut window, "b", "Move to…");
    desk.answer(&mut window, Some(&desk.out));
    until_button(&mut window, "Move 1 photo");
    window.click("All 3 photos that the filter shows");
    until_button(&mut window, "Move 3 photos");
    // What the filter shows later is something else.
    window.filter_by(&[]);
    window.harness.run_steps(5);
    click_button(&mut window, "Move 3 photos");
    until_done(&mut window);
    assert_eq!(desk.names(), ["d.jpg"]);
}

#[test]
fn the_photos_are_those_of_the_moment_of_the_command() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["b"]);
    choose(&mut window, "b", "Move to…");
    select(&mut window, &["c", "d"]);
    window.filter_by(&[(Section::Ratings, Value::Stars(4))]);
    desk.answer(&mut window, Some(&desk.out));
    until_button(&mut window, "Move 1 photo");
    click_button(&mut window, "Move 1 photo");
    until_done(&mut window);
    assert_eq!(names(&desk.out), ["b.jpg"]);
}

#[test]
fn a_folder_that_is_not_chosen_moves_nothing() {
    let desk = four();
    let before = desk.names();
    let mut window = desk.window(4);
    select(&mut window, &["b"]);
    choose(&mut window, "b", "Move to…");
    desk.answer(&mut window, None);
    assert!(!window.app().is_file_dialog_open());

    choose(&mut window, "b", "Move to…");
    click_button(&mut window, "Cancel");
    assert!(!window.app().is_file_dialog_open());
    // The answer is for a window that is closed, and not for the next one.
    choose(&mut window, "c", "Copy to…");
    desk.answer(&mut window, Some(&desk.out));
    window.harness.run_steps(20);
    assert!(!has(&window, "“out”"));
    window.press(Key::Escape);
    assert!(!window.app().is_file_dialog_open());
    assert_eq!(desk.names(), before);
    assert_eq!(names(&desk.out), [""; 0]);
}

#[test]
fn the_user_can_choose_another_folder() {
    let desk = four();
    let other = desk.out.with_file_name("other");
    fs::create_dir(&other).unwrap();
    let mut window = desk.window(4);
    select(&mut window, &["b"]);
    choose(&mut window, "b", "Move to…");
    desk.answer(&mut window, Some(&desk.out));
    until_button(&mut window, "Move 1 photo");
    click_button(&mut window, "Choose another folder…");
    desk.answer(&mut window, None);
    until_button(&mut window, "Move 1 photo");
    assert_has(&window, "“out”");
    click_button(&mut window, "Choose another folder…");
    desk.answer(&mut window, Some(&other));
    until_button(&mut window, "Move 1 photo");
    click_button(&mut window, "Move 1 photo");
    until_done(&mut window);
    assert_eq!(names(&other), ["b.jpg"]);
}

/// Opens the dialog for all four photos, with `a.jpg` and `b.jpg` in the way.
fn clashing(desk: &Desk) -> Window {
    fs::write(desk.out.join("a.jpg"), "another a").unwrap();
    fs::write(desk.out.join("b.jpg"), "another b").unwrap();
    let mut window = desk.window(4);
    window.press_with(CMD, Key::A);
    choose(&mut window, "a", "Move to…");
    desk.answer(&mut window, Some(&desk.out));
    until_button(&mut window, "Skip 2 photos");
    assert_has(
        &window,
        "2 photos have a name that is already taken in “out”.",
    );
    assert!(!has_button(&window, "Move 4 photos"));
    window
}

fn assert_untouched(desk: &Desk) {
    let read = |name: &str| fs::read_to_string(desk.out.join(name)).unwrap();
    assert_eq!(
        (read("a.jpg"), read("b.jpg")),
        ("another a".into(), "another b".into())
    );
}

#[test]
fn photos_whose_name_is_taken_can_be_skipped() {
    let desk = four();
    let mut window = clashing(&desk);
    click_button(&mut window, "Skip 2 photos");
    until_done(&mut window);
    assert_eq!(names(&desk.out), ["a.jpg", "b.jpg", "c.jpg", "d.jpg"]);
    assert_eq!(desk.names(), ["a.cr3", "a.jpg", "a.xmp", "b.jpg"]);
    assert_untouched(&desk);
    assert_has(&window, "2 of 4 photos moved. 2 were not.");
    assert_has(&window, "“b.jpg” was not moved: ");
}

#[test]
fn photos_whose_name_is_taken_can_get_a_number() {
    let desk = four();
    let mut window = clashing(&desk);
    click_button(&mut window, "Add a number");
    until_done(&mut window);
    assert_eq!(names(&desk.out).len(), 8);
    assert_eq!(desk.names(), [""; 0]);
    assert_untouched(&desk);
    assert_has(&window, "4 photos moved.");
}

#[test]
fn cancel_leaves_photos_whose_name_is_taken() {
    let desk = four();
    let before = desk.names();
    let mut window = clashing(&desk);
    click_button(&mut window, "Cancel");
    assert!(!window.app().is_file_dialog_open());
    window.harness.run_steps(20);
    assert_eq!(desk.names(), before);
    assert_untouched(&desk);
}

#[test]
fn the_trash_asks_and_no_key_answers() {
    let desk = four();
    let before = desk.names();
    let mut window = desk.window(4);
    select(&mut window, &["a", "b"]);
    trash(&mut window);
    until_button(&mut window, "Move to Trash");
    assert_has(&window, "Move 2 photos to the Trash?");
    let folder = desk.fixture.folder.path().file_name().unwrap();
    assert_has(&window, &format!("“{}”", folder.to_string_lossy()));
    assert_has(&window, "4 files");
    for key in [Key::Backspace, Key::Enter, Key::Space, Key::Delete] {
        window.press(key);
        window.press_with(CMD, key);
        window.harness.run_steps(5);
        assert!(window.app().is_file_dialog_open(), "{key:?}");
    }
    assert_eq!(desk.names(), before);
    window.press(Key::Escape);
    assert!(!window.app().is_file_dialog_open());
    trash(&mut window);
    until_button(&mut window, "Move to Trash");
    click_button(&mut window, "Move to Trash");
    until_done(&mut window);
    assert_eq!(names(&desk.trash), ["a.cr3", "a.jpg", "a.xmp", "b.jpg"]);
    assert_eq!(desk.names(), ["c.jpg", "d.jpg"]);
    assert_has(&window, "2 photos moved to the Trash.");
    window.press_with(CMD, Key::Z);
    until_done(&mut window);
    assert_eq!(desk.names(), before);
}

#[test]
fn a_held_key_opens_the_question_once() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["b"]);
    let key = |repeat| Event::Key {
        key: Key::Backspace,
        physical_key: None,
        pressed: true,
        repeat,
        modifiers: CMD,
    };
    let events = [key(false), key(true), key(false), key(true)];
    window.harness.input_mut().events.extend(events);
    window.harness.run_steps(10);
    until_button(&mut window, "Move to Trash");
    click_button(&mut window, "Cancel");
    window.harness.input_mut().events.push(key(true));
    window.harness.run_steps(3);
    assert!(!window.app().is_file_dialog_open());
    assert_eq!(desk.names().len(), 6);
}

/// These keys, all in one frame.
fn together(window: &mut Window, keys: &[(Modifiers, Key)]) {
    let events = keys.iter().map(|&(modifiers, key)| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    });
    window.harness.input_mut().events.extend(events);
    window.harness.run_steps(3);
}

const NONE: Modifiers = Modifiers::NONE;

#[test]
fn keys_after_those_for_the_trash_rate_nothing() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["b"]);
    together(&mut window, &[(CMD, Key::Backspace), (NONE, Key::Num3)]);
    assert!(window.app().is_file_dialog_open());
    assert_eq!(window.rating("b"), None);
}

#[test]
fn a_photo_that_was_not_highlighted_yet_is_not_put_in_question() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["b"]);
    together(&mut window, &[(NONE, Key::N), (CMD, Key::Backspace)]);
    assert_eq!(window.selected(), ["c"]);
    assert!(!window.app().is_file_dialog_open());
}

#[test]
fn a_new_sidecar_goes_to_the_trash_with_its_photo() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["b", "c"]);
    together(&mut window, &[(NONE, Key::X), (CMD, Key::Backspace)]);
    until_button(&mut window, "Move to Trash");
    assert_has(&window, "4 files");
    click_button(&mut window, "Move to Trash");
    until_done(&mut window);
    assert_eq!(names(&desk.trash), ["b.jpg", "b.xmp", "c.jpg", "c.xmp"]);
}

#[test]
fn a_transfer_asks_about_the_photos_hidden_in_a_stack() {
    let desk = Desk::new(burst());
    let mut window = desk.window(4);
    let ids = [window.id("b")];
    window
        .app()
        .transfer(ids.into(), desk.out.clone(), How::Move);
    until_button(&mut window, "Move 1 photo");
    window.harness.run_steps(20);
    assert!(window.app().is_file_dialog_open());
    click_button(&mut window, "Include them");
    until_button(&mut window, "Move 3 photos");
    window.harness.run_steps(20);
    assert_eq!(names(&desk.out), [""; 0]);
    click_button(&mut window, "Move 3 photos");
    until_done(&mut window);
    assert_eq!(names(&desk.out), ["b.jpg", "c.jpg", "d.jpg"]);
}

#[test]
fn a_question_that_has_become_needless_starts_nothing() {
    let desk = four();
    desk.fixture.write("b.xmp", sidecar(LIGHTROOM));
    let mut window = desk.window(4);
    let ids = [window.id("b"), window.id("c")];
    window
        .app()
        .transfer(ids.into(), desk.out.clone(), How::Move);
    until_button(&mut window, "Move 2 photos");
    fs::remove_file(desk.fixture.path("b.jpg")).unwrap();
    until_button(&mut window, "Move 1 photo");
    window.harness.run_steps(20);
    assert_eq!(names(&desk.out), [""; 0]);
    assert!(window.app().is_file_dialog_open());
}

#[test]
fn a_question_mark_typed_after_the_keys_opens_no_sheet_over_the_question() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["b"]);
    let key = |key, modifiers| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let events = [
        key(Key::Backspace, CMD),
        key(Key::Questionmark, Modifiers::SHIFT),
        Event::Text("?".into()),
    ];
    window.harness.input_mut().events.extend(events);
    window.harness.run_steps(5);
    assert!(window.app().is_file_dialog_open());
    assert!(
        window
            .harness
            .query_by_label("Keyboard shortcuts")
            .is_none()
    );
}

#[test]
fn a_click_right_when_the_question_appears_trashes_nothing() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["b"]);
    trash(&mut window);
    until_button(&mut window, "Move to Trash");
    let button = window
        .harness
        .get_by_role_and_label(Role::Button, "Move to Trash");
    let at = button.rect().center();
    click_button(&mut window, "Cancel");
    window.harness.run_steps(30);
    window.harness.hover_at(at);
    window.harness.key_press_modifiers(CMD, Key::Backspace);
    let start = Instant::now();
    // Until the plan is there, a click does nothing anyway.
    while !has(&window, "“b.jpg” from") || has(&window, "Looking at the files…") {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
    }
    // Each frame of a test takes a quarter of a second.
    let click = [true, false].map(|pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    });
    window.harness.input_mut().events.extend(click);
    window.harness.step();
    window.harness.run_steps(40);
    assert_eq!(names(&desk.trash), [""; 0]);
    assert!(window.app().is_file_dialog_open());
    // The files are looked at first, which can take longer than these frames.
    until_button(&mut window, "Move to Trash");
    click_at(&mut window, at, PointerButton::Primary);
    until_done(&mut window);
    assert_eq!(names(&desk.trash), ["b.jpg"]);
}

#[test]
fn rejects_go_to_the_trash_with_those_that_are_not_shown() {
    let desk = four();
    rejected(&desk.fixture, "b.xmp");
    rejected(&desk.fixture, "c.xmp");
    let mut window = desk.window(4);
    window.filter_by(&[(Section::Ratings, Value::Stars(4))]);
    window.harness.run_steps(5);
    choose(&mut window, "a", "Move 2 rejects to Trash…");
    until_button(&mut window, "Move to Trash");
    assert_has(&window, "Move 2 rejects to the Trash?");
    assert_has(&window, "2 of them are not shown now");
    click_button(&mut window, "Move to Trash");
    until_done(&mut window);
    assert_eq!(names(&desk.trash), ["b.jpg", "b.xmp", "c.jpg", "c.xmp"]);
    assert_eq!(desk.names(), ["a.cr3", "a.jpg", "a.xmp", "d.jpg"]);
}

#[test]
fn rejects_that_the_filter_for_blurred_photos_hides_are_told_and_can_be_left_out() {
    for leaves_out in [false, true] {
        let fixture = Fixture::new();
        for (name, blur) in [("a", 0.3), ("b", 3.0), ("c", 3.0), ("d", 0.3)] {
            fixture.write(&format!("{name}.jpg"), sharp::discs(blur));
        }
        let desk = Desk::new(fixture);
        rejected(&desk.fixture, "a.xmp");
        rejected(&desk.fixture, "b.xmp");
        let mut window = desk.window(4);
        window.filter_by(&[(Section::Sharpness, Value::Sharpness(Sharpness::Blurred))]);
        window.until("the blurred ones", |app| app.selection.visible().len() == 2);
        window.harness.run_steps(5);
        assert_eq!(window.shown(), ["b", "c"]);
        choose(&mut window, "c", "Move 2 rejects to Trash…");
        until_button(&mut window, "Move to Trash");
        assert_has(&window, "Move 2 rejects to the Trash?");
        assert_has(&window, "1 of them is not shown now");
        let mut expected = vec!["a.jpg", "a.xmp", "b.jpg", "b.xmp"];
        if leaves_out {
            click_button(&mut window, "Leave it out");
            until_button(&mut window, "Move to Trash");
            assert_has(&window, "Move 1 reject to the Trash?");
            expected.drain(..2);
        }
        click_button(&mut window, "Move to Trash");
        until_done(&mut window);
        assert_eq!(names(&desk.trash), expected);
        window.until("the rest", |app| app.selection.visible().len() == 1);
        assert_eq!(window.shown(), ["c"]);
    }
}

#[test]
fn rejects_that_are_not_shown_can_be_left_out() {
    let desk = Desk::new(burst());
    rejected(&desk.fixture, "a.xmp");
    rejected(&desk.fixture, "c.xmp");
    let mut window = desk.window(4);
    choose(&mut window, "a", "Move 2 rejects to Trash…");
    until_button(&mut window, "Move to Trash");
    assert_has(&window, "1 of them is not shown now");
    click_button(&mut window, "Leave it out");
    until_button(&mut window, "Move to Trash");
    assert_has(&window, "Move 1 reject to the Trash?");
    click_button(&mut window, "Move to Trash");
    until_done(&mut window);
    assert_eq!(names(&desk.trash), ["a.jpg", "a.xmp"]);
}

/// Rates a photo that was rejected, in a sidecar of the same size.
fn not_rejected(fixture: &Fixture, name: &str) {
    let before = fs::read_to_string(fixture.path(name)).unwrap();
    let after = before.replace("\"-1\"", "\" 3\"");
    assert_ne!(after, before);
    fixture.write(name, after);
}

#[test]
fn a_photo_that_is_no_longer_rejected_stays() {
    for (is_same_size, then) in [(true, "b.xmp"), (false, "b.xmp"), (false, "c.xmp")] {
        let desk = four();
        rejected(&desk.fixture, "b.xmp");
        rejected(&desk.fixture, "c.xmp");
        let mut window = desk.window(4);
        choose(&mut window, "a", "Move 2 rejects to Trash…");
        until_button(&mut window, "Move to Trash");
        match is_same_size {
            true => not_rejected(&desk.fixture, then),
            false => {
                let text = r#"xmp:Rating="3" xmp:Label="Red""#;
                desk.fixture.write(then, sidecar(text));
            }
        }
        window.until_text("Move 1 reject to the Trash?");
        window.harness.run_steps(30);
        until_button(&mut window, "Move to Trash");
        assert_eq!(names(&desk.trash), [""; 0]);
        click_button(&mut window, "Move to Trash");
        until_done(&mut window);
        let other = if then == "b.xmp" { "c" } else { "b" };
        let gone = [format!("{other}.jpg"), format!("{other}.xmp")];
        assert_eq!(names(&desk.trash), gone);
    }
}

/// Some apps write the rating into the photo, in place.
#[test]
fn a_reject_whose_photo_another_app_has_just_rated_stays() {
    let rated = |stars: &str| {
        let photo = jpeg(&RgbImage::from_pixel(60, 40, Rgb([90, 60, 30])), None);
        with_xmp(&photo, &sidecar(&format!(r#"xmp:Rating="{stars}""#)))
    };
    let (reject, three) = (rated("-1"), rated(" 3"));
    assert_eq!(reject.len(), three.len());
    for is_after in [false, true] {
        let desk = four();
        for name in ["b.jpg", "c.jpg"] {
            desk.fixture.write(name, &reject);
        }
        let mut config = desk.config();
        let (trash, now) = (desk.trash.clone(), three.clone());
        let other = desk.fixture.path("c.jpg");
        config.library.trash = TrashCan::new(move |file| {
            // The second one is rated while the first one goes.
            if is_after && file.ends_with("b.jpg") {
                fs::write(&other, &now).unwrap();
            }
            let place = trash.join(file.file_name().unwrap());
            fs::rename(file, &place).unwrap();
            Ok(place)
        });
        let mut window = desk.window_with(config, 4);
        choose(&mut window, "a", "Move 2 rejects to Trash…");
        until_button(&mut window, "Move to Trash");
        window.harness.run_steps(30);
        let button = window
            .harness
            .get_by_role_and_label(Role::Button, "Move to Trash");
        button.click();
        if !is_after {
            // There is no time to notice it before the click arrives.
            desk.fixture.write("c.jpg", &three);
        }
        window.harness.step();
        until_done(&mut window);
        assert_eq!(names(&desk.trash), ["b.jpg"]);
        assert_eq!(fs::read(desk.fixture.path("c.jpg")).unwrap(), three);
        let line = "“c.jpg” was not moved to the Trash: it was changed by another app.";
        assert_has(&window, line);
        assert_has(&window, "1 of 2 photos moved to the Trash. 1 was not.");
    }
}

#[test]
fn when_no_photo_is_rejected_any_more_the_question_goes_and_says_so() {
    let desk = four();
    rejected(&desk.fixture, "b.xmp");
    let mut window = desk.window(4);
    choose(&mut window, "a", "Move 1 reject to Trash…");
    until_button(&mut window, "Move to Trash");
    not_rejected(&desk.fixture, "b.xmp");
    window.until("the end", |app| !app.is_file_dialog_open());
    window.harness.run_steps(3);
    assert_has(&window, "none of these photos is rejected any more");
    assert_eq!(names(&desk.trash), [""; 0]);
}

#[test]
fn a_photo_that_is_no_longer_rejected_when_the_ratings_are_saved_stays() {
    let desk = four();
    rejected(&desk.fixture, "b.xmp");
    rejected(&desk.fixture, "c.xmp");
    // No sidecar can be written there.
    fs::create_dir(desk.fixture.path("d.xmp")).unwrap();
    let mut config = desk.config();
    config.library.sidecar_retry = Duration::from_secs(8);
    let mut window = desk.window_with(config, 4);
    select(&mut window, &["d"]);
    window.press(Key::Num4);
    std::thread::sleep(Duration::from_millis(400));
    window.harness.run_steps(5);
    assert_eq!(window.app().library.pending_saves(), 1);
    window.click(MENU);
    window.harness.run_steps(3);
    window.click("Move 2 rejects to Trash…");
    window.until_text("Saving the ratings…");
    not_rejected(&desk.fixture, "b.xmp");
    window.until_text("Move 1 reject to the Trash?");
    assert_has(&window, "Saving the ratings…");
    fs::remove_dir(desk.fixture.path("d.xmp")).unwrap();
    until_button(&mut window, "Move to Trash");
    click_button(&mut window, "Move to Trash");
    until_done(&mut window);
    assert_eq!(names(&desk.trash), ["c.jpg", "c.xmp"]);
}

#[test]
fn a_photo_that_is_no_longer_rejected_after_others_were_left_out_stays() {
    let desk = four();
    let red = r#"xmp:Rating="-1" xmp:Label="Red""#;
    for name in ["a.xmp", "b.xmp"] {
        desk.fixture.write(name, sidecar(red));
    }
    rejected(&desk.fixture, "c.xmp");
    let mut window = desk.window(4);
    window.filter_by(&[(Section::Labels, Value::Label(Label::Red))]);
    window.harness.run_steps(5);
    choose(&mut window, "a", "Move 3 rejects to Trash…");
    until_button(&mut window, "Move to Trash");
    click_button(&mut window, "Leave it out");
    window.until_text("Move 2 rejects to the Trash?");
    not_rejected(&desk.fixture, "a.xmp");
    window.until_text("Move 1 reject to the Trash?");
    // The one that was left out does not take its place.
    not_rejected(&desk.fixture, "b.xmp");
    window.until("the end", |app| !app.is_file_dialog_open());
    window.harness.run_steps(3);
    assert_has(&window, "none of these photos is rejected any more");
    assert_eq!(names(&desk.trash), [""; 0]);
}

#[test]
fn rejects_that_are_not_shown_are_told_right_above_the_buttons() {
    let desk = four();
    let red = r#"xmp:Rating="-1" xmp:Label="Red""#;
    desk.fixture.write("a.xmp", sidecar(red));
    rejected(&desk.fixture, "c.xmp");
    desk.fixture
        .write("b.xmp", sidecar(&format!(r#"xmp:Rating="-1" {LIGHTROOM}"#)));
    let mut window = desk.window(4);
    window.filter_by(&[(Section::Labels, Value::Label(Label::Red))]);
    window.harness.run_steps(5);
    choose(&mut window, "a", "Move 3 rejects to Trash…");
    until_button(&mut window, "Move to Trash");
    let find = |text: &str| {
        let text = window.harness.get_by_label_contains(text);
        text.rect()
    };
    let line = find("2 of them are not shown now");
    let button = find("Cancel");
    assert!(line.top() > find("been in Lightroom").bottom());
    assert!((0.0..24.0).contains(&(button.top() - line.bottom())));
    // The way out is beside the button that they would go with.
    assert_eq!(find("Leave them out").center().y, button.center().y);
}

#[test]
fn without_rejects_there_is_nothing_to_trash() {
    let desk = four();
    let mut window = desk.window(4);
    let at = cell(&window, "a").center();
    click_at(&mut window, at, PointerButton::Secondary);
    assert!(is_disabled(&window, "Move rejects to Trash…"));
}

#[test]
fn a_drive_without_a_trash_keeps_everything() {
    let desk = four();
    let before = desk.names();
    desk.refuse("", culler_app::files::NO_TRASH);
    let mut window = desk.window(4);
    select(&mut window, &["a", "b", "c"]);
    trash(&mut window);
    until_button(&mut window, "Move to Trash");
    click_button(&mut window, "Move to Trash");
    until_done(&mut window);
    assert_has(&window, NO_TRASH);
    assert_eq!(desk.names(), before);
    // No other file is tried in vain, and there is one line for all of them.
    assert_eq!(desk.tries.load(Ordering::SeqCst), 1);
    assert_has(&window, "3 photos were not moved to the Trash: ");
}

#[test]
fn what_failed_stays_on_screen_with_reasons_and_names_to_copy() {
    let desk = four();
    desk.refuse("b.jpg", "“b.jpg” is in use.");
    let mut window = desk.window(4);
    window.press_with(CMD, Key::A);
    trash(&mut window);
    until_button(&mut window, "Move to Trash");
    click_button(&mut window, "Move to Trash");
    until_done(&mut window);
    window.harness.run_steps(300);
    assert_has(&window, "3 of 4 photos moved to the Trash. 1 was not.");
    assert_has(
        &window,
        "“b.jpg” was not moved to the Trash: “b.jpg” is in use.",
    );
    window.harness.get_by_label("Copy names").click();
    let copied = (0..4).find_map(|_| {
        window.harness.step();
        copied(&window)
    });
    assert_eq!(copied.as_deref(), Some("b.jpg"));
    window.harness.run_steps(60);
    window.click("Undo");
    until_done(&mut window);
    assert_eq!(desk.names().len(), 6);
}

/// A pair is rated, and after some of its files the Trash neither takes nor gives
/// anything. What is left of it is rated in the filmstrip, and then all is put right.
#[test]
fn half_a_pair_from_the_trash_keeps_its_rating_in_the_filmstrip() {
    let mut halves = 0;
    for count in 1..3 {
        for is_rated_again in [false, true] {
            let desk = four();
            let before = desk.names();
            let mut config = desk.config();
            let (place, taken) = (desk.trash.clone(), AtomicUsize::new(0));
            config.library.trash = TrashCan::new(move |file| {
                if taken.fetch_add(1, Ordering::SeqCst) == count {
                    set_access(&place, 0o500);
                    return Err("It is in use.".to_owned());
                }
                let to = place.join(file.file_name().unwrap());
                fs::rename(file, &to).unwrap();
                Ok(to)
            });
            let mut window = desk.window_with(config, 4);
            window.click("Filmstrip");
            select(&mut window, &["a"]);
            window.press(Key::Num5);
            trash(&mut window);
            until_button(&mut window, "Move to Trash");
            click_button(&mut window, "Move to Trash");
            window.until("the leftover", |app| app.library.leftover().is_some());
            let left = desk.names();
            let is_half = left.contains(&"a.cr3".into()) != left.contains(&"a.jpg".into());
            halves += usize::from(is_half);
            let mut stars = 5;
            if is_half {
                window.app().library.refocused();
                window.until("the half", |app| app.selection.visible().len() == 4);
                // The user has gone on to the next photo.
                assert_eq!(window.selected(), ["b"]);
                if is_rated_again {
                    window.press(Key::ArrowLeft);
                    assert_eq!(window.selected(), ["a"]);
                    window.press(Key::Num3);
                    stars = 3;
                }
            }
            set_access(&desk.trash, 0o700);
            // It is noticed without a click, too.
            if window.app().library.leftover().is_some() {
                window.app().library.repair_files();
            }
            window.until("the repair", |app| {
                app.library.leftover().is_none() && app.library.pending_saves() == 0
            });
            let data = fs::read(desk.fixture.path("a.xmp")).unwrap();
            let on_disk = culler_xmp::parse(&data).unwrap().rating;
            let told = window.app().library.errors().to_vec();
            assert_eq!(
                on_disk,
                Some(Rating::Stars(stars)),
                "{count} {is_rated_again} {is_half}: left {left:?}, now {:?}, told {told:?}, \
                 unsaved {:?}",
                desk.names(),
                window.app().library.unsaved().len()
            );
            assert_eq!(desk.names(), before, "{count}");
            window.until("the list", |app| app.selection.visible().len() == 4);
            // The disk has it already. The window follows.
            window.until("the rating", |app| {
                let mut photos = app.library.photos().iter();
                photos.any(|photo| photo.xmp.rating == Some(Rating::Stars(stars)))
            });
            window.harness.run_steps(6);
            assert_eq!(window.rating("a"), Some(Rating::Stars(stars)));
            for name in ["b", "c", "d"] {
                assert_eq!(window.rating(name), None);
            }
        }
    }
    assert!(halves > 0);
}

/// Rated in the filmstrip right before, and again when the next photo is on screen.
#[test]
fn a_pair_comes_back_from_the_trash_to_the_filmstrip_with_its_rating() {
    let desk = four();
    let before = desk.names();
    let mut window = desk.window(4);
    window.click("Filmstrip");
    select(&mut window, &["a"]);
    window.press(Key::Num5);
    trash(&mut window);
    until_button(&mut window, "Move to Trash");
    click_button(&mut window, "Move to Trash");
    until_done(&mut window);
    assert_eq!(names(&desk.trash), ["a.cr3", "a.jpg", "a.xmp"]);
    assert_eq!(window.selected(), ["b"]);
    window.app().run(Command::Undo);
    until_done(&mut window);
    window.until("the photo", |app| app.selection.visible().len() == 4);
    assert_eq!(desk.names(), before);
    let data = fs::read(desk.fixture.path("a.xmp")).unwrap();
    let on_disk = culler_xmp::parse(&data).unwrap().rating;
    assert_eq!(on_disk, Some(Rating::Stars(5)));
    window.until("the rating", |app| {
        let mut photos = app.library.photos().iter();
        photos.any(|photo| photo.xmp.rating == Some(Rating::Stars(5)))
    });
    assert_eq!(window.rating("a"), Some(Rating::Stars(5)));
    assert_eq!(window.rating("b"), None);
}

/// `a`, and a burst of `b`, `c` and `d`.
fn burst() -> Fixture {
    let fixture = Fixture::new();
    let image = RgbImage::from_pixel(60, 40, Rgb(RED));
    for (name, millis) in [("a", 0), ("b", 9_000), ("c", 9_200), ("d", 9_400)] {
        let bytes = jpeg(&image, Some(Exif::at(millis).bytes()));
        fixture.write(&format!("{name}.jpg"), bytes);
    }
    fixture
}

#[test]
fn a_closed_stack_gives_only_the_photo_it_shows_unless_the_user_says_so() {
    let desk = Desk::new(burst());
    let mut window = desk.window(4);
    assert_eq!(window.shown(), ["a", "b"]);
    select(&mut window, &["b"]);
    trash(&mut window);
    until_button(&mut window, "Move to Trash");
    assert_has(&window, "Move 1 photo to the Trash?");
    assert_has(&window, "2 more are hidden in closed stacks and stay here.");
    click_button(&mut window, "Move to Trash");
    until_done(&mut window);
    assert_eq!(names(&desk.trash), ["b.jpg"]);

    window.harness.run_steps(20);
    assert_eq!(window.shown(), ["a", "c"]);
    select(&mut window, &["c"]);
    choose(&mut window, "c", "Move to…");
    desk.answer(&mut window, Some(&desk.out));
    until_button(&mut window, "Move 1 photo");
    assert_has(
        &window,
        "1 more is hidden in a closed stack and stays here.",
    );
    click_button(&mut window, "Include it");
    until_button(&mut window, "Move 2 photos");
    click_button(&mut window, "Move 2 photos");
    until_done(&mut window);
    assert_eq!(names(&desk.out), ["c.jpg", "d.jpg"]);
}

#[test]
fn photos_known_to_lightroom_are_counted_before_they_go() {
    let desk = four();
    desk.fixture.write("b.xmp", sidecar(LIGHTROOM));
    desk.fixture.write("c.xmp", sidecar(LIGHTROOM));
    let mut window = desk.window(4);
    const NOTE: &str = "have been in Lightroom. Lightroom Classic will report them as missing \
                        until you locate them there.";
    window.press_with(CMD, Key::A);
    trash(&mut window);
    until_button(&mut window, "Move to Trash");
    assert_has(&window, &format!("2 of these photos {NOTE}"));
    click_button(&mut window, "Cancel");

    // A copy is not where Lightroom looks.
    choose(&mut window, "a", "Copy to…");
    desk.answer(&mut window, Some(&desk.out));
    until_button(&mut window, "Copy 4 photos");
    assert!(!has(&window, "Lightroom"));
    click_button(&mut window, "Cancel");

    choose(&mut window, "a", "Move to…");
    desk.answer(&mut window, Some(&desk.out));
    until_button(&mut window, "Move 4 photos");
    assert_has(&window, &format!("2 of these photos {NOTE}"));
    click_button(&mut window, "Move 4 photos");
    until_done(&mut window);
    assert!(!has(&window, "Lightroom"));
    assert!(window.app().library.errors().is_empty());
}

#[test]
fn photos_that_lose_their_corrected_time_are_counted_before_they_go() {
    let desk = Desk::new(burst());
    let inside = desk.fixture.path("inside");
    fs::create_dir(&inside).unwrap();
    let mut window = desk.window(4);
    let folder = desk.fixture.folder.path().to_owned();
    let id = window.id("a");
    let library = &mut window.app().library;
    let camera = library.reading(id).unwrap().camera.clone();
    let correction = Correction::from_seconds(3600).unwrap();
    library.correct_clocks(&folder, &[(camera.clone(), correction)]);
    window.harness.run_steps(5);
    select(&mut window, &["a"]);
    choose(&mut window, "a", "Move to…");
    desk.answer(&mut window, Some(&desk.out));
    until_button(&mut window, "Move 1 photo");
    assert_has(
        &window,
        "1 photo loses its corrected time: the clock correction belongs to the folder it is in.",
    );
    click_button(&mut window, "Cancel");

    // Inside of the folder it still counts.
    choose(&mut window, "a", "Move to…");
    desk.answer(&mut window, Some(&inside));
    until_button(&mut window, "Move 1 photo");
    assert!(!has(&window, "corrected time"));
    click_button(&mut window, "Cancel");
    trash(&mut window);
    until_button(&mut window, "Move to Trash");
    assert!(!has(&window, "corrected time"));
}

#[test]
fn after_a_move_the_focus_is_on_the_next_photo_and_no_key_reaches_it_too_early() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["b"]);
    trash(&mut window);
    until_button(&mut window, "Move to Trash");
    click_button(&mut window, "Move to Trash");
    // In each frame from the start until the photo is gone.
    let start = Instant::now();
    while window.shown().len() == 4 {
        assert!(start.elapsed() < LIMIT);
        window.harness.key_press(Key::X);
        window.harness.step();
    }
    until_done(&mut window);
    assert_eq!(window.selected(), ["c"]);
    assert_eq!(window.rating("c"), None);
    window.press(Key::Num3);
    assert_eq!(window.rating("c"), Some(Rating::Stars(3)));
}

#[test]
fn a_large_photo_is_followed_by_the_next_one() {
    let desk = four();
    for (key, mode) in [(Key::Space, Mode::Loupe), (Key::F, Mode::Loupe)] {
        let mut window = desk.window(4);
        select(&mut window, &["b", "c", "d"]);
        window.press(key);
        window.harness.run_steps(5);
        assert_eq!(window.app().mode, mode);
        let is_full_screen = window.app().is_full_screen();
        trash(&mut window);
        until_button(&mut window, "Move to Trash");
        assert_has(&window, "Move 1 photo to the Trash?");
        click_button(&mut window, "Move to Trash");
        until_done(&mut window);
        assert_eq!(window.app().mode, mode);
        assert_eq!(window.app().is_full_screen(), is_full_screen);
        let trashed = names(&desk.trash);
        assert_eq!(trashed.len(), 1, "{trashed:?}");
        window.press_with(CMD, Key::Z);
        until_done(&mut window);
        assert_eq!(desk.names().len(), 6);
    }
}

/// `a`, and a burst of seven photos from `b` to `h`.
fn long_burst() -> Desk {
    let fixture = Fixture::new();
    let image = RgbImage::from_pixel(60, 40, Rgb(RED));
    for (name, millis) in ["a", "b", "c", "d", "e", "f", "g", "h"].iter().zip(0..) {
        let millis = if millis == 0 { 0 } else { 9_000 + millis * 200 };
        let bytes = jpeg(&image, Some(Exif::at(millis).bytes()));
        fixture.write(&format!("{name}.jpg"), bytes);
    }
    Desk::new(fixture)
}

/// The photo on screen, and what stands on it about its burst.
#[track_caller]
fn assert_on_screen(window: &mut Window, name: &str, count: &str) {
    assert_eq!(window.app().mode, Mode::Loupe);
    assert_eq!(window.selected(), [name]);
    assert_has(window, &format!("Photo {name}.jpg"));
    assert!(window.harness.query_by_label(count).is_some(), "{count}");
}

/// Takes this entry in the menu of the photo that is alone on the screen.
#[track_caller]
fn choose_in_view(window: &mut Window, entry: &str) {
    click_at(window, pos2(400.0, 300.0), PointerButton::Secondary);
    window.harness.get_by_label_contains(entry).click();
    window.harness.run_steps(3);
}

#[test]
fn from_the_large_view_exactly_the_photo_on_screen_goes_also_a_hidden_one() {
    for way in [Key::Space, Key::F] {
        for what in ["Trash", "Move", "Copy"] {
            let desk = long_burst();
            let before = desk.names();
            let mut window = desk.window(8);
            assert_eq!(window.shown(), ["a", "b"]);
            select(&mut window, &["b"]);
            window.press(way);
            window.press(Key::ArrowRight);
            window.press(Key::ArrowRight);
            assert_on_screen(&mut window, "d", "Photo 3 of 7 in this burst");
            let (place, button) = match what {
                "Trash" => {
                    trash(&mut window);
                    (&desk.trash, "Move to Trash")
                }
                _ => {
                    choose_in_view(&mut window, &format!("{what} to…"));
                    desk.answer(&mut window, Some(&desk.out));
                    match what {
                        "Move" => (&desk.out, "Move 1 photo"),
                        _ => (&desk.out, "Copy 1 photo"),
                    }
                }
            };
            until_button(&mut window, button);
            assert_has(&window, "“d.jpg” from");
            // The arrows reach the others.
            assert!(!has(&window, "hidden in"));
            click_button(&mut window, button);
            until_done(&mut window);
            assert_eq!(names(place), ["d.jpg"]);
            if what == "Copy" {
                assert_eq!(desk.names(), before);
                assert_on_screen(&mut window, "d", "Photo 3 of 7 in this burst");
                continue;
            }
            window.until("the next one", |app| app.library.photos().len() == 7);
            window.harness.run_steps(6);
            assert_on_screen(&mut window, "e", "Photo 3 of 6 in this burst");
            window.press_with(CMD, Key::Z);
            until_done(&mut window);
            assert_eq!(desk.names(), before);
            window.until("it to be back", |app| all_read(app, 8));
            // Its time is read again first.
            window.until_text("Photo 4 of 7 in this burst");
            assert_on_screen(&mut window, "e", "Photo 4 of 7 in this burst");
            window.press(Key::ArrowLeft);
            assert_on_screen(&mut window, "d", "Photo 3 of 7 in this burst");
            window.press(Key::Escape);
            assert_eq!(window.shown().len(), 2, "still closed");
        }
    }
}

#[test]
fn a_reject_on_screen_counts_as_shown_also_when_a_stack_or_the_filter_hides_it() {
    let ways = [Key::Space, Key::F];
    for (way, is_filtered) in ways.into_iter().flat_map(|it| [(it, false), (it, true)]) {
        let desk = long_burst();
        rejected(&desk.fixture, "f.xmp");
        if !is_filtered {
            rejected(&desk.fixture, "d.xmp");
        }
        let mut window = desk.window(8);
        if is_filtered {
            window.filter_by(&[(Section::Ratings, Value::Missing)]);
            window.harness.run_steps(5);
        }
        assert_eq!(window.shown(), ["a", "b"]);
        select(&mut window, &["b"]);
        window.press(way);
        window.press(Key::ArrowRight);
        window.press(Key::ArrowRight);
        if is_filtered {
            window.press(Key::X);
            assert_on_screen(&mut window, "d", "Photo 3 of 6 in this burst");
        } else {
            assert_on_screen(&mut window, "d", "Photo 3 of 7 in this burst");
        }
        choose_in_view(&mut window, "Move 2 rejects to Trash…");
        until_button(&mut window, "Move to Trash");
        assert_has(&window, "1 of them is not shown now");
        click_button(&mut window, "Leave it out");
        until_button(&mut window, "Move to Trash");
        click_button(&mut window, "Move to Trash");
        until_done(&mut window);
        assert_eq!(names(&desk.trash), ["d.jpg", "d.xmp"]);
    }
}

#[test]
fn keys_for_the_trash_that_come_too_early_trash_nothing() {
    for way in [Key::Space, Key::F] {
        let desk = long_burst();
        let mut window = desk.window(8);
        select(&mut window, &["b"]);
        window.press(way);
        together(
            &mut window,
            &[(Modifiers::NONE, Key::ArrowRight), (CMD, Key::Backspace)],
        );
        window.harness.run_steps(3);
        assert_on_screen(&mut window, "c", "Photo 2 of 7 in this burst");
        assert!(!window.app().is_file_dialog_open());
        assert_has(
            &window,
            "A key came too early for this photo and was not used.",
        );
        assert_eq!(names(&desk.trash), [""; 0]);
        // Pressed again, it is for the photo on screen.
        window.harness.event(Event::Key {
            key: Key::Backspace,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: CMD,
        });
        window.harness.step();
        trash(&mut window);
        until_button(&mut window, "Move to Trash");
        assert_has(&window, "“c.jpg” from");
    }
}

#[test]
fn the_menu_of_the_large_view_calls_nothing_hidden() {
    let desk = long_burst();
    let mut window = desk.window(8);
    select(&mut window, &["b"]);
    window.click(MENU);
    window.harness.run_steps(3);
    assert_has(&window, "1 photo, not the 6 hidden in their stacks");
    window.press(Key::Escape);
    window.press(Key::Space);
    window.click(MENU);
    window.harness.run_steps(3);
    assert!(has(&window, "Move to…"));
    assert!(!has(&window, "hidden in"));
}

#[test]
fn all_compared_photos_go_together() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["b", "c"]);
    window.press(Key::C);
    assert_eq!(window.app().mode, Mode::Compare);
    trash(&mut window);
    until_button(&mut window, "Move to Trash");
    click_button(&mut window, "Move to Trash");
    until_done(&mut window);
    assert_eq!(names(&desk.trash), ["b.jpg", "c.jpg"]);
}

#[test]
fn without_a_photo_the_keys_ask_nothing() {
    let desk = Desk::new(Fixture::new());
    let mut window = Window::new(desk.config(), vec2(900.0, 600.0), 1.0);
    window.app().open(desk.fixture.folder.path().to_owned());
    window.until("the folder", |app| app.library.is_listed());
    trash(&mut window);
    assert!(!window.app().is_file_dialog_open());
    assert_has(&window, "Select photos to move them to the Trash.");
}

#[test]
fn progress_shows_photos_and_bytes_and_can_be_stopped_while_rating_goes_on() {
    let desk = Desk::with(&["a.jpg", "b.jpg", "c.jpg", "d.jpg"]);
    for name in ["a.cr3", "b.cr3"] {
        desk.fixture.write(name, vec![0; 3_000_000]);
    }
    let mut window = desk.window(4);
    let mover = window.app().library.freeze(&[desk.fixture.path("a.jpg")]);
    let ids = ["a", "b"].map(|name| window.id(name));
    window
        .app()
        .transfer(ids.into(), desk.out.clone(), How::Copy);
    window.until("the start", |app| app.library.is_working_on_files());
    window.harness.run_steps(3);
    assert_has(&window, "0 of 2, 0.0 of 6.0 MB");
    select(&mut window, &["d"]);
    window.press(Key::Num5);
    assert_eq!(window.rating("d"), Some(Rating::Stars(5)));
    window.until("the rating on disk", |_| {
        rating_in(&desk.fixture.path("d.xmp")) == Some(Rating::Stars(5))
    });
    window.click("Stop");
    drop(mover);
    until_done(&mut window);
    assert_has(&window, "Stopped. ");
    assert_eq!(names(&desk.out).len() % 2, 0);
}

#[test]
fn a_transfer_without_questions_starts_at_once() {
    let desk = four();
    let mut window = desk.window(4);
    let ids = [window.id("a")];
    window
        .app()
        .transfer(ids.into(), desk.out.clone(), How::Auto);
    // The window for it must not flash up.
    let start = Instant::now();
    while window.app().is_file_dialog_open() {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
        let is_slow = start.elapsed() > Duration::from_millis(300);
        assert!(is_slow || !has_button(&window, "Cancel"));
    }
    until_done(&mut window);
    assert_eq!(names(&desk.out), ["a.cr3", "a.jpg", "a.xmp"]);
    assert_has(&window, "1 photo moved.");
}

#[test]
fn a_transfer_asks_what_has_to_be_asked() {
    let desk = four();
    fs::write(desk.out.join("b.jpg"), "another b").unwrap();
    let mut window = desk.window(4);
    let ids = [window.id("b"), window.id("c")];
    window
        .app()
        .transfer(ids.into(), desk.out.clone(), How::Auto);
    until_button(&mut window, "Skip 1 photo");
    window.harness.run_steps(20);
    assert_eq!(desk.names().len(), 6);
    click_button(&mut window, "Skip 1 photo");
    until_done(&mut window);
    assert_eq!(names(&desk.out), ["b.jpg", "c.jpg"]);
}

#[test]
fn a_rating_given_just_before_goes_along() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["b"]);
    window.harness.key_press(Key::Num2);
    window.harness.step();
    let ids = selected_ids(&mut window);
    window.app().transfer(ids, desk.out.clone(), How::Move);
    window.harness.key_press(Key::Num3);
    until_done(&mut window);
    assert_eq!(names(&desk.out), ["b.jpg", "b.xmp"]);
    let rating = rating_in(&desk.out.join("b.xmp"));
    assert_eq!(rating, Some(Rating::Stars(3)));
}

#[cfg(unix)] // needs permissions, links, signals or attributes as unix has them
#[test]
fn the_photos_own_folder_is_no_destination_however_it_is_reached() {
    let desk = four();
    let before = desk.names();
    let folder = desk.fixture.folder.path().to_owned();
    let link = desk.out.join("link");
    std::os::unix::fs::symlink(&folder, &link).unwrap();
    let mut window = desk.window(4);
    for to in [folder.clone(), link, folder.join(".")] {
        for how in [How::Auto, How::Move, How::Copy] {
            let ids = [window.id("a"), window.id("b")];
            window.app().transfer(ids.into(), to.clone(), how);
            window.until_text("The photos are already in “");
            window.harness.run_steps(5);
            assert!(!has_button(&window, "Move 2 photos"));
            click_button(&mut window, "Close");
            assert!(!window.app().is_file_dialog_open());
            assert_eq!(desk.names(), before);
        }
    }
}

#[test]
fn a_destination_that_is_gone_is_told_and_nothing_moves() {
    let desk = four();
    let before = desk.names();
    let mut window = desk.window(4);
    select(&mut window, &["b"]);
    choose(&mut window, "b", "Move to…");
    fs::remove_dir(&desk.out).unwrap();
    desk.answer(&mut window, Some(&desk.out));
    window.until_text("The folder “out” is missing");
    assert_eq!(desk.names(), before);
    fs::create_dir(&desk.out).unwrap();
    click_button(&mut window, "Choose another folder…");
    desk.answer(&mut window, Some(&desk.out));
    until_button(&mut window, "Move 1 photo");
}

#[test]
fn taking_back_work_elsewhere_names_both_folders_first() {
    let desk = four();
    let other = Fixture::with(&["z.jpg"]);
    let mut window = desk.window(4);
    let ids = [window.id("b")];
    window
        .app()
        .transfer(ids.into(), desk.out.clone(), How::Move);
    until_done(&mut window);
    window.app().open(other.folder.path().to_owned());
    window.until("the other folder", |app| app.library.progress() == (1, 1));
    window.press_with(CMD, Key::Z);
    window.harness.run_steps(10);
    let folder = desk.fixture.folder.path().file_name().unwrap();
    let text = format!("from “{}” to “out”", folder.to_string_lossy());
    let notice = window.app().library.notice().unwrap_or_default().to_owned();
    assert!(notice.contains(&text), "{notice}");
    assert!(notice.contains("Cmd+Z again"), "{notice}");
    assert_eq!(names(&desk.out), ["b.jpg"]);
    window.press_with(CMD, Key::Z);
    until_done(&mut window);
    assert_eq!(names(&desk.out), [""; 0]);
}

#[test]
fn a_photo_that_is_gone_is_left_out_and_the_last_one_closes_the_window() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["b", "c"]);
    trash(&mut window);
    until_button(&mut window, "Move to Trash");
    fs::remove_file(desk.fixture.path("b.jpg")).unwrap();
    window.until_text("Move 1 photo to the Trash?");
    fs::remove_file(desk.fixture.path("c.jpg")).unwrap();
    window.until("the end", |app| !app.is_file_dialog_open());
    window.harness.run_steps(3);
    assert_has(&window, "the photos are not in the folder any more");
}

#[test]
fn the_grid_has_the_menu_in_the_path_bar() {
    let desk = four();
    let mut window = desk.window(4);
    let button = window.harness.get_by_label(MENU).rect();
    let end = window.harness.ctx.content_rect().right();
    assert!((4.0..=12.0).contains(&(end - button.right())), "{button:?}");
    select(&mut window, &["b", "c"]);
    window.click(MENU);
    window.harness.run_steps(3);
    assert_has(&window, "2 photos");
    assert_has(&window, "Move to…");
    window.press(Key::Escape);
    // The large photo has its own.
    window.press(Key::Space);
    window.harness.run_steps(5);
    assert_eq!(window.harness.get_all_by_label(MENU).count(), 1);
}

#[test]
fn without_a_photo_the_menu_in_the_path_bar_is_off() {
    let desk = Desk::new(Fixture::new());
    let mut window = Window::new(desk.config(), vec2(900.0, 600.0), 1.0);
    window.app().open(desk.fixture.folder.path().to_owned());
    window.until("the folder", |app| app.library.is_listed());
    window.harness.run_steps(3);
    let button = window.harness.get_by_label(MENU);
    assert!(button.accesskit_node().is_disabled());
}

#[test]
fn without_a_selection_the_menu_in_the_path_bar_still_has_the_rejects() {
    let desk = four();
    rejected(&desk.fixture, "b.xmp");
    let mut window = desk.window(4);
    window.filter_by(&[(Section::Ratings, Value::Stars(2))]);
    window.harness.run_steps(5);
    assert!(window.app().selection.visible().is_empty());
    window.click(MENU);
    window.harness.run_steps(3);
    let dimmed = [
        "Open in",
        "Show in Finder",
        "Compare",
        "Copy names",
        "Copy names without extensions",
        "Rename…",
        "Taken at the same moment…",
        "Move to…",
        "Copy to…",
        "Move to Trash…",
    ];
    for entry in dimmed {
        let all = window.harness.query_all_by_label_contains(entry);
        // The button of the menu itself is named like its first entry.
        let mut all = all.filter(|it| it.accesskit_node().label().as_deref() != Some(MENU));
        let is_dimmed = |it: egui_kittest::Node| it.accesskit_node().is_disabled();
        assert!(has(&window, entry) && all.all(is_dimmed), "{entry}");
    }
    window
        .harness
        .get_by_label("Move 1 reject to Trash…")
        .click();
    window.harness.run_steps(3);
    until_button(&mut window, "Move to Trash");
    click_button(&mut window, "Move to Trash");
    until_done(&mut window);
    assert_eq!(names(&desk.trash), ["b.jpg", "b.xmp"]);
}

#[test]
fn a_menu_whose_photos_are_gone_closes() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["b"]);
    window.click(MENU);
    window.harness.run_steps(3);
    assert!(has(&window, "Move to…"));
    fs::remove_file(desk.fixture.path("b.jpg")).unwrap();
    window.until("the end", |app| app.library.photos().len() == 3);
    window.harness.run_steps(5);
    assert!(!has(&window, "Move to…"));
}

#[test]
fn the_keys_for_the_trash_do_not_replace_an_ordered_move() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["c"]);
    let ids = [window.id("b")];
    window
        .app()
        .transfer(ids.into(), desk.out.clone(), How::Move);
    window.harness.key_press_modifiers(CMD, Key::Backspace);
    window.harness.step();
    until_done(&mut window);
    assert_eq!(names(&desk.out), ["b.jpg"]);
    assert!(!has(&window, "to the Trash?"));
}

#[test]
fn a_folder_chosen_too_late_is_no_answer_to_the_next_question() {
    let desk = four();
    let mut window = desk.window(4);
    choose(&mut window, "b", "Move to…");
    fs::remove_file(desk.fixture.path("b.jpg")).unwrap();
    window.until("the end", |app| !app.is_file_dialog_open());
    select(&mut window, &["c"]);
    trash(&mut window);
    until_button(&mut window, "Move to Trash");
    window.harness.run_steps(8);
    desk.answer(&mut window, Some(&desk.out));
    // A new plan would take the button away for a moment.
    assert!(!is_disabled(&window, "Move to Trash"));
    click_button(&mut window, "Cancel");

    choose(&mut window, "c", "Move to…");
    fs::remove_file(desk.fixture.path("c.jpg")).unwrap();
    window.until("the end", |app| !app.is_file_dialog_open());
    let ids = [window.id("d")];
    let other = desk.out.join("other");
    fs::create_dir(&other).unwrap();
    window.app().transfer(ids.into(), other.clone(), How::Move);
    desk.answer(&mut window, Some(&desk.out));
    until_done(&mut window);
    assert_eq!(names(&other), ["d.jpg"]);
}

#[test]
fn taken_names_are_not_listed_with_what_cannot_go() {
    let desk = four();
    fs::write(desk.out.join("b.jpg"), "another").unwrap();
    let inner = desk.out.join("inner");
    fs::create_dir(&inner).unwrap();
    fs::write(inner.join("b.jpg"), "another").unwrap();
    fs::write(inner.join("e.jpg"), "a photo").unwrap();
    let mut window = Window::new(desk.config(), vec2(900.0, 600.0), 1.0);
    window.app().settings.thumbnail_size = 130.0;
    window.app().settings.include_subfolders = true;
    window.app().open(desk.out.clone());
    window.until("the photos", |app| all_read(app, 3));
    std::thread::sleep(Duration::from_millis(350));
    window.harness.run_ok();
    let ids = window.app().library.photos().iter().map(|it| it.id);
    let ids = ids.collect();
    window.app().transfer(ids, inner, How::Move);
    until_button(&mut window, "Add a number");
    assert_has(&window, "1 photo has a name that is already taken");
    assert_has(&window, "2 photos cannot be moved:");
    let mut lines = painted(&window);
    lines.retain(|line| line.contains(".jpg: "));
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines.iter().all(|line| line.ends_with(": already there")));
}

#[test]
fn the_selection_can_be_read_when_there_is_little_room_for_the_numbers() {
    let desk = Desk::new(burst());
    let mut window = desk.window(4);
    select(&mut window, &["a", "b"]);
    let first = |window: &Window, start: &str| {
        let painted = painted(window);
        assert!(
            painted.iter().any(|it| it.starts_with(start)),
            "{painted:?}"
        );
    };
    first(
        &window,
        "4 photos  ·  0 of 4 reviewed  ·  1 stack  ·  2 selected",
    );
    let ids = [window.id("a")];
    window
        .app()
        .transfer(ids.into(), desk.out.clone(), How::Copy);
    until_done(&mut window);
    assert_has(&window, "1 photo copied.");
    first(&window, "4 photos · 2 selected, not");
}

#[test]
fn the_menu_lists_the_keys_only_for_the_photos_that_they_trash() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["b", "c"]);
    let keys = |window: &Window| {
        let mut entries = window.harness.get_all_by_role(Role::Button);
        let entry = entries.find(|entry| {
            let label = entry.accesskit_node().label();
            label.is_some_and(|label| label.starts_with("Move to Trash"))
        });
        entry
            .unwrap()
            .accesskit_node()
            .label()
            .unwrap()
            .contains("Cmd")
    };
    let at = cell(&window, "b").center();
    click_at(&mut window, at, PointerButton::Secondary);
    assert!(keys(&window));
    window.press(Key::Escape);
    let at = cell(&window, "d").center();
    click_at(&mut window, at, PointerButton::Secondary);
    assert!(!keys(&window));
}

#[test]
fn photos_that_would_get_a_number_count_in_what_is_told_before() {
    let desk = four();
    desk.fixture.write("b.xmp", sidecar(LIGHTROOM));
    let mut window = clashing(&desk);
    assert_has(&window, "1 of these photos has been in Lightroom.");
    // The plan so far is not for all of them.
    assert!(!has(&window, "sidecars, that is"));
    click_button(&mut window, "Cancel");
}

#[test]
fn the_outcome_fits_into_a_small_window() {
    let desk = four();
    desk.refuse("b.jpg", "It is in use.");
    let mut window = desk.window(4);
    window.press_with(CMD, Key::A);
    trash(&mut window);
    until_button(&mut window, "Move to Trash");
    click_button(&mut window, "Move to Trash");
    until_done(&mut window);
    let text = "3 of 4 photos moved to the Trash. 1 was not.";
    let painted = painted(&window);
    assert!(painted.iter().any(|it| it == text), "{painted:?}");
}

/// Every text as it is painted, so shortened if there is no room.
fn painted(window: &Window) -> Vec<String> {
    fn add(shape: &Shape, all: &mut Vec<String>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| add(shape, all)),
            Shape::Text(text) => {
                let rows = text.galley.rows.iter();
                all.extend(rows.map(|row| row.row.glyphs.iter().map(|it| it.chr).collect()));
            }
            _ => {}
        }
    }
    let mut all = Vec::new();
    for clipped in &window.harness.output().shapes {
        add(&clipped.shape, &mut all);
    }
    all
}

#[test]
fn the_sheet_with_the_keys_for_the_trash_fits_a_small_window() {
    let desk = four();
    let mut window = desk.window(4);
    window.harness.event(Event::Text("?".into()));
    window.harness.run_steps(5);
    let line = "Move the selected photos to the Trash";
    let line = window.harness.get_by_label(line).rect();
    let title = window.harness.get_by_label("Keyboard shortcuts").rect();
    // With the same margin at both ends, or else it has to be scrolled.
    assert!(line.bottom() + title.top() < 600.0, "{title:?} {line:?}");
}

/// In the grid, below everything.
const EMPTY: Pos2 = Pos2::new(600.0, 555.0);
const FIELD: &str = "Name of the new folder";

/// Makes a folder from the menu of the grid, and types its name.
#[track_caller]
fn new_folder(window: &mut Window, name: &str) {
    click_at(window, EMPTY, PointerButton::Secondary);
    window.click("New folder");
    window.until_text(FIELD);
    window.harness.run_steps(2);
    window.harness.event(Event::Text(name.into()));
    window.harness.run_steps(2);
}

#[track_caller]
fn until_folder(window: &mut Window, folder: &Path) {
    window.until("the folder", |app| {
        folder.is_dir() && !app.is_naming_folder() && !app.library.is_working_on_files()
    });
    window.harness.run_steps(6);
}

#[track_caller]
fn step_back(window: &mut Window, modifiers: Modifiers) {
    window.press_with(modifiers, Key::Z);
    until_done(window);
}

#[test]
fn undo_brings_photos_back_from_a_new_folder_and_then_removes_it() {
    let desk = four();
    let before = desk.names();
    let mut window = desk.window(4);
    new_folder(&mut window, "Keep");
    window.press(Key::Enter);
    let keep = desk.fixture.path("Keep");
    until_folder(&mut window, &keep);
    select(&mut window, &["a", "b"]);
    choose(&mut window, "a", "Move to…");
    desk.answer(&mut window, Some(&keep));
    until_button(&mut window, "Move 2 photos");
    click_button(&mut window, "Move 2 photos");
    until_done(&mut window);
    let moved = ["a.cr3", "a.jpg", "a.xmp", "b.jpg"];
    assert_eq!(names(&keep), moved);
    assert_eq!(desk.names(), ["Keep", "c.jpg", "d.jpg"]);

    step_back(&mut window, CMD);
    assert_eq!(names(&keep), [""; 0]);
    assert_eq!(desk.names().len(), before.len() + 1);
    step_back(&mut window, CMD);
    assert_eq!(desk.names(), before);

    let again = CMD | Modifiers::SHIFT;
    step_back(&mut window, again);
    assert_eq!(names(&keep), [""; 0]);
    step_back(&mut window, again);
    assert_eq!(names(&keep), moved);
    assert_eq!(window.app().library.errors(), [""; 0]);
}

#[test]
fn a_move_into_a_folder_that_was_taken_back_moves_nothing() {
    let desk = four();
    let before = desk.names();
    let mut window = desk.window(4);
    new_folder(&mut window, "Keep");
    window.press(Key::Enter);
    let keep = desk.fixture.path("Keep");
    until_folder(&mut window, &keep);
    let ids = [window.id("b")];
    window.app().transfer(ids.into(), keep.clone(), How::Move);
    until_done(&mut window);
    assert_eq!(names(&keep), ["b.jpg"]);
    step_back(&mut window, CMD);
    step_back(&mut window, CMD);
    assert_eq!(desk.names(), before);

    let ids = [window.id("b")];
    window.app().transfer(ids.into(), keep.clone(), How::Move);
    window.until_text("The folder “Keep” is missing");
    click_button(&mut window, "Close");
    assert_eq!(desk.names(), before);
    // The panel cannot begin there either.
    choose(&mut window, "b", "Move to…");
    assert_eq!(
        desk.asked.lock().unwrap()[0].0,
        desk.fixture.folder.path().to_owned()
    );
}

#[test]
fn photos_moved_while_a_new_folder_gets_its_name_go_to_it() {
    let desk = four();
    let mut window = desk.window(4);
    new_folder(&mut window, "Keep");
    // The name is not given yet.
    let ids = [window.id("b")];
    let unnamed = desk.fixture.path("New folder");
    window.app().transfer(ids.into(), unnamed, How::Move);
    until_done(&mut window);
    assert_eq!(desk.names().len(), 6);
    assert_eq!(names(&desk.fixture.path("Keep")), ["b.jpg"]);
    // The next choice begins there, under its name.
    choose(&mut window, "c", "Move to…");
    assert_eq!(desk.asked.lock().unwrap()[0].0, desk.fixture.path("Keep"));
    desk.answer(&mut window, None);
    step_back(&mut window, CMD);
    step_back(&mut window, CMD);
    assert!(!desk.fixture.path("Keep").exists());
    assert!(desk.fixture.path("b.jpg").exists());
}

#[test]
fn a_folder_cannot_be_made_while_photos_move_and_says_so() {
    let desk = four();
    let mut window = desk.window(4);
    let mover = window.app().library.freeze(&[desk.fixture.path("b.jpg")]);
    let ids = [window.id("b")];
    window
        .app()
        .transfer(ids.into(), desk.out.clone(), How::Move);
    window.until("the start", |app| app.library.is_working_on_files());
    click_at(&mut window, EMPTY, PointerButton::Secondary);
    window.click("New folder");
    window.until_text("Files are still being moved.");
    assert!(!window.app().is_naming_folder());
    drop(mover);
    until_done(&mut window);
    assert_eq!(names(&desk.out), ["b.jpg"]);
    assert_eq!(desk.names(), ["a.cr3", "a.jpg", "a.xmp", "c.jpg", "d.jpg"]);
}

#[test]
fn a_question_for_the_trash_ends_the_name_of_a_new_folder_first() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["b"]);
    new_folder(&mut window, "Keep");
    // There, the keys are for the text.
    trash(&mut window);
    assert!(!window.app().is_file_dialog_open());
    window.harness.event(Event::Text("Keep".into()));
    window.harness.run_steps(2);
    window.click(MENU);
    window.click("Move to Trash… Cmd+Backspace");
    until_button(&mut window, "Move to Trash");
    assert!(desk.fixture.path("Keep").is_dir());
    assert!(!window.app().is_naming_folder());
    click_button(&mut window, "Move to Trash");
    until_done(&mut window);
    assert_eq!(names(&desk.trash), ["b.jpg"]);
}

#[test]
fn an_open_question_ends_the_name_of_a_new_folder() {
    let desk = four();
    let mut window = desk.window(4);
    select(&mut window, &["b"]);
    new_folder(&mut window, "Keep");
    window.app().run(Command::Trash);
    until_button(&mut window, "Move to Trash");
    assert!(desk.fixture.path("Keep").is_dir());
    // The keys are for the question now.
    window.press(Key::Escape);
    assert!(!window.app().is_file_dialog_open());
    assert!(desk.fixture.path("b.jpg").exists());
}

#[test]
fn a_new_folder_leaves_the_names_of_photos_that_stayed() {
    let desk = four();
    desk.refuse("b.jpg", "“b.jpg” is in use.");
    let mut window = desk.window(4);
    select(&mut window, &["b"]);
    trash(&mut window);
    until_button(&mut window, "Move to Trash");
    click_button(&mut window, "Move to Trash");
    until_done(&mut window);
    assert!(has_button(&window, "Copy names"));
    let app = window.app();
    let folder = app.settings.last_folder.clone().unwrap();
    app.library
        .prepare_folder(Order::NewFolder { parent: folder })
        .unwrap();
    let start = Instant::now();
    let prepared = loop {
        assert!(start.elapsed() < LIMIT);
        window.harness.step();
        if let Some(prepared) = window.app().library.take_prepared_folder() {
            break prepared;
        }
    };
    window.app().library.run_files(prepared.plan);
    until_folder(&mut window, &desk.fixture.path("New folder"));
    window.harness.get_by_label("Copy names").click();
    let copied = (0..4).find_map(|_| {
        window.harness.step();
        copied(&window)
    });
    assert_eq!(copied.as_deref(), Some("b.jpg"));
}

#[test]
fn a_folder_without_photos_still_offers_a_new_folder() {
    let desk = Desk::new(Fixture::new());
    let mut window = desk.window(0);
    assert!(is_disabled(&window, MENU));
    click_at(&mut window, EMPTY, PointerButton::Secondary);
    assert!(has(&window, "New folder"));
    assert!(!has(&window, "Move to…"));
    window.press(Key::Escape);
    new_folder(&mut window, "Keep");
    window.press(Key::Enter);
    until_folder(&mut window, &desk.fixture.path("Keep"));
    // Only a photo has something to choose there.
    assert!(is_disabled(&window, MENU));
}

/// A made-up landscape.
fn scene(number: u32, millis: u32) -> Vec<u8> {
    let image = RgbImage::from_fn(600, 400, |x, y| {
        let (x, y) = (x as f32 / 600.0, y as f32 / 400.0);
        let hill = 0.62 + 0.1 * (x * 5.0 + number as f32).sin();
        let sun = ((x - 0.1 * (number % 9) as f32) * 1.5).hypot(y - 0.28) < 0.08;
        let shade = (number * 37 % 90) as f32;
        match (y > hill, sun) {
            (true, _) => Rgb([(30.0 + shade * 0.5) as u8, (90.0 - 40.0 * y) as u8, 50]),
            (_, true) => Rgb([250, 235, 190]),
            _ => Rgb([(90.0 + shade) as u8, (120.0 + 90.0 * y) as u8, 190]),
        }
    });
    jpeg(&image, Some(Exif::at(millis).bytes()))
}

/// Photos of a day out, with pairs, sidecars, rejects and a burst.
fn day_out() -> Desk {
    let fixture = Fixture::new();
    for number in 0..24 {
        let millis = if number < 4 {
            number * 200
        } else {
            number * 2_000
        };
        let name = format!("IMG_{}", 4210 + number);
        fixture.write(&format!("{name}.jpg"), scene(number, millis));
        match number % 6 {
            0 => fixture.write(&format!("{name}.cr3"), vec![0; 2_000_000]),
            1 => fixture.write(&format!("{name}.xmp"), sidecar(LIGHTROOM)),
            2 => fixture.write(&format!("{name}.xmp"), sidecar(r#"xmp:Rating="-1""#)),
            _ => continue,
        };
    }
    Desk::new(fixture)
}

/// `CULLER_FRAMES=<new folder> cargo test -p culler-app --test file_window frames -- --ignored`
#[test]
#[ignore = "writes images to CULLER_FRAMES"]
fn frames() {
    let folder = PathBuf::from(std::env::var_os("CULLER_FRAMES").expect("CULLER_FRAMES"));
    for (width, height, scale) in [
        (900.0, 600.0, 1.0),
        (900.0, 600.0, 2.0),
        (1440.0, 900.0, 1.0),
        (1440.0, 900.0, 2.0),
    ] {
        let save = |window: &mut Window, what: &str| {
            let image = window.harness.render().unwrap();
            let file = format!("{what}-{width}-{scale}x.png");
            image.save(folder.join(file)).unwrap();
        };
        let desk = day_out();
        let mut window = desk.window_of(24, width, height, scale);
        let first = window.id("IMG_4211");
        let library = &mut window.app().library;
        let camera = library.reading(first).unwrap().camera.clone();
        let hour = Correction::from_seconds(3600).unwrap();
        library.correct_clocks(desk.fixture.folder.path(), &[(camera, hour)]);
        window.harness.run_steps(8);
        select(&mut window, &["IMG_4211", "IMG_4214", "IMG_4217"]);
        window.click(MENU);
        window.harness.run_steps(4);
        save(&mut window, "01-menu");
        window.press(Key::Escape);

        choose(&mut window, "IMG_4211", "Move to…");
        save(&mut window, "02-no-folder-yet");
        desk.answer(&mut window, Some(&desk.out));
        until_button(&mut window, "Move 3 photos");
        window.click("All 22 photos that are shown");
        until_button(&mut window, "Move 22 photos");
        window.click("Include them");
        until_button(&mut window, "Move 24 photos");
        save(&mut window, "03-move");
        click_button(&mut window, "Cancel");

        trash(&mut window);
        until_button(&mut window, "Move to Trash");
        save(&mut window, "04-trash");
        click_button(&mut window, "Cancel");

        choose(&mut window, "IMG_4214", "Move 4 rejects to Trash…");
        until_button(&mut window, "Move to Trash");
        save(&mut window, "05-rejects");
        click_button(&mut window, "Cancel");

        for name in ["IMG_4214.jpg", "IMG_4217.jpg"] {
            fs::write(desk.out.join(name), "another").unwrap();
        }
        choose(&mut window, "IMG_4211", "Copy to…");
        desk.answer(&mut window, Some(&desk.out));
        until_button(&mut window, "Skip 2 photos");
        save(&mut window, "06-clash");
        click_button(&mut window, "Cancel");

        choose(&mut window, "IMG_4211", "Move to…");
        desk.answer(&mut window, Some(desk.fixture.folder.path()));
        window.until_text("The photos are already in");
        window.harness.run_steps(4);
        save(&mut window, "07-refused");
        click_button(&mut window, "Close");

        let held = [desk.fixture.path("IMG_4210.jpg")];
        let mover = window.app().library.freeze(&held);
        window.press_with(CMD, Key::A);
        choose(&mut window, "IMG_4211", "Copy to…");
        desk.answer(&mut window, Some(&desk.out));
        until_button(&mut window, "Add a number");
        click_button(&mut window, "Add a number");
        window.until("the start", |app| app.library.is_working_on_files());
        window.harness.run_steps(4);
        save(&mut window, "08-progress");
        drop(mover);
        until_done(&mut window);
        save(&mut window, "09-copied");

        // Each file with a reason of its own, and many with the same.
        desk.refuse("IMG_42", "The file is in use by another app.");
        window.press_with(CMD, Key::A);
        trash(&mut window);
        until_button(&mut window, "Move to Trash");
        desk.refuse("IMG_422", "The file is in use by another app.");
        click_button(&mut window, "Move to Trash");
        until_done(&mut window);
        save(&mut window, "10-some-stayed");

        desk.refuse("", culler_app::files::NO_TRASH);
        window.press_with(CMD, Key::A);
        trash(&mut window);
        until_button(&mut window, "Move to Trash");
        click_button(&mut window, "Move to Trash");
        until_done(&mut window);
        save(&mut window, "11-no-trash");

        window.harness.event(Event::Text("?".into()));
        window.harness.run_steps(4);
        save(&mut window, "12-shortcuts");
        window.press(Key::Escape);
        select(&mut window, &["IMG_4221"]);
        window.press(Key::F);
        window.harness.run_steps(8);
        trash(&mut window);
        until_button(&mut window, "Move to Trash");
        save(&mut window, "13-full-screen");

        let desk = day_out();
        let mut window = desk.window_of(24, width, height, scale);
        window.filter_by(&[(Section::Ratings, Value::Stars(5))]);
        window.click(MENU);
        window.harness.run_steps(4);
        save(&mut window, "14-menu-without-photos");

        let desk = Desk::new(Fixture::new());
        let mut window = desk.window_of(0, width, height, scale);
        click_at(&mut window, EMPTY, PointerButton::Secondary);
        save(&mut window, "16-new-folder-without-photos");

        // Too many for a line that names them all. Slow to draw in a large window.
        if width > 900.0 {
            continue;
        }
        let fixture = Fixture::new();
        for number in 0..120 {
            fixture.write(&format!("IMG_{}.jpg", 4000 + number), scene(number, 0));
        }
        let desk = Desk::new(fixture);
        let mut window = desk.window_of(120, width, height, scale);
        window.press_with(CMD, Key::A);
        trash(&mut window);
        until_button(&mut window, "Move to Trash");
        desk.refuse("IMG_40", "The file is in use by another app.");
        click_button(&mut window, "Move to Trash");
        until_done(&mut window);
        save(&mut window, "15-many-stayed");
    }
}
