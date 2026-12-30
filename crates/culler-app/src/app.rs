//! The window: its state, and what each command does to it.
//!
//! In every frame, `logic` takes in what other threads have done, and `ui`
//! draws. Nothing here reads a file or waits. A new frame is asked for by
//! `Library` and `Tree` when they have news, and by egui for input.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use culler_core::{FileKind, Filter, Photo, PhotoId, Selection, Sort, visible};
use culler_xmp::{Change, Label, Rating};
use eframe::egui::{self, ViewportCommand};

use crate::command::{self, Command};
use crate::library::{Library, LibraryConfig, Look};
use crate::platform;
use crate::quit::Quit;
use crate::settings::{Settings, SettingsFile};
use crate::textures::Textures;
use crate::theme;
use crate::tree::{ListVolumes, Root, Tree};
use crate::ui;
use crate::ui::grid::GridState;

/// How often the grid is sorted again while metadata arrives.
const SORT_INTERVAL: Duration = Duration::from_millis(300);
/// News from other threads within this time share a frame.
const WAKE_DELAY: Duration = Duration::from_millis(20);
const DECODER: &str = "culler-decoder";

/// Where things are. Tests give temporary folders.
pub struct Config {
    pub library: LibraryConfig,
    pub settings: Settings,
    pub settings_file: SettingsFile,
    /// Folders that are always in the tree.
    pub places: Vec<Root>,
    pub volumes: ListVolumes,
    /// What is wrong with the app as installed.
    pub problem: Option<String>,
}

impl Config {
    /// Reads files, so it has to be called before the window opens.
    ///
    /// `CULLER_CONFIG_DIR` and `CULLER_CACHE_DIR` replace the usual folders.
    pub fn from_environment() -> Self {
        let usual = directories::ProjectDirs::from("", "", "BenPhotoCuller");
        let folder = |variable: &str, usual: Option<&Path>| {
            let chosen = std::env::var_os(variable).filter(|value| !value.is_empty());
            let chosen = chosen.map(PathBuf::from);
            let fallback = || std::env::temp_dir().join("BenPhotoCuller");
            chosen.unwrap_or_else(|| usual.map_or_else(fallback, Path::to_owned))
        };
        let usual = usual.as_ref();
        let config_folder = folder("CULLER_CONFIG_DIR", usual.map(|dirs| dirs.config_dir()));
        let cache_folder = folder("CULLER_CACHE_DIR", usual.map(|dirs| dirs.cache_dir()));

        let app = std::env::current_exe().unwrap_or_default();
        let decoder = app.with_file_name(DECODER);
        let (settings, settings_file) = SettingsFile::open(config_folder.join("settings.json"));
        let mut places = Vec::new();
        if let Some(user) = directories::UserDirs::new() {
            let root = |name: &str, path: &Path| Root {
                path: path.to_owned(),
                name: name.to_owned(),
            };
            places.push(root("Home", user.home_dir()));
            places.extend(user.picture_dir().map(|path| root("Pictures", path)));
        }
        Self {
            problem: missing_decoder(&decoder),
            library: LibraryConfig::new(decoder, cache_folder.join("images")),
            settings,
            settings_file,
            places,
            volumes: Arc::new(platform::volumes),
        }
    }
}

/// Says so if the program that decodes photos is not there.
pub fn missing_decoder(decoder: &Path) -> Option<String> {
    (!decoder.is_file()).then(|| {
        format!(
            "Photos cannot be shown: the program “{DECODER}” is missing. It belongs in {}. \
             Install the app again.",
            decoder.parent().unwrap_or(decoder).display()
        )
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Grid,
    /// The focused photo fills the space of the grid.
    Loupe,
}

/// What the toolbar and the status bar say about the folder.
#[derive(Default)]
pub(crate) struct Summary {
    pub rated: usize,
    /// Labels in use that the app has no color for.
    pub other_labels: BTreeSet<String>,
    pub kinds: BTreeSet<FileKind>,
}

pub struct CullerApp {
    pub library: Library,
    pub selection: Selection,
    pub filter: Filter,
    pub sort: Sort,
    pub settings: Settings,
    pub mode: Mode,
    /// Which look the photos are shown in.
    pub look: Look,
    pub quit: Quit,
    pub(crate) grid: GridState,
    pub(crate) textures: Textures,
    pub(crate) tree: Tree,
    pub(crate) summary: Summary,
    pub(crate) problem: Option<String>,
    /// Whether the stars of the filter mean exactly that many.
    pub(crate) is_exact: bool,
    settings_file: SettingsFile,
    /// Photos that stay although they no longer pass the filter, because they
    /// have just been rated. Until the focus moves.
    keep: HashSet<PhotoId>,
    /// Where each photo was in the library when last looked up.
    index: HashMap<PhotoId, usize>,
    is_listed: bool,
    /// The photos have changed since the grid was last sorted.
    is_stale: bool,
    sorted_at: Instant,
    was_focused: bool,
}

impl CullerApp {
    pub fn new(ctx: &egui::Context, config: Config) -> Self {
        theme::apply(ctx);
        let waker = ctx.clone();
        let wake = Arc::new(move || waker.request_repaint_after(WAKE_DELAY));
        let library = Library::new(config.library, wake.clone());
        let tree = Tree::new(config.places, config.volumes, wake);
        let mut app = Self {
            library,
            selection: Selection::default(),
            filter: Filter::default(),
            sort: config.settings.sort,
            settings: config.settings,
            mode: Mode::Grid,
            look: Look::Edited,
            quit: Quit::No,
            grid: GridState::default(),
            textures: Textures::default(),
            tree,
            summary: Summary::default(),
            problem: config.problem,
            is_exact: false,
            settings_file: config.settings_file,
            keep: HashSet::new(),
            index: HashMap::new(),
            is_listed: false,
            is_stale: false,
            sorted_at: Instant::now(),
            was_focused: true,
        };
        if let Some(folder) = app.settings.last_folder.clone() {
            app.tree.reveal(&folder);
            app.open(folder);
        }
        app
    }

    /// Shows the photos of another folder, or of the same one from the start.
    pub fn open(&mut self, folder: PathBuf) {
        self.library
            .open(folder.clone(), self.settings.include_subfolders);
        self.settings.last_folder = Some(folder);
        self.selection = Selection::default();
        self.mode = Mode::Grid;
        self.grid = GridState::default();
        self.textures.clear();
        self.is_listed = false;
        self.keep.clear();
        self.refresh();
    }

    pub fn run(&mut self, command: Command) {
        match command {
            Command::Move { dx, dy, extend } => self.move_focus(dx, dy, extend),
            Command::Rate(stars) => self.rate(Rating::Stars(stars)),
            Command::ToggleReject => {
                let is_rejected = |photo: &Photo| photo.xmp.rating == Some(Rating::Rejected);
                self.rate(if self.all_marked(is_rejected) {
                    Rating::Stars(0)
                } else {
                    Rating::Rejected
                });
            }
            Command::ToggleLabel(label) => {
                let has_label = |photo: &Photo| photo.xmp.label.as_ref() == Some(&label);
                let label = (!self.all_marked(has_label)).then_some(label.clone());
                self.mark(Change {
                    rating: None,
                    label: Some(label),
                });
            }
            Command::ToggleLoupe if self.mode == Mode::Grid => {
                if self.selection.focused().is_some() {
                    self.mode = Mode::Loupe;
                }
            }
            Command::ToggleLoupe | Command::Back => {
                self.mode = Mode::Grid;
                self.grid.reveal_focus();
            }
            // Zooming comes with the complete loupe.
            Command::ToggleZoom => {}
            Command::ToggleLook => {
                self.look = match self.look {
                    Look::Edited => Look::Original,
                    Look::Original => Look::Edited,
                };
            }
            Command::Undo => self.change_kept(Library::undo),
            Command::Redo => self.change_kept(Library::redo),
        }
    }

    fn move_focus(&mut self, dx: isize, dy: isize, extend: bool) {
        self.change_selection(|selection, columns| match columns {
            Some(columns) => selection.move_by(dx, dy, columns, extend),
            // In the loupe, up and down are the previous and next photo too.
            None => selection.move_by(dx + dy, 0, 1, false),
        });
        self.grid.reveal_focus();
    }

    /// Changes the selection, given the number of columns if there is a grid.
    /// If that moves the focus, photos kept in spite of the filter go.
    pub(crate) fn change_selection(&mut self, change: impl FnOnce(&mut Selection, Option<usize>)) {
        let before = self.selection.focused();
        let columns = (self.mode == Mode::Grid).then(|| self.grid.columns());
        change(&mut self.selection, columns);
        if self.selection.focused() != before && !self.keep.is_empty() {
            self.keep.clear();
            self.refresh();
        }
    }

    /// The photos that a key changes: the selected ones, or the one in the loupe.
    fn targets(&self) -> Vec<PhotoId> {
        match self.mode {
            Mode::Grid => self.selection.ids(),
            Mode::Loupe => self.selection.focused().into_iter().collect(),
        }
    }

    fn all_marked(&self, is_marked: impl Fn(&Photo) -> bool) -> bool {
        let targets = self.targets();
        targets
            .iter()
            .all(|&id| self.photo(id).is_none_or(&is_marked))
    }

    fn rate(&mut self, rating: Rating) {
        self.mark(Change {
            rating: Some(rating),
            label: None,
        });
        if self.settings.auto_advance && self.targets().len() == 1 {
            self.move_focus(1, 0, false);
        }
    }

    fn mark(&mut self, change: Change) {
        let targets = self.targets();
        self.change_kept(|library| library.mark(&targets, change));
    }

    /// Changes marks. The selected photos stay, whatever the filter says.
    fn change_kept(&mut self, change: impl FnOnce(&mut Library)) {
        change(&mut self.library);
        self.keep.extend(self.targets());
        self.refresh();
    }

    pub fn photo(&self, id: PhotoId) -> Option<&Photo> {
        let photos = self.library.photos();
        let expected = self.index.get(&id).and_then(|&index| photos.get(index));
        // The library may have changed since.
        expected
            .filter(|photo| photo.id == id)
            .or_else(|| photos.iter().find(|photo| photo.id == id))
    }

    /// Whether the photos of the folder are known, even if there are none.
    pub fn is_listed(&self) -> bool {
        self.is_listed
    }

    /// Shows the photos that pass the filter now, in the order of now.
    fn refresh(&mut self) {
        let photos = self.library.photos();
        self.index = photos.iter().map(|photo| photo.id).zip(0..).collect();
        self.summary = Summary::default();
        for photo in photos {
            self.summary.kinds.insert(photo.kind);
            self.summary.rated += usize::from(matches!(photo.xmp.rating, Some(Rating::Stars(1..))));
            if let Some(Label::Other(name)) = &photo.xmp.label {
                self.summary.other_labels.insert(name.clone());
            }
        }
        let shown = visible(photos, &self.filter, self.sort, &self.keep);
        if shown != self.selection.visible() {
            self.selection.set_visible(shown);
            self.grid.list_changed();
        }
        if self.selection.focused().is_none() {
            self.mode = Mode::Grid;
        }
        self.is_stale = false;
        self.sorted_at = Instant::now();
    }

    /// To be called when the user has changed the filter or the order.
    pub(crate) fn view_changed(&mut self) {
        self.keep.clear();
        self.settings.sort = self.sort;
        self.refresh();
        self.grid.start_over(self.selection.focused());
    }

    /// Takes in what other threads have done.
    fn poll(&mut self, ctx: &egui::Context) {
        self.tree.poll();
        let errors = self.library.errors().len();
        if self.library.poll() {
            // Errors can still come from the previous folder.
            self.is_listed |= self.library.errors().len() == errors;
            self.is_stale = true;
        }
        if !self.is_stale {
            return;
        }
        let photos = self.library.photos();
        let is_other_list = photos.len() != self.index.len()
            || !photos
                .iter()
                .all(|photo| self.index.contains_key(&photo.id));
        match SORT_INTERVAL.checked_sub(self.sorted_at.elapsed()) {
            Some(wait) if !is_other_list => ctx.request_repaint_after(wait),
            _ => self.refresh(),
        }
    }

    fn update_quit(&mut self, ctx: &egui::Context) {
        let pending = pending_saves(&self.library);
        let errors = self.library.errors().len();
        let now = Instant::now();
        if ctx.input(|input| input.viewport().close_requested()) && self.quit != Quit::Now {
            self.quit.request(pending, errors, now);
            if self.quit != Quit::Now {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                // The message has to be seen.
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
        } else if self.quit.is_open() {
            self.quit.update(pending, errors, now);
            if self.quit == Quit::Now {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
        if self.quit.is_open() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn notice_focus(&mut self, ctx: &egui::Context) {
        let is_focused = ctx.input(|input| input.viewport().focused.unwrap_or(true));
        if is_focused && !self.was_focused {
            self.library.refocused();
            self.tree.refresh();
        }
        self.was_focused = is_focused;
    }
}

/// How many ratings and labels are not on disk yet.
///
/// TODO: `library.pending_saves()`, once `Library` has it. Until then the window
/// closes at once, and `on_exit` waits for the saves.
pub(crate) fn pending_saves(_library: &Library) -> usize {
    0
}

/// Deletes the images stored on disk.
///
/// TODO: `library.clear_cache()`, once `Library` has it, and a button that calls
/// this. There is no button before that, because it would do nothing.
#[expect(dead_code, reason = "waits for `Library::clear_cache`")]
pub(crate) fn clear_cache(_library: &mut Library) {}

impl eframe::App for CullerApp {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.notice_focus(ctx);
        self.poll(ctx);
        self.update_quit(ctx);
        self.settings_file.save(&self.settings);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        platform::tag_display_p3(frame);
        if !self.quit.is_open() {
            for command in command::pressed(ui.ctx()) {
                self.run(command);
            }
        }
        self.textures.begin_frame(self.grid.image_pixels());
        ui::show(ui, self);
        self.textures.end_frame();
    }

    /// Also reached when the system ends the app without asking.
    fn on_exit(&mut self) {
        self.settings_file.save(&self.settings);
        self.settings_file.close();
        self.library.shutdown();
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        theme::GRID.to_normalized_gamma_f32()
    }
}

/// Opens the window and returns when it is closed.
pub fn run(config: Config) -> eframe::Result {
    let icon = include_bytes!("../assets/icon.png");
    let icon = eframe::icon_data::from_png_bytes(icon).expect("the icon is a PNG");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("BenPhotoCuller")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([900.0, 600.0])
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "BenPhotoCuller",
        options,
        Box::new(|cc| {
            platform::prepare_window(cc);
            Ok(Box::new(CullerApp::new(&cc.egui_ctx, config)))
        }),
    )
}
