//! The window: its state, and what each command does to it.
//!
//! In every frame, `logic` takes in what other threads have done, and `ui`
//! draws. Nothing here reads a file or waits. A new frame is asked for by
//! `Library` and `Tree` when they have news, and by egui for input.

mod clocks;
mod compare;
pub mod drag;
mod file_work;
pub(crate) mod files;
mod filter;
mod folders;
mod inspect;
mod loupe;
pub(crate) mod new_folder;
pub mod open_in;
mod progress;
mod rename;
mod search;
pub(crate) mod shortcuts;
mod stacks;
mod views;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use culler_core::{Filter, Options, Photo, PhotoId, Section, Selection, Sort, visible};
use culler_xmp::{Change, Rating};
use eframe::egui::{self, ViewportCommand};

use crate::command::{self, Command};
use crate::exposure::Exposures;
use crate::icons::{IconSource, Icons, system};
use crate::library::{Found, Library, LibraryConfig, Look, UndoHint};
use crate::numbers::count;
use crate::platform;
use crate::quit::{self, Quit};
use crate::settings::{Settings, SettingsFile};
use crate::textures::Textures;
use crate::theme;
use crate::title_bar::{self, TitleBar};
use crate::tree::{ChooseFolder, ListVolumes, Root, Tree};
use crate::ui;
use crate::ui::filter_bar::{Choices, SectionState};
use crate::ui::folders::PanelState;
use crate::ui::grid::GridState;
use crate::ui_zoom::UiZoom;
use crate::unsaved::{self, Answer, Ask, Unsaved};
use crate::update::{self, Fetch, OpenPage, Updates};
pub(crate) use clocks::{AROUND, Cameras, ClockWindow, Draft, Moment};
use compare::CompareState;
pub(crate) use compare::Pane;
use drag::{DragSystem, PhotoDrag};
use file_work::FileWorkState;
pub use files::ChooseTarget;
use files::FileWindow;
use inspect::Inspection;
pub(crate) use inspect::why_no_focus;
use loupe::LoupeState;
pub(crate) use loupe::{Around, Message, Said};
use new_folder::NewFolders;
use open_in::{OpenIn, OtherApps};
pub(crate) use rename::{About, Names, Refusal, RenameWindow, Stage};
pub(crate) use search::NameSearch;
use shortcuts::Shortcuts;
pub(crate) use stacks::InStack;
use stacks::StackState;

/// How often the grid is sorted again while metadata arrives.
const SORT_INTERVAL: Duration = Duration::from_millis(300);
/// News from other threads within this time share a frame.
const WAKE_DELAY: Duration = Duration::from_millis(20);
/// The program that decodes photos, as its file is called beside the app.
#[cfg(not(windows))]
pub(crate) const DECODER: &str = "culler-decoder";
/// Windows starts it without the ending too, but does not find the file so.
#[cfg(windows)]
pub(crate) const DECODER: &str = "culler-decoder.exe";

/// Where things are. Tests give temporary folders.
pub struct Config {
    pub library: LibraryConfig,
    pub settings: Settings,
    pub settings_file: SettingsFile,
    /// Folders that are always in the tree.
    pub places: Vec<Root>,
    pub volumes: ListVolumes,
    pub icons: IconSource,
    pub choose_folder: ChooseFolder,
    /// For photos that are moved or copied.
    pub choose_target: ChooseTarget,
    pub other_apps: OtherApps,
    /// For photos that are dragged out of the window.
    pub drag: DragSystem,
    /// What is wrong with the app as installed.
    pub problem: Option<String>,
    pub unsaved: Unsaved,
    /// Asks for the latest release. Only `run` does so without the user.
    pub fetch_release: Fetch,
    /// For the page of a release.
    pub open_page: OpenPage,
    /// For ratings that can neither be saved nor noted at the end.
    pub ask_at_end: Ask,
}

impl Config {
    /// Reads files, so it has to be called before the window opens.
    ///
    /// `CULLER_CONFIG_DIR` replaces the usual folder. Only the app itself asks with
    /// `unsaved::system_message`, which shows on the screen.
    pub fn from_environment(ask_at_end: Ask) -> Self {
        let usual = platform::folders();
        let chosen = std::env::var_os("CULLER_CONFIG_DIR").filter(|value| !value.is_empty());
        let config_folder = chosen.map_or_else(
            || {
                let usual = usual.as_ref().map(|all| all.config.clone());
                usual
                    .unwrap_or_else(std::env::temp_dir)
                    .join("BenPhotoCuller")
            },
            PathBuf::from,
        );

        let app = std::env::current_exe().unwrap_or_default();
        let decoder = app.with_file_name(DECODER);
        let (settings, settings_file) = SettingsFile::open(config_folder.join("settings.json"));
        let mut places = Vec::new();
        if let Some(usual) = usual {
            for (name, path) in [("Home", usual.home), ("Pictures", usual.pictures)] {
                let name = name.to_owned();
                places.push(Root { path, name });
            }
        }
        Self {
            unsaved: Unsaved::open(config_folder.join("unsaved.txt")),
            ask_at_end,
            problem: missing_decoder(&decoder),
            library: LibraryConfig {
                journal: Some(config_folder.join("file-work.jsonl")),
                ..LibraryConfig::new(decoder)
            },
            settings,
            settings_file,
            places,
            volumes: Arc::new(platform::volumes),
            choose_folder: Arc::new(|start, chosen| {
                let message = "Choose the folder that takes the place of this favorite.";
                platform::choose_folder(&start, message, chosen);
            }),
            choose_target: Arc::new(|start, message, chosen| {
                platform::choose_folder(&start, message, chosen);
            }),
            icons: system(),
            other_apps: open_in::system(),
            drag: drag::system(),
            fetch_release: update::system(),
            open_page: Arc::new(platform::open_page),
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
    /// Two to four selected photos share it.
    Compare,
}

/// What the grid shows in one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Cell {
    Folder(PathBuf),
    Photo(PhotoId),
}

/// What the toolbar and the status bar say about the folder.
#[derive(Default)]
pub(crate) struct Summary {
    /// How often the photos have been counted.
    pub number: usize,
    /// How many are rated, labeled or rejected.
    pub reviewed: usize,
    /// What the filter lists.
    pub options: BTreeMap<Section, Options>,
}

/// What the status bar says for a moment.
pub(crate) struct News {
    pub text: String,
    /// When it was first drawn.
    pub since: Option<f64>,
}

fn found_text(found: &Found) -> String {
    let counts = [
        (found.new, "new"),
        (found.changed, "changed"),
        (found.gone, "gone"),
    ];
    let counts = counts.iter().filter(|(number, _)| *number > 0);
    let counts: Vec<_> = counts
        .map(|(number, what)| format!("{} {what}", count(*number)))
        .collect();
    let what = match (counts.is_empty(), found.has_other_folders) {
        (false, _) => format!("{}.", counts.join(", ")),
        (true, true) => "The folders in it have changed.".to_owned(),
        (true, false) => "Nothing has changed.".to_owned(),
    };
    format!("Folder refreshed. {what}")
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
    pub updates: Updates,
    pub(crate) open_page: OpenPage,
    /// The title bar of the window, which the black bar takes the place of.
    pub title_bar: TitleBar,
    pub ui_zoom: UiZoom,
    /// Where the focused photo would be, the last frame had no room to show it.
    pub(crate) lacks_room: bool,
    /// That was for want of width alone, which hiding the side panels gives.
    pub(crate) lacks_width: bool,
    /// The system has taken over the press that moves the window.
    pub(crate) is_moving_window: bool,
    pub(crate) grid: GridState,
    pub(crate) panel: PanelState,
    pub(crate) filter_bar: SectionState,
    pub(crate) search: NameSearch,
    pub(crate) filter_choices: Choices,
    pub(crate) loupe: LoupeState,
    pub(crate) compare: CompareState,
    pub(crate) stacks: StackState,
    pub(crate) clocks: ClockWindow,
    pub(crate) rename: Option<RenameWindow>,
    pub(crate) open_in: OpenIn,
    pub(crate) file_work: FileWorkState,
    pub(crate) files: FileWindow,
    pub(crate) new_folder: NewFolders,
    pub(crate) drag: PhotoDrag,
    pub(crate) inspection: Inspection,
    pub(crate) message: Message,
    pub(crate) news: Option<News>,
    pub(crate) icons: Icons,
    pub(crate) choose_folder: ChooseFolder,
    /// The folders in the open one that the grid shows, before the photos.
    pub(crate) tiles: Arc<[PathBuf]>,
    /// The focused one of them. A folder is never selected: while one has the
    /// focus, no photo is.
    tile: Option<PathBuf>,
    /// The one that had the focus when that was given up. The arrow keys go on from
    /// there.
    last_tile: Option<PathBuf>,
    /// In the filmstrip, the focus is on the first photo, whichever that is, until the
    /// folder is loaded or the user does something. See `follow_first`.
    follows_first: bool,
    /// Which side panels, the folders and the details, the key has hidden. `None` once
    /// one of them is there again.
    hidden_panels: Option<(bool, bool)>,
    /// The folder to focus once those in the open one are known.
    arriving: Option<PathBuf>,
    pub(crate) textures: Textures,
    pub(crate) tree: Tree,
    pub(crate) summary: Summary,
    pub(crate) problem: Option<String>,
    settings_file: SettingsFile,
    pub(crate) unsaved: Unsaved,
    ask_at_end: Ask,
    /// Why unsaved ratings cannot be noted for the next start, once that is known. While
    /// the user is asked whether to quit with some.
    pub(crate) note_fault: Option<Arc<OnceLock<Option<String>>>>,
    /// Something is not saved yet, for those who may end the app.
    /// Also while files are being moved.
    pub(crate) is_unsaved: Arc<AtomicBool>,
    /// The same for photos on their way to other apps, see `quit::calls_off`.
    pub(crate) is_handing_over: Arc<AtomicBool>,
    /// Set by the system before it asks the window to close for a logout, a restart
    /// or a shutdown.
    #[doc(hidden)]
    pub is_logout: Arc<AtomicBool>,
    /// Photos that keep their place in the grid whatever changes about them, as
    /// they were when they got it: the focused and the selected ones, and until
    /// the focus moves, those that were before. So what was just rated stays
    /// where it is, and nothing takes the place of a photo that a key is meant
    /// for.
    held: HashMap<PhotoId, Photo>,
    /// The photos that passed the filter when last counted, and that filter.
    passing: HashSet<PhotoId>,
    counted_for: Filter,
    /// The photo that was clicked last, even if that took it out of the
    /// selection. It is held until the focus moves.
    clicked: Option<PhotoId>,
    /// The cell that the very last click was on, if it was on one.
    last_click: Option<Cell>,
    /// The same for the click before the one in this frame: the first half, if
    /// this is a double click.
    first_click: Option<Cell>,
    /// The button went down beside an open menu, so the click closes that menu and
    /// does nothing to photos or folders. Whatever a click outside of menus does to
    /// them must check this first: `response.clicked() && !app.is_dismissing`.
    pub(crate) is_dismissing: bool,
    /// When and where a click closed a window. Its second half, if it becomes a
    /// double click, does nothing to what was behind.
    closed_by_click: Option<(f64, egui::Pos2)>,
    /// The photos are in another order than when they were last drawn.
    is_reordered: bool,
    /// The pointer was used, and another click may follow. Until then nothing
    /// that a click causes may move the cells: see `settle`.
    is_settling: bool,
    /// The focus has moved, so that photos are held that need not be.
    is_release_due: bool,
    /// The focus has moved by a click, and may be out of view.
    is_reveal_due: bool,
    /// The focus that was highlighted when the last frame was done.
    seen_focus: Option<Cell>,
    /// The keyboard was in a text field when the last frame was done, so what is
    /// typed is for that.
    was_typing: bool,
    pub(crate) shortcuts: Shortcuts,
    /// Text for the clipboard.
    copied: Option<String>,
    /// Where each photo was in the library when last looked up.
    index: HashMap<PhotoId, usize>,
    /// The photos have changed since the grid was last sorted.
    is_stale: bool,
    /// The open folder could not be read when last looked.
    had_fault: bool,
    sorted_at: Instant,
    was_focused: bool,
}

impl CullerApp {
    pub fn new(ctx: &egui::Context, config: Config) -> Self {
        theme::apply(ctx);
        let waker = ctx.clone();
        let wake = Arc::new(move || waker.request_repaint_after(WAKE_DELAY));
        let mut library = Library::new(config.library, wake.clone());
        library.set_clocks(config.settings.clocks.clone());
        let tree = Tree::new(config.places, config.volumes, wake.clone());
        let waker = ctx.clone();
        let exposures = Exposures::new(move || waker.request_repaint());
        let icons = Icons::new(config.icons, wake.clone());
        let open_in = OpenIn::new(config.other_apps, wake.clone());
        let files = FileWindow::new(config.choose_target, wake.clone());
        let updates = Updates::new(config.fetch_release, wake.clone());
        config.settings_file.when_it_fails(wake);
        let mut app = Self {
            library,
            selection: Selection::default(),
            filter: Filter::default(),
            sort: config.settings.sort,
            settings: config.settings,
            mode: Mode::Grid,
            look: Look::Edited,
            quit: Quit::No,
            updates,
            open_page: config.open_page,
            grid: GridState::default(),
            panel: PanelState::default(),
            filter_bar: SectionState::default(),
            search: NameSearch::default(),
            filter_choices: Choices::default(),
            title_bar: TitleBar::default(),
            ui_zoom: UiZoom::default(),
            lacks_room: false,
            lacks_width: false,
            is_moving_window: false,
            loupe: LoupeState::default(),
            compare: CompareState::default(),
            stacks: StackState::default(),
            clocks: ClockWindow::default(),
            rename: None,
            open_in,
            file_work: FileWorkState::default(),
            files,
            new_folder: NewFolders::default(),
            drag: PhotoDrag::new(config.drag),
            inspection: Inspection::new(exposures),
            message: Message::default(),
            icons,
            choose_folder: config.choose_folder,
            tiles: Arc::default(),
            tile: None,
            last_tile: None,
            follows_first: false,
            hidden_panels: None,
            arriving: None,
            textures: Textures::default(),
            tree,
            summary: Summary::default(),
            problem: config.problem,
            settings_file: config.settings_file,
            unsaved: config.unsaved,
            ask_at_end: config.ask_at_end,
            note_fault: None,
            is_unsaved: Arc::default(),
            is_handing_over: Arc::default(),
            is_logout: Arc::default(),
            held: HashMap::new(),
            passing: HashSet::new(),
            counted_for: Filter::default(),
            clicked: None,
            last_click: None,
            first_click: None,
            is_dismissing: false,
            closed_by_click: None,
            is_reordered: false,
            is_settling: false,
            is_release_due: false,
            is_reveal_due: false,
            seen_focus: None,
            was_typing: false,
            shortcuts: Shortcuts::default(),
            copied: None,
            news: None,
            index: HashMap::new(),
            is_stale: false,
            had_fault: false,
            sorted_at: Instant::now(),
            was_focused: true,
        };
        if let Some(folder) = app.settings.last_folder.clone() {
            app.show_in_tab(&folder);
            app.open(folder);
        }
        app
    }

    /// For the program itself, when it starts.
    pub fn check_at_launch(&mut self) {
        if self.settings.check_for_updates {
            self.updates.check_quietly();
        }
    }

    /// Shows the photos of another folder, or of the same one from the start.
    pub fn open(&mut self, folder: PathBuf) {
        self.leave(&folder);
        self.leave_filter(&folder);
        self.leave_search(&folder);
        self.library
            .open(folder.clone(), self.settings.include_subfolders);
        self.repeat_refusal();
        self.tiles = Arc::clone(self.library.folders());
        self.settings.last_folder = Some(folder);
        self.selection = Selection::default();
        self.mode = Mode::Grid;
        self.follows_first = self.is_strip();
        self.message = Message::default();
        self.news = None;
        self.grid = GridState::default();
        self.grid.start_over(false);
        self.textures.clear();
        self.held.clear();
        self.stacks = StackState::default();
        self.clocks = ClockWindow::default();
        self.rename = None;
        self.files.close();
        self.open_in.question = None;
        self.clicked = None;
        self.last_click = None;
        self.first_click = None;
        self.is_settling = false;
        self.is_release_due = false;
        self.is_reveal_due = false;
        self.seen_focus = None;
        self.refresh();
    }

    pub fn run(&mut self, command: Command) {
        match command {
            Command::Move { dx, dy, extend } => self.move_focus(dx, dy, extend),
            Command::Rate(stars) => {
                let focused = self.selection.focused();
                self.rate_by_key(Rating::Stars(stars));
                self.show_marks_of(focused);
            }
            Command::ToggleReject => {
                let focused = self.selection.focused();
                let rating = self.or_clear(&self.targets(), Rating::Rejected);
                self.rate_by_key(rating);
                self.show_marks_of(focused);
            }
            Command::KeepSelected => self.keep_selected(),
            Command::ToggleStack => self.toggle_focused_stack(),
            Command::ToggleLabel(label) => {
                let targets = self.targets();
                let has_label = |photo: &Photo| photo.xmp.label.as_ref() == Some(&label);
                let label = (!self.all(&targets, has_label)).then_some(label.clone());
                let change = Change {
                    rating: None,
                    label: Some(label),
                };
                self.library.mark(&targets, change);
                self.refresh();
                self.grid.reveal_focus();
                self.show_marks_of(self.selection.focused());
            }
            Command::ToggleLoupe if self.mode == Mode::Grid => self.open_loupe(),
            Command::ToggleLoupe | Command::Back => self.step_back(),
            Command::ToggleCompare => self.toggle_compare(),
            Command::ToggleFullScreen => self.toggle_full_screen(),
            Command::OpenFolder => {
                if let Some(folder) = self.tile.clone() {
                    self.go_to(folder);
                }
            }
            Command::OpenParent => {
                // In the loupe, up is the previous photo.
                if self.mode == Mode::Grid
                    && let Some(parent) = self.parent()
                {
                    self.go_to(parent);
                }
            }
            Command::SelectAll => {
                if self.mode == Mode::Grid {
                    self.change_selection(Selection::select_all);
                }
            }
            Command::UnselectAll => self.unselect_all(),
            Command::Search => self.open_search(),
            Command::NextUnreviewed => self.go_to_unreviewed(),
            Command::CopyNames => self.copy_names_by_key(),
            Command::Rename => self.open_rename(self.compared_or_targets()),
            Command::ReadAgain => self.read_again(),
            Command::Trash => self.open_trash(self.compared_or_targets()),
            Command::ToggleZoom => self.loupe.toggle = Some(Around::Pointer),
            Command::ToggleLook => {
                self.look = match self.look {
                    Look::Original => Look::Edited,
                    _ => Look::Original,
                };
                // Elsewhere, a line above the photos says so.
                if self.is_full_screen() {
                    let text = match self.look {
                        Look::Original => "Original look, without edits",
                        _ => "Edited look",
                    };
                    self.say(Said::Text(text.into()));
                }
            }
            Command::ToggleFocus => self.toggle_focus(),
            Command::ZoomToFocus => self.loupe.toggle = Some(Around::Focus),
            Command::ToggleWarnings => {
                self.settings.shows_warnings = !self.settings.shows_warnings;
            }
            Command::TogglePanels => self.toggle_panels(),
            Command::Undo => {
                let hint = self.library.next_undo();
                if self.may_change_files(hint, "undo it", crate::words::own("Cmd+Z")) {
                    self.step_history("Undone", Library::undo);
                }
            }
            Command::Redo => {
                let hint = self.library.next_redo();
                if self.may_change_files(hint, "do it again", crate::words::own("Shift+Cmd+Z")) {
                    self.step_history("Redone", Library::redo);
                }
            }
        }
    }

    /// Nobody would see files move that are not in the open folder. So the first
    /// `keys` only tell what would happen. They count again once that message is
    /// gone.
    fn may_change_files(&mut self, hint: Option<UndoHint>, what: &str, keys: &str) -> bool {
        let Some(UndoHint::Files {
            text,
            is_elsewhere: true,
        }) = hint
        else {
            return true;
        };
        let question = format!("This was in another folder: {text}. Press {keys} again to {what}.");
        if self.library.notice() == Some(&question) {
            return true;
        }
        self.library.notify(question);
        false
    }

    /// Hides both side panels. If there is none, those come back that this hid, or
    /// both if it did not hide them.
    fn toggle_panels(&mut self) {
        if self.is_full_screen() {
            return;
        }
        let shown = (self.settings.shows_folders, self.settings.shows_details);
        let next = match shown {
            (false, false) => self.hidden_panels.take().unwrap_or((true, true)),
            _ => {
                self.hidden_panels = Some(shown);
                (false, false)
            }
        };
        (self.settings.shows_folders, self.settings.shows_details) = next;
    }

    fn move_focus(&mut self, dx: isize, dy: isize, extend: bool) {
        match self.mode {
            Mode::Grid if self.is_strip() => self.move_in_strip(dx + dy, extend),
            Mode::Grid => self.move_in_grid(dx, dy, extend),
            // Here up and down are the previous and next photo too.
            Mode::Loupe if !self.is_comparing() => {
                self.step_in_loupe(dx + dy);
            }
            Mode::Loupe | Mode::Compare => self.move_in_compare(dx + dy),
        }
        self.release();
        self.grid.reveal_focus();
    }

    pub(crate) fn click(&mut self, id: PhotoId, modifiers: egui::Modifiers) {
        // Also one that is taken out of the selection: the user points at it.
        self.hold(&[id]);
        self.change_selection(|selection| {
            if modifiers.command {
                selection.toggle(id);
            } else if modifiers.shift {
                selection.extend_to(id);
            } else {
                selection.click(id);
            }
        });
        self.clicked = Some(id);
        self.last_click = Some(Cell::Photo(id));
        self.is_settling = true;
    }

    /// Keeps track of what is clicked. To be called in each frame, before
    /// anything reacts to a click: one on a button or in a menu counts too, so
    /// that it is not taken for one on the photo clicked before.
    fn notice_click(&mut self, ctx: &egui::Context) {
        let press = |event: &egui::Event| match event {
            egui::Event::PointerButton {
                pos, pressed: true, ..
            } => Some(*pos),
            _ => None,
        };
        let (pressed, is_over) = ctx.input(|input| {
            let pointer = &input.pointer;
            let is_over = !pointer.any_down() && !pointer.any_released();
            (input.events.iter().find_map(press), is_over)
        });
        self.is_dismissing &= !is_over;
        // Now, because a menu that is drawn before the photos has closed by then.
        if let Some(at) = pressed {
            let layer = ctx.layer_id_at(at);
            let is_beside = layer.is_none_or(|layer| layer.order < egui::Order::Foreground);
            self.is_dismissing =
                (is_beside && egui::Popup::is_any_open(ctx)) || self.is_second_half(ctx, at);
        }
        let (is_click, count) = ctx.input(|input| {
            let is_release = |event: &&egui::Event| {
                matches!(event, egui::Event::PointerButton { pressed: false, .. })
            };
            let count = input.events.iter().filter(is_release).count();
            (input.pointer.any_click(), count)
        });
        if is_click {
            let last = self.last_click.take();
            // With both halves in one frame, nothing moved in between.
            self.first_click = last.filter(|_| count == 1);
            self.stacks.notice_click();
        }
    }

    /// To be called when a window has closed. If that was by a click, a second one
    /// right after it was meant for the window.
    pub(crate) fn note_closed(&mut self, ctx: &egui::Context) {
        self.closed_by_click = ctx.input(|input| {
            let at = input.pointer.interact_pos();
            at.filter(|_| input.pointer.any_click())
                .map(|at| (input.time, at))
        });
    }

    fn is_second_half(&mut self, ctx: &egui::Context, at: egui::Pos2) -> bool {
        let now = ctx.input(|input| input.time);
        // The sheet closes before this, maybe by a click that is all in this frame.
        let earlier = self.closed_by_click.take_if(|(time, _)| *time < now);
        let Some((time, first)) = earlier else {
            return false;
        };
        ctx.options(|options| {
            let options = &options.input_options;
            now - time <= options.max_double_click_delay
                && first.distance(at) <= options.max_click_dist
        })
    }

    /// Opens what the first of the two clicks was on. `seen` is what is there
    /// now, for when the first was not on a cell.
    pub(crate) fn double_click(&mut self, seen: Cell) {
        let id = match self.first_click.take().unwrap_or(seen) {
            Cell::Photo(id) => id,
            Cell::Folder(folder) => {
                // Else it has been deleted since.
                if self.tiles.contains(&folder) {
                    self.go_to(folder);
                }
                return;
            }
        };
        self.click(id, egui::Modifiers::NONE);
        // Else it has been deleted since.
        if self.selection.focused() == Some(id) {
            self.run(Command::ToggleLoupe);
            self.loupe.is_opened_by_click = true;
        }
    }

    /// Whether the click before the one in this frame was on `cell`, and not on
    /// one of its marks. A quick click on a star before a double click makes
    /// egui count three clicks.
    pub(crate) fn was_clicked_before(&self, cell: &Cell) -> bool {
        self.first_click.as_ref() == Some(cell)
    }

    /// Changes the selection. If that moves the focus, the photos that were held
    /// before are to be released: at once after a key, later after a click.
    fn change_selection(&mut self, change: impl FnOnce(&mut Selection)) {
        let before = self.selection.focused();
        self.follows_first = false;
        change(&mut self.selection);
        if self.selection.focused().is_some() {
            self.tile = None;
            self.last_tile = None;
        }
        self.hold(&self.selection.ids());
        if self.selection.focused() != before {
            self.clicked = None;
            self.is_release_due = true;
        }
    }

    /// If the focus has moved, only what is selected or was clicked last is
    /// still held in place.
    fn release(&mut self) {
        if !std::mem::take(&mut self.is_release_due) {
            return;
        }
        let count = self.held.len();
        let (selection, clicked) = (&self.selection, self.clicked);
        self.held
            .retain(|&id, _| selection.contains(id) || clicked == Some(id));
        if self.renew_stacks() || self.held.len() != count {
            self.arrange();
        }
    }

    /// Does what was put off after a click, once the cells need no longer stay
    /// where they are for the pointer.
    ///
    /// Releasing photos closes the gaps they leave, and scrolling moves all
    /// cells. If that happened right after a click, the second half of a double
    /// click, or a quick click on another photo, would reach a cell that slid
    /// under the pointer. So it waits until no button is down, a next click would
    /// not make a double click, and the pointer has come to rest: while it
    /// moves, the user is aiming at a cell. A key needs no such wait, because it
    /// acts on the selection, wherever that is.
    ///
    /// Only for frames that are drawn: while the window is hidden, the clock of
    /// egui stands still, and there is nothing to click.
    fn settle(&mut self, ctx: &egui::Context) {
        if !self.is_settling {
            return;
        }
        if !Self::is_at_rest(ctx) {
            return;
        }
        self.is_settling = false;
        self.release();
        if std::mem::take(&mut self.is_reveal_due) {
            self.grid.reveal_focus();
        }
        if self.is_stale || self.has_other_tiles() {
            // For `poll`, which has waited too.
            ctx.request_repaint();
        }
    }

    /// Whether what is under the pointer may move. If not, a frame is drawn when it
    /// may.
    pub(crate) fn is_at_rest(ctx: &egui::Context) -> bool {
        let delay = ctx.options(|options| options.input_options.max_double_click_delay) as f32;
        let (is_down, since) = ctx.input(|input| {
            let pointer = &input.pointer;
            let since = pointer.time_since_last_click();
            let since = since.min(pointer.time_since_last_movement());
            (pointer.any_down(), since)
        });
        // Letting go draws a frame.
        if !is_down && since <= delay {
            let rest = Duration::from_secs_f32(delay - since) + Duration::from_millis(1);
            ctx.request_repaint_after(rest);
        }
        !is_down && since > delay
    }

    /// From now on, `ids` keep their place.
    fn hold(&mut self, ids: &[PhotoId]) {
        for &id in ids {
            if !self.held.contains_key(&id)
                && let Some(photo) = self.photo(id)
            {
                let photo = photo.clone();
                self.held.insert(id, photo);
            }
        }
    }

    /// The photos that a key changes: the selected ones, or the one in the loupe.
    pub(crate) fn targets(&self) -> Vec<PhotoId> {
        match self.mode {
            Mode::Grid => self.selection.ids(),
            Mode::Loupe | Mode::Compare => self.selection.focused().into_iter().collect(),
        }
    }

    /// The photos that a click on a mark of `id` changes.
    pub(crate) fn targets_of_click(&self, id: PhotoId) -> Vec<PhotoId> {
        if self.selection.contains(id) {
            self.targets()
        } else {
            vec![id]
        }
    }

    fn all(&self, targets: &[PhotoId], is_so: impl Fn(&Photo) -> bool) -> bool {
        targets.iter().all(|&id| self.photo(id).is_none_or(&is_so))
    }

    /// `rating`, or no stars if all of `targets` have that rating already.
    pub(crate) fn or_clear(&self, targets: &[PhotoId], rating: Rating) -> Rating {
        if self.all(targets, |photo| photo.xmp.rating == Some(rating)) {
            Rating::Stars(0)
        } else {
            rating
        }
    }

    fn rate_by_key(&mut self, rating: Rating) {
        // The photo may have been scrolled away.
        self.grid.reveal_focus();
        if self.rate(&self.targets(), rating) {
            self.release();
        }
    }

    /// Rates the photo whose mark was clicked, or the selection it is part of.
    pub(crate) fn rate_by_click(&mut self, id: PhotoId, rating: Rating) {
        let targets = self.targets_of_click(id);
        self.is_settling = true;
        self.clicked = None;
        if !self.selection.contains(id) {
            self.click(id, egui::Modifiers::NONE);
        }
        self.is_reveal_due |= self.rate(&targets, rating);
        // A star is no first half of a double click.
        self.last_click = None;
    }

    /// Returns whether that moved the focus to the next photo.
    fn rate(&mut self, targets: &[PhotoId], rating: Rating) -> bool {
        // Before anything can move, and held so that it is still there after.
        let next = match targets {
            [single] if self.settings.auto_advance && !self.is_comparing() => self.after(*single),
            _ => None,
        };
        self.hold(next.as_slice());
        let change = Change {
            rating: Some(rating),
            label: None,
        };
        self.library.mark(targets, change);
        self.refresh();
        if let Some(next) = next {
            self.turn_to(next);
        }
        next.is_some()
    }

    /// The next photo on screen that has not been deleted meanwhile.
    fn after(&self, id: PhotoId) -> Option<PhotoId> {
        let shown = self.lineup();
        let at = shown.iter().position(|&other| other == id)?;
        let mut others = shown[at + 1..].iter().copied();
        others.find(|&id| self.photo(id).is_some())
    }

    pub fn photo(&self, id: PhotoId) -> Option<&Photo> {
        let photos = self.library.photos();
        let expected = self.index.get(&id).and_then(|&index| photos.get(index));
        // The library may have changed since.
        expected
            .filter(|photo| photo.id == id)
            .or_else(|| photos.iter().find(|photo| photo.id == id))
    }

    pub(crate) fn settings_problem(&mut self) -> Option<&str> {
        self.settings_file.problem()
    }

    /// Counts the photos, and shows those that pass the filter now, in the order
    /// of now. For when photos, their ratings or the filter have changed: with
    /// thousands of photos, this takes a while.
    fn refresh(&mut self) {
        let (mut summary, passing) = self.sift();
        summary.number = self.summary.number + 1;
        self.summary = summary;
        self.passing = passing.into_iter().collect();
        self.counted_for = self.filter.clone();
        let photos = self.library.photos();
        self.index = photos.iter().map(|photo| photo.id).zip(0..).collect();
        self.held.retain(|id, held| {
            let photo = self.index.get(id).map(|&index| &photos[index]);
            // One that was not known yet is no place to keep.
            if held.captured.is_none()
                && let Some(photo) = photo
            {
                held.captured = photo.captured;
                held.captured_nanos = photo.captured_nanos;
            }
            photo.is_some()
        });
        self.search.follow(self.library.photos());
        self.grid.shapes_changed();
        self.arrange();
        self.is_stale = false;
        self.sorted_at = Instant::now();
    }

    /// Shows the photos that passed when last counted and that the search finds,
    /// and those that are held.
    fn arrange(&mut self) {
        let passes =
            |photo: &Photo| self.passing.contains(&photo.id) && self.search.shows(photo.id);
        let shown = visible(self.library.photos(), passes, self.sort, &self.held);
        let mut heirs = self.library.take_heirs();
        heirs.retain(|(_, raw)| shown.contains(raw));
        for &(part, raw) in &heirs {
            if self.selection.contains(part) {
                self.selection.replace(part, raw);
            }
        }
        self.search.count_hidden(&shown);
        let shown = self.cells_of(shown);
        // Where the arrows go on from, if nothing is selected.
        for (part, raw) in heirs {
            self.selection.replace(part, self.stacks.shown_for(raw));
        }
        if shown != self.selection.visible() {
            self.selection.set_visible(shown);
            self.focus_heir();
            self.grid.list_changed();
        }
        self.follow_first();
        if !self.follows_first {
            self.hold(&self.selection.ids());
        }
        if self.selection.focused().is_none() {
            self.mode = Mode::Grid;
        }
    }

    /// To be called when the user has changed the filter, the search or
    /// the order.
    pub(crate) fn view_changed(&mut self) {
        self.held.clear();
        self.settings.sort = self.sort;
        match self.filter == self.counted_for {
            true => self.arrange(),
            false => self.refresh(),
        }
        self.grid.start_over(self.focused_cell().is_some());
    }

    /// Takes in what other threads have done.
    fn poll(&mut self, ctx: &egui::Context) {
        self.updates.poll();
        self.tree.poll();
        self.take_tree_news();
        self.is_stale |= self.library.poll();
        self.take_found();
        self.update_file_work();
        self.update_new_folder(ctx);
        // Its drive may have been away for so short a time that nobody noticed.
        let has_fault = self.library.folder_fault().is_some();
        // And the panel is to say the same as the middle of the window.
        if std::mem::replace(&mut self.had_fault, has_fault) != has_fault {
            self.tree.refresh();
        }
        if self.has_other_tiles() && !self.is_settling && !self.has_waiting_folders() {
            self.update_tiles();
        }
        if !self.is_stale {
            return;
        }
        let photos = self.library.photos();
        let is_other_list = photos.len() != self.index.len()
            || !photos
                .iter()
                .all(|photo| self.index.contains_key(&photo.id));
        if self.is_settling && !is_other_list {
            return;
        }
        match SORT_INTERVAL.checked_sub(self.sorted_at.elapsed()) {
            Some(wait) if !is_other_list => ctx.request_repaint_after(wait),
            _ => self.refresh(),
        }
    }

    fn update_quit(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.viewport().close_requested()) {
            self.take_folder_name(true);
        }
        let files = self.library.file_progress();
        let left = quit::Left {
            is_moving_files: files.is_some(),
            is_stopping: files.is_some_and(|files| files.is_stopping),
            pending: self.library.pending_saves()
                + self.open_in.on_their_way()
                + usize::from(self.is_naming_folder()),
            errors: self.library.errors().len(),
        };
        let now = Instant::now();
        if ctx.input(|input| input.viewport().close_requested()) && self.quit != Quit::Now {
            self.quit.request(left, now);
            if self.quit != Quit::Now {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                // The message has to be seen.
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
        } else if self.quit.is_open() {
            self.quit.update(left, now);
            if self.quit == Quit::Now && self.open_in.has_unread() {
                self.quit = Quit::No;
            }
            if self.quit == Quit::Now {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
        if matches!(self.quit, Quit::AskUnsaved { .. } | Quit::AskFailed) {
            self.note_fault.get_or_insert_with(|| {
                let lost = self.library.unsaved();
                self.unsaved.check(lost.iter().map(unsaved::line).collect())
            });
        } else {
            self.note_fault = None;
        }
        if self.quit.is_open() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn note_unsaved(&self) {
        let is_unsaved = self.library.pending_saves() > 0 || self.library.is_working_on_files();
        let is_handing_over = self.open_in.on_their_way() > 0;
        // Else a drive that never answers would call off every logout.
        let is_late = self.quit.is_late(Instant::now());
        for (flag, is_so) in [
            (&self.is_unsaved, is_unsaved),
            (&self.is_handing_over, is_handing_over),
        ] {
            flag.store(is_so && !is_late, Ordering::SeqCst);
        }
    }

    /// Reads the open folder again, and looks at the folders in the panel.
    pub(crate) fn read_again(&mut self) {
        if self.library.read_again() {
            self.news = None;
            self.tree.refresh();
        }
    }

    fn take_found(&mut self) {
        // There is one place for messages there, and another may say that a rating was
        // refused. What was found waits until it is gone.
        if self.is_full_screen() && self.message.said.is_some() {
            return;
        }
        let Some(found) = self.library.take_found() else {
            return;
        };
        let text = found_text(&found);
        // There is no status bar there.
        match self.is_full_screen() {
            true => self.say(Said::Text(text)),
            false => self.news = Some(News { text, since: None }),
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

impl eframe::App for CullerApp {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.notice_focus(ctx);
        // Before a photo can take the place of the one that a key was pressed for.
        self.end_following(ctx);
        self.poll(ctx);
        self.update_open_in(ctx);
        self.update_quit(ctx);
        self.note_unsaved();
        self.settings_file.save(&self.settings);
    }

    /// eframe calls it before each frame.
    fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
        (self.drag.system.end_input)(raw);
        if std::mem::take(&mut self.is_moving_window) {
            title_bar::end_press(raw);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        platform::tag_display_p3(frame);
        if let Some(bar) = platform::title_bar(frame) {
            self.title_bar = bar.at_zoom(ui.ctx().zoom_factor());
        }
        self.ui_zoom.update(ui.ctx());
        self.note_drag(ui.ctx(), frame);
        self.follow_drag(ui.ctx(), frame);
        self.end_following(ui.ctx());
        self.drop_keys_before_question(ui.ctx());
        self.guard_folder_name(ui.ctx());
        ui::search::keep_tab(ui.ctx());
        self.update_shortcuts(ui.ctx());
        self.notice_click(ui.ctx());
        self.notice_click_beside_name(ui.ctx());
        self.settle(ui.ctx());
        self.update_stacks();
        if self.settings.shows_folders || self.settings.shows_details {
            self.hidden_panels = None;
        }
        // A photo that has just taken the place of a deleted one was not
        // highlighted yet when the key was pressed.
        let is_replaced = self.focused_cell() != self.seen_focus;
        if !self.quit.is_open() {
            let is_dragging = !self.is_full_screen() && self.panel.takes_escape(ui.ctx());
            // The field opened by a click has the keyboard from this frame on.
            let is_typing = self.was_typing || self.search.wants_keyboard;
            let typed_from = command::click_into_text(ui.ctx(), self.search.opener);
            let mut is_unseen = false;
            let mut is_too_early = false;
            let mut is_too_small = false;
            for command in command::pressed(ui.ctx(), is_typing, typed_from) {
                if command == Command::Back && is_dragging {
                    continue;
                }
                // Where N leads to has not been seen yet, nor where an arrow does
                // in a new order.
                // Neither changes a photo, and what is typed next is for a text field.
                // Without that, it would be keys for the photos.
                let opens_field = matches!(command, Command::Search | Command::Rename);
                // With nothing selected, the keys after it can only do less.
                let is_always_used =
                    opens_field || matches!(command, Command::UnselectAll | Command::ReadAgain);
                let is_for_photo = command.is_mark() || command == Command::Trash;
                is_too_early |= (is_unseen || is_replaced) && is_for_photo;
                // Nothing after it is used either: its photo stays on screen, so that
                // the key can be pressed again.
                if is_too_early && !is_always_used {
                    continue;
                }
                // The other keys may lead to where there is room.
                if is_for_photo && self.lacks_room {
                    is_too_small = true;
                    continue;
                }
                is_unseen |= match command {
                    Command::NextUnreviewed => true,
                    Command::Move { .. } => self.is_reordered,
                    _ => false,
                };
                let is_search = command == Command::Search;
                if is_replaced && !is_always_used {
                    continue;
                }
                let of = |app: &Self| (app.is_comparing(), app.mode, app.selection.focused());
                let before = of(self);
                let was_alone = self.mode == Mode::Loupe || self.is_strip();
                self.run(command);
                let after = of(self);
                // Which photos the keys are for changes with the compare view, and
                // in it with the focus.
                is_unseen |= before != after && (before.0 || after.0);
                // Nor is the next photo on screen yet while one is large there, and
                // back in the grid a stack may show another one.
                is_unseen |= was_alone && before.2 != after.2;
                if is_search {
                    // The keys after it are for the field.
                    break;
                }
                if self.rename.is_some() || self.files.is_asking() {
                    // From here on, no key is for the photos.
                    break;
                }
            }
            if is_too_early && self.selection.focused().is_some() {
                self.say_too_early("A key", "Press it");
            } else if is_too_small && self.selection.focused().is_some() {
                self.say_no_room();
            }
        }
        self.update_loupe(ui.ctx());
        self.update_compare();
        self.icons.begin_frame(ui.ctx());
        self.textures.begin_frame(self.grid.image_pixels());
        self.show_stacks();
        self.inspection.begin_frame();
        // A window drawn over the photos may still change it for the next frame.
        self.is_reordered = false;
        self.lacks_room = false;
        ui::show(ui, self);
        self.finish_drag(ui.ctx());
        self.update_measuring();
        self.inspection.end_frame();
        let tiles = self.loupe.texture_bytes() + self.compare.texture_bytes();
        self.textures
            .end_frame(tiles + self.inspection.marks.bytes());
        // One that got the focus meanwhile may not be among the photos drawn.
        let drawn = self.loupe.drawn.take().map(Cell::Photo);
        let focused = || self.focused_cell().filter(|_| self.is_focus_compared());
        self.seen_focus = drawn.or_else(focused);
        if self.seen_focus != self.focused_cell() {
            ui.ctx().request_repaint();
        }
        self.end_folder_name(ui.ctx());
        self.was_typing = ui.ctx().text_edit_focused();
        command::leave_arrows_to_text(ui.ctx());
        if let Some(text) = self.copied.take() {
            ui.ctx().copy_text(text);
        }
        self.note_unsaved();
    }

    /// Usually everything is saved by now. If not, this waits for it, and the
    /// next start tells what was lost. If even that cannot be noted, the user is asked.
    fn on_exit(&mut self) {
        self.settings_file.save(&self.settings);
        self.settings_file.close();
        let mut is_saved = self.library.shutdown();
        let mut is_last = false;
        loop {
            // Also what failed before, unless dismissed: it may have been on screen
            // for no more than a moment.
            let lost = self.library.unsaved();
            let told = self.library.told_at_end();
            let lines = lost.iter().map(unsaved::line);
            let lines: Vec<_> = lines.chain(told.iter().cloned()).collect();
            let all = (!is_saved || !lines.is_empty()).then_some(&lines[..]);
            let Err(error) = self.unsaved.close(all) else {
                self.library.unsaved_are_noted();
                return;
            };
            eprintln!("Ratings were not saved, and no note could be left: {error}");
            if is_last {
                return;
            }
            match (self.ask_at_end)(&unsaved::question(&lost, told, &error)) {
                Answer::TryAgain => is_saved = self.library.save_again(),
                Answer::Quit => return,
                // There may be room by now.
                Answer::Nothing => is_last = true,
            }
        }
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        theme::GRID.to_normalized_gamma_f32()
    }
}

/// What the user knows the app as.
pub const TITLE: &str = "Ben's Photo Culler";

/// What Linux knows the window by: the name of the entry that `add-to-menu.sh`
/// makes, so that the window goes with that entry and has its icon.
pub const APP_ID: &str = "app.benphotoculler";

fn window_options() -> eframe::NativeOptions {
    let viewport = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([900.0, 600.0])
        // The black bar takes the place of the title bar. The window keeps its
        // title for the Window menu and for VoiceOver.
        .with_fullsize_content_view(true)
        .with_titlebar_shown(false)
        .with_title_shown(false)
        .with_icon(window_icon());
    #[cfg(target_os = "linux")]
    let viewport = viewport.with_app_id(APP_ID);
    eframe::NativeOptions {
        viewport,
        ..Default::default()
    }
}

/// Empty, so that the Dock keeps the icon of the bundle. Without this, eframe
/// would show its own.
#[cfg(target_os = "macos")]
fn window_icon() -> egui::IconData {
    egui::IconData::default()
}

/// The icon of the app, for the bar of the window and the list of open windows.
#[cfg(not(target_os = "macos"))]
fn window_icon() -> egui::IconData {
    const ICON_PNG: &[u8] = include_bytes!("../assets/icon-128.png");
    let Ok(icon) = image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png) else {
        return egui::IconData::default();
    };
    let icon = icon.into_rgba8();
    egui::IconData {
        width: icon.width(),
        height: icon.height(),
        rgba: icon.into_raw(),
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_window_has_the_icon_of_the_app() {
        let icon = window_options().viewport.icon.expect("no icon");
        assert_eq!((icon.width, icon.height), (128, 128));
        assert_eq!(icon.rgba.len(), 128 * 128 * 4);
        // Not an empty picture.
        assert!(icon.rgba.chunks(4).any(|pixel| pixel[3] == 255));
    }

    #[test]
    fn the_entry_in_the_menu_of_linux_is_named_like_the_window() {
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packaging/linux/add-to-menu.sh"
        );
        let script = std::fs::read_to_string(script).unwrap();
        assert!(script.contains(&format!("/{APP_ID}.desktop\"")));
        assert!(script.contains(&format!("StartupWMClass={APP_ID}\n")));
    }
}

/// Opens the window and returns when it is closed.
pub fn run(config: Config) -> eframe::Result {
    platform::name_app(TITLE);
    eframe::run_native(
        TITLE,
        window_options(),
        Box::new(|cc| {
            let mut app = CullerApp::new(&cc.egui_ctx, config);
            app.check_at_launch();
            platform::prepare_window(
                cc,
                Arc::clone(&app.is_unsaved),
                Arc::clone(&app.is_handing_over),
                Arc::clone(&app.is_logout),
            );
            Ok(Box::new(app))
        }),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs;
    use std::sync::atomic::AtomicUsize;

    use culler_core::files::OnClash;
    use culler_xmp::{Change, Rating};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;
    use crate::files::{How, Moment, Order, Tools};

    #[test]
    fn the_window_has_the_name_of_the_app() {
        let title = window_options().viewport.title;
        assert_eq!(title.as_deref(), Some("Ben's Photo Culler"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_icon_of_the_bundle_stays_in_the_dock() {
        let icon = window_options().viewport.icon;
        assert_eq!(icon.as_deref(), Some(&egui::IconData::default()));
    }

    pub(crate) fn config_in(folder: &Path) -> Config {
        let path = |name: &str| folder.join(name);
        let (settings, settings_file) = SettingsFile::open(path("settings.json"));
        Config {
            library: LibraryConfig {
                journal: Some(path("journal")),
                ..LibraryConfig::new("/does/not/exist".into())
            },
            settings,
            settings_file,
            places: Vec::new(),
            volumes: Arc::new(Vec::new),
            icons: Arc::new(|_, _| None),
            choose_folder: Arc::new(|_, _| ()),
            choose_target: Arc::new(|_, _, _| ()),
            other_apps: open_in::system(),
            drag: drag::system(),
            problem: None,
            unsaved: Unsaved::open(path("unsaved.txt")),
            fetch_release: Arc::new(|_| panic!("nobody asked for updates")),
            open_page: Arc::new(|_| panic!("nobody asked for a page")),
            ask_at_end: Arc::new(|question| panic!("the end asked: {question:?}")),
        }
    }

    #[test]
    fn only_the_program_looks_for_updates_and_only_if_it_may() {
        let folder = tempfile::tempdir().unwrap();
        let requests = Arc::<AtomicUsize>::default();
        let launch = |is_on| {
            let asked = Arc::clone(&requests);
            let mut config = config_in(folder.path());
            config.settings.check_for_updates = is_on;
            config.fetch_release = Arc::new(move |answered| {
                asked.fetch_add(1, Ordering::SeqCst);
                answered(Some(br#"{"tag_name": "v900"}"#.to_vec()));
            });
            Harness::builder().build_eframe(|cc| CullerApp::new(&cc.egui_ctx, config))
        };
        let mut harness = launch(true);
        harness.run_steps(3);
        assert_eq!(requests.load(Ordering::SeqCst), 0);
        assert_eq!(harness.state().updates.newer(), None);
        harness.state_mut().check_at_launch();
        harness.step();
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert_eq!(harness.state().updates.newer().unwrap().version, "v900");

        let mut harness = launch(false);
        harness.state_mut().check_at_launch();
        harness.step();
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    /// A logout is called off by that.
    #[test]
    fn files_that_are_being_moved_count_as_not_saved() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        fs::create_dir(path("in")).unwrap();
        fs::create_dir(path("out")).unwrap();
        fs::write(path("in/a.jpg"), "a").unwrap();
        let mut app = CullerApp::new(&egui::Context::default(), config_in(folder.path()));
        app.library.open(path("in"), false);
        let start = Instant::now();
        let wait = |library: &mut Library| {
            library.poll();
            assert!(start.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(1));
        };
        while app.library.photos().is_empty() {
            wait(&mut app.library);
        }
        let ids = [app.library.photos()[0].id];
        let order = Order::Transfer {
            to: path("out"),
            how: How::Move,
        };
        app.library
            .prepare_files(&ids, order, OnClash::Skip)
            .unwrap();
        let plan = loop {
            wait(&mut app.library);
            if let Some(prepared) = app.library.take_prepared() {
                break prepared.plan;
            }
        };
        app.note_unsaved();
        assert!(!app.is_unsaved.load(Ordering::SeqCst));
        app.library.run_files(plan);
        app.note_unsaved();
        assert!(app.is_unsaved.load(Ordering::SeqCst));
        while app.library.is_working_on_files() {
            wait(&mut app.library);
        }
        app.note_unsaved();
        assert!(!app.is_unsaved.load(Ordering::SeqCst));
        assert!(path("out/a.jpg").exists());
    }

    /// The drive answers only when the test is over.
    #[test]
    fn a_drive_that_never_answers_stops_neither_the_app_nor_a_logout() {
        struct Open(Arc<AtomicBool>);
        impl Drop for Open {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        fs::create_dir(path("in")).unwrap();
        fs::create_dir(path("out")).unwrap();
        fs::write(path("in/a.jpg"), "a").unwrap();
        let mut config = config_in(folder.path());
        let limit = Duration::from_millis(300);
        config.library.shutdown_limits = (limit, limit);
        let mut harness = Harness::builder()
            .with_size([1200.0, 800.0])
            .build_eframe(|cc| CullerApp::new(&cc.egui_ctx, config));
        let answers = Open(Arc::default());
        let is_asked = Arc::<AtomicBool>::default();
        let (answered, asked) = (Arc::clone(&answers.0), Arc::clone(&is_asked));
        let hook = move |moment, _: &Path| {
            while moment == Moment::BeforeName && !answered.load(Ordering::SeqCst) {
                asked.store(true, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        };
        let tools = Tools {
            hook: Box::new(hook),
            ..Tools::default()
        };
        harness
            .state_mut()
            .library
            .work_with(path("journal"), tools);
        harness.state_mut().open(path("in"));
        let start = Instant::now();
        let until = |harness: &mut Harness<'_, CullerApp>,
                     what: &dyn Fn(&mut CullerApp) -> bool| {
            while !what(harness.state_mut()) {
                assert!(start.elapsed() < Duration::from_secs(60));
                harness.step();
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        until(&mut harness, &|app| !app.library.photos().is_empty());
        let ids = [harness.state().library.photos()[0].id];
        let order = Order::Transfer {
            to: path("out"),
            how: How::Move,
        };
        let library = &mut harness.state_mut().library;
        library.prepare_files(&ids, order, OnClash::Skip).unwrap();
        let plan = std::cell::RefCell::new(None);
        until(&mut harness, &|app| {
            *plan.borrow_mut() = app.library.take_prepared();
            plan.borrow().is_some()
        });
        let library = &mut harness.state_mut().library;
        library.run_files(plan.into_inner().unwrap().plan);
        until(&mut harness, &|_| is_asked.load(Ordering::SeqCst));
        let three = Change {
            rating: Some(Rating::Stars(3)),
            label: None,
        };
        harness.state_mut().library.mark(&ids, three);

        let close = |harness: &mut Harness<'_, CullerApp>| {
            let id = egui::ViewportId::ROOT;
            let root = |harness: &mut Harness<'_, CullerApp>, events| {
                harness.input_mut().viewports.get_mut(&id).unwrap().events = events;
            };
            root(harness, vec![egui::ViewportEvent::Close]);
            harness.step();
            root(harness, Vec::new());
            let output = &harness.output().viewport_output[&id];
            output.commands.contains(&ViewportCommand::CancelClose)
        };
        assert!(close(&mut harness));
        harness.step();
        assert!(harness.query_by_label("Quit anyway").is_none());
        harness.get_by_label("Stop after this photo").click();
        harness.step();
        harness.step();
        assert!(harness.state().is_unsaved.load(Ordering::SeqCst));
        assert!(close(&mut harness), "not before the time is up");
        match &mut harness.state_mut().quit {
            Quit::Files { until, .. } => *until = Some(Instant::now()),
            other => panic!("{other:?}"),
        }
        harness.step();
        harness.get_by_label("Quit anyway");
        harness.get_by_label_contains("puts it right at the next start");
        // What a logout looks at, and then it asks the window to close.
        assert!(!harness.state().is_unsaved.load(Ordering::SeqCst));
        assert!(!close(&mut harness));
        assert_eq!(harness.state().quit, Quit::Now);
        eframe::App::on_exit(harness.state_mut());
        let note = fs::read_to_string(path("unsaved.txt")).unwrap();
        assert!(note.contains("a.jpg: 3 stars"), "{note}");
        // Else the next start would save it too.
        assert!(!path("held-ratings.json").exists());
        assert!(path("journal").exists());
        assert!(path("in/a.jpg").exists());
    }
}
