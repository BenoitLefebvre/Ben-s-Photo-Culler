//! The whole window, drawn off screen.
#![allow(dead_code)]

use culler_app::app::drag::DragSystem;
use culler_app::app::open_in::{OtherApps, is_gone};
use culler_app::app::{Config, CullerApp};
use culler_app::settings::SettingsFile;
use culler_app::tree::Root;
use culler_app::unsaved::{Ask, Unsaved};
use culler_core::{Filter, Section, Value};
use eframe::egui::accesskit::Role;
use eframe::egui::{self, Event, Key, Modifiers, Vec2, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, Node};

use crate::support::*;

pub const CMD: Modifiers = Modifiers::MAC_CMD.plus(Modifiers::COMMAND);

/// The app with a text field over it, as later parts will have.
pub struct WithText {
    pub app: CullerApp,
    pub text: Option<String>,
}

impl eframe::App for WithText {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
        if let Some(text) = &mut self.text {
            egui::Window::new("text").show(ui.ctx(), |ui| {
                let name = ui.label("Text").id;
                let field = ui.text_edit_singleline(text);
                field.labelled_by(name).request_focus();
            });
        }
    }
}

/// Tests hand nothing to a real app.
fn no_apps() -> OtherApps {
    OtherApps {
        apps_for: Arc::new(|_| Vec::new()),
        open: Arc::new(|_, _, _, _| panic!("nobody asked to open photos")),
        show: Arc::new(|_, _| panic!("nobody asked to show photos")),
        choose: Arc::new(|_| panic!("nobody asked for an app")),
        is_gone: Arc::new(is_gone),
    }
}

/// Nor is anything dragged on the screen.
fn no_drag() -> DragSystem {
    DragSystem {
        start: Box::new(|_, _, _, _| panic!("nobody dragged photos out")),
        pointer: Box::new(|_| None),
        modifiers: Box::new(|| panic!("the window knows the keys")),
        end_input: Box::new(|_| ()),
    }
}

pub struct Window {
    pub harness: Harness<'static, WithText>,
}

/// For a test in which nothing is lost at the end.
pub fn no_question() -> Ask {
    Arc::new(|question| panic!("the end asked: {question:?}"))
}

impl Fixture {
    pub fn settings_file(&self) -> PathBuf {
        self.config.path().join("config/settings.json")
    }

    pub fn window_config(&self) -> Config {
        let (settings, settings_file) = SettingsFile::open(self.settings_file());
        Config {
            library: self.config(),
            settings,
            settings_file,
            places: vec![Root {
                path: self.folder.path().to_owned(),
                name: "Photos".into(),
            }],
            volumes: Arc::new(Vec::new),
            icons: Arc::new(|_, _| None),
            choose_folder: Arc::new(|_, _| panic!("nobody asked for a folder")),
            choose_target: Arc::new(|_, _, _| panic!("nobody asked for a folder")),
            other_apps: no_apps(),
            drag: no_drag(),
            problem: None,
            unsaved: Unsaved::open(self.config.path().join("unsaved.txt")),
            fetch_release: Arc::new(|_| panic!("nobody asked for updates")),
            open_page: Arc::new(|_| panic!("nobody asked for a page")),
            ask_at_end: no_question(),
        }
    }

    /// The window with the folder open.
    pub fn window(&self) -> Window {
        self.window_with(self.window_config())
    }

    pub fn window_with(&self, config: Config) -> Window {
        let mut window = Window::new(config, vec2(1200.0, 800.0), 1.0);
        window.app().open(self.folder.path().to_owned());
        window
    }

    /// The window once all photos in it are loaded.
    #[track_caller]
    pub fn loaded_window(&self, count: usize) -> Window {
        let mut window = self.window();
        window.until("the photos", |app| {
            app.library.progress() == (count, count) && app.selection.visible().len() == count
        });
        window
    }
}

impl Window {
    pub fn new(config: Config, size: Vec2, scale: f32) -> Self {
        let harness = Harness::builder()
            .with_size(size)
            .with_pixels_per_point(scale)
            .with_max_steps(60)
            .build_eframe(|cc| WithText {
                app: CullerApp::new(&cc.egui_ctx, config),
                text: None,
            });
        Self { harness }
    }

    pub fn app(&mut self) -> &mut CullerApp {
        &mut self.harness.state_mut().app
    }

    /// Draws frames until `is_done`.
    #[track_caller]
    pub fn until(&mut self, what: &str, is_done: impl Fn(&mut CullerApp) -> bool) {
        self.until_within(LIMIT, what, is_done);
    }

    /// The same for what takes long by itself.
    #[track_caller]
    pub fn until_within(
        &mut self,
        limit: Duration,
        what: &str,
        is_done: impl Fn(&mut CullerApp) -> bool,
    ) {
        let start = Instant::now();
        loop {
            self.harness.step();
            if is_done(self.app()) {
                return;
            }
            assert!(start.elapsed() < limit, "waited too long for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Draws frames until a text that contains `text` is there.
    #[track_caller]
    pub fn until_text(&mut self, text: &str) {
        let start = Instant::now();
        while self.harness.query_by_label_contains(text).is_none() {
            assert!(start.elapsed() < LIMIT, "waited too long for {text}");
            self.harness.step();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The cell of the photo that is described by `text`.
    #[track_caller]
    pub fn cell<'a>(&'a self, text: &'a str) -> Node<'a> {
        self.harness
            .get_by_role_and_label(Role::ListBoxOption, text)
    }

    /// Clicks what `text` describes, long after the previous click.
    #[track_caller]
    pub fn click(&mut self, text: &str) {
        self.harness.run_steps(30);
        self.harness.get_by_label(text).click();
        self.harness.run();
    }

    /// Clicks the cell of a photo.
    #[track_caller]
    pub fn click_cell(&mut self, text: &str, modifiers: Modifiers) {
        self.harness.run_steps(30);
        self.cell(text).click_modifiers(modifiers);
        self.harness.run();
    }

    /// Clicks a star or the cross of the photo described by `cell`.
    #[track_caller]
    pub fn click_mark(&mut self, cell: &str, mark: &str) {
        self.cell(cell).hover();
        self.harness.run();
        self.click(mark);
    }

    /// Shows only photos with one of these values, as if they were checked in
    /// the filter.
    pub fn filter_by(&mut self, checks: &[(Section, Value)]) {
        let mut filter = Filter::default();
        for (section, value) in checks {
            filter.toggle(*section, value.clone());
        }
        self.app().set_filter(filter);
        self.harness.step();
    }

    /// Opens the menu of what `text` describes.
    #[track_caller]
    pub fn right_click(&mut self, text: &str) {
        self.harness.run_steps(30);
        self.harness.get_by_label(text).click_secondary();
        self.harness.run();
    }

    /// The names of the folders in the grid that are on screen.
    pub fn tiles(&self) -> Vec<String> {
        let cells = self.harness.get_all_by_role(Role::ListBoxOption);
        let mut tiles: Vec<_> = cells
            .filter_map(|cell| {
                let label = cell.accesskit_node().label()?;
                let name = label.strip_suffix(", folder")?.to_owned();
                let at = cell.rect().min;
                Some(((at.y.round() as i32, at.x.round() as i32), name))
            })
            .collect();
        tiles.sort();
        tiles.into_iter().map(|(_, name)| name).collect()
    }

    /// The name of the folder in the grid that has the focus.
    pub fn focused_tile(&mut self) -> Option<String> {
        let folder = self.app().focused_folder()?;
        Some(folder.file_name()?.to_string_lossy().into_owned())
    }

    pub fn press(&mut self, key: Key) {
        self.press_with(Modifiers::NONE, key);
    }

    pub fn press_with(&mut self, modifiers: Modifiers, key: Key) {
        self.harness.key_press_modifiers(modifiers, key);
        self.harness.run();
    }

    /// A key of the top row on a keyboard where it gives another character.
    pub fn press_physical(&mut self, key: Key, physical_key: Key) {
        self.harness.event(Event::Key {
            key,
            physical_key: Some(physical_key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        self.harness.run();
    }

    /// The photo whose name begins with `name`.
    #[track_caller]
    pub fn id(&mut self, name: &str) -> PhotoId {
        let photos = self.app().library.photos();
        let found = photos.iter().find(|photo| {
            let file = photo.primary.file_name().unwrap().to_string_lossy();
            file.starts_with(name)
        });
        found.unwrap_or_else(|| panic!("there is no {name}")).id
    }

    #[track_caller]
    pub fn rating(&mut self, name: &str) -> Option<Rating> {
        let id = self.id(name);
        self.app().photo(id).unwrap().xmp.rating
    }

    pub fn shown(&mut self) -> Vec<String> {
        let app = self.app();
        let ids = app.selection.visible().to_vec();
        let names = ids.iter().filter_map(|&id| {
            let name = app.photo(id)?.primary.file_stem()?.to_string_lossy();
            Some(name.into_owned())
        });
        names.collect()
    }

    pub fn selected(&mut self) -> Vec<String> {
        let app = self.app();
        let ids = app.selection.ids();
        let names = ids.iter().filter_map(|&id| {
            let name = app.photo(id)?.primary.file_stem()?.to_string_lossy();
            Some(name.into_owned())
        });
        names.collect()
    }
}
