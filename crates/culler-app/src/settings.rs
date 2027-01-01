//! What the app remembers between runs.

mod clocks;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};
use culler_core::{Clocks, Section, Sort, SortKey};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::tree::Tab;
use crate::zoom::DefaultZoom;

pub const THUMBNAIL_SIZES: std::ops::RangeInclusive<f32> = 130.0..=420.0;
pub const FOLDERS_WIDTHS: std::ops::RangeInclusive<f32> = 160.0..=420.0;
pub const DETAILS_WIDTHS: std::ops::RangeInclusive<f32> = 200.0..=520.0;
/// Of the height of the left panel.
pub const FILTER_SHARES: std::ops::RangeInclusive<f32> = 0.1..=0.9;
/// Of the filmstrip.
pub const STRIP_SIZES: std::ops::RangeInclusive<f32> = 130.0..=300.0;
/// In seconds.
pub const STACK_GAPS: std::ops::RangeInclusive<f32> = 0.2..=2.0;

/// The pattern for new names to begin with.
const PATTERN: &str = "{date}_{time}_{name}";

/// While something is being dragged, it is saved this long after the end.
const QUIET: Duration = Duration::from_millis(300);

/// How the photos of a folder are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum View {
    #[default]
    Gallery,
    /// The focused photo is large, above one row of thumbnails.
    Filmstrip,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub last_folder: Option<PathBuf>,
    pub include_subfolders: bool,
    pub favorites: Vec<PathBuf>,
    /// The tab of the left panel.
    pub tab: Tab,
    pub shows_folders: bool,
    pub shows_details: bool,
    pub folders_width: f32,
    pub details_width: f32,
    pub view: View,
    /// Width of a cell in points, in the gallery and in the filmstrip.
    pub thumbnail_size: f32,
    pub strip_size: f32,
    /// Show the pictures without names and buttons.
    pub thumbnails_only: bool,
    #[serde(with = "SortFields")]
    pub sort: Sort,
    /// Go on to the next photo after rating a single one.
    pub auto_advance: bool,
    /// Keep the filter when another folder is opened.
    pub pins_filter: bool,
    /// Show only the title of “More filters”.
    pub folds_more_filters: bool,
    /// The part of the left panel that “More filters” takes below the folders.
    pub filter_share: f32,
    /// The titles of the sections that are groups there, from the top. Those of a
    /// later version are kept, but not shown.
    pub filter_columns: Vec<String>,
    /// The titles of the groups that show only their title.
    pub folded_filters: Vec<String>,
    /// Missing in the files of versions that had no group for the edits, which
    /// get it once. After that the user can remove it.
    pub knows_edits_column: bool,
    /// The same for the sharpness.
    pub knows_sharpness_column: bool,
    /// False in a file from before that group began folded.
    pub knows_folded_sharpness: bool,
    /// How far a click on a photo zooms in.
    pub default_zoom: DefaultZoom,
    /// Keep the zoom and the position when going to another photo.
    pub keeps_zoom: bool,
    /// Space opens a photo in full screen at once.
    pub opens_full_screen: bool,
    /// On the large photo: which one of its burst it is.
    pub shows_burst_number: bool,
    /// And which one of all that are shown.
    pub shows_folder_number: bool,
    /// Mark where the camera focused.
    pub shows_focus: bool,
    /// Mark what is pure white or pure black.
    pub shows_warnings: bool,
    /// Show photos taken in quick succession as one.
    pub stacks: bool,
    /// How long after the one before a photo still belongs to a stack.
    pub stack_gap: f32,
    /// Corrections for cameras whose clock was wrong.
    #[serde(with = "clocks")]
    pub clocks: Clocks,
    /// Copy the names of photos with their extensions.
    pub copies_extensions: bool,
    /// The patterns for new names that the user has saved.
    pub rename_patterns: Vec<String>,
    /// The one that was used last.
    pub last_pattern: String,
    /// The apps that photos were opened in last, the newest first.
    pub recent_apps: Vec<PathBuf>,
    /// Ask for a newer version when the app opens.
    pub check_for_updates: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            last_folder: None,
            include_subfolders: false,
            favorites: Vec::new(),
            tab: Tab::default(),
            shows_folders: true,
            shows_details: true,
            folders_width: 220.0,
            details_width: 260.0,
            view: View::default(),
            thumbnail_size: 200.0,
            strip_size: 150.0,
            thumbnails_only: false,
            sort: Sort::default(),
            auto_advance: false,
            pins_filter: false,
            folds_more_filters: false,
            filter_share: 0.5,
            filter_columns: [
                Section::Edits,
                Section::Sharpness,
                Section::FileType,
                Section::Camera,
                Section::Lens,
                Section::Iso,
            ]
            .map(|section| section.title().to_owned())
            .into(),
            // The section is always there, and measuring every folder that is opened
            // would take minutes.
            folded_filters: vec![Section::Sharpness.title().to_owned()],
            knows_edits_column: true,
            knows_sharpness_column: true,
            knows_folded_sharpness: true,
            default_zoom: DefaultZoom::default(),
            keeps_zoom: false,
            opens_full_screen: false,
            shows_burst_number: true,
            shows_folder_number: false,
            shows_focus: false,
            shows_warnings: false,
            stacks: true,
            stack_gap: 0.5,
            clocks: Clocks::default(),
            copies_extensions: true,
            rename_patterns: vec![PATTERN.to_owned()],
            last_pattern: PATTERN.to_owned(),
            recent_apps: Vec::new(),
            check_for_updates: true,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Sort")]
struct SortFields {
    #[serde(with = "SortKeyName")]
    key: SortKey,
    descending: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "SortKey")]
enum SortKeyName {
    Captured,
    Name,
    Rating,
    Size,
    Modified,
}

impl Settings {
    /// The settings in `file`, with defaults for what is missing or damaged. If
    /// nothing in it can be read, it is renamed, so that it is not lost when
    /// the settings are next saved.
    fn read(file: &Path) -> Self {
        let mut settings = Self::default();
        match std::fs::read(file).map(|bytes| serde_json::from_slice(&bytes)) {
            Ok(Ok(fields)) => settings = Self::from_fields(fields),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(Err(_)) | Err(_) => {
                let _ = std::fs::rename(file, file.with_extension("damaged.json"));
            }
        }
        for (value, range) in [
            (&mut settings.folders_width, FOLDERS_WIDTHS),
            (&mut settings.details_width, DETAILS_WIDTHS),
            (&mut settings.thumbnail_size, THUMBNAIL_SIZES),
            (&mut settings.strip_size, STRIP_SIZES),
            (&mut settings.stack_gap, STACK_GAPS),
            (&mut settings.filter_share, FILTER_SHARES),
        ] {
            *value = value.clamp(*range.start(), *range.end());
        }
        // A file that was written by hand can have `C:/Photos` on Windows. A
        // path is compared as it is spelled, so it is spelled here as the
        // system does it, once, where it comes in.
        let spelled = |path: &mut PathBuf| *path = path.components().collect();
        settings.last_folder.iter_mut().for_each(spelled);
        settings.favorites.iter_mut().for_each(spelled);
        settings.recent_apps.iter_mut().for_each(spelled);
        settings
    }

    fn from_fields(fields: Map<String, Value>) -> Self {
        let mut settings = Self::default();
        let has_no = |field| !fields.contains_key(field);
        let new = [
            (Section::Edits, has_no("knows_edits_column")),
            (Section::Sharpness, has_no("knows_sharpness_column")),
        ];
        let folds_sharpness = has_no("knows_folded_sharpness");
        let mut good = Map::new();
        for (name, value) in fields {
            good.insert(name.clone(), value);
            match serde_json::from_value(Value::Object(good.clone())) {
                Ok(read) => settings = read,
                Err(_) => {
                    good.remove(&name);
                }
            }
        }
        let columns = &mut settings.filter_columns;
        for (section, is_new) in new {
            let place = |of: Section| columns.iter().position(|title| title == of.title());
            if is_new && place(section).is_none() {
                let next = place(Section::Edits).map_or(0, |edits| edits + 1);
                columns.insert(next, section.title().to_owned());
            }
        }
        let folded = &mut settings.folded_filters;
        let sharpness = Section::Sharpness.title();
        if folds_sharpness && !folded.iter().any(|title| title == sharpness) {
            folded.push(sharpness.to_owned());
        }
        settings
    }

    fn write(&self, file: &Path) -> io::Result<()> {
        let folder = file.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder)?;
        let mut new = tempfile::NamedTempFile::new_in(folder)?;
        new.write_all(&serde_json::to_vec_pretty(self)?)?;
        crate::platform::file::put_in_place(new, file)
    }
}

/// Writes the settings when they change, on a thread of its own.
pub struct SettingsFile {
    saved: Settings,
    changes: Option<Sender<Settings>>,
    writer: Option<JoinHandle<()>>,
    /// Why the last change could not be saved, or that it could.
    results: Receiver<Option<String>>,
    problem: Option<String>,
    wake: Arc<OnceLock<Wake>>,
}

type Wake = Arc<dyn Fn() + Send + Sync>;

impl SettingsFile {
    /// Reads `file`, so not for the window's thread once the window is open.
    pub fn open(file: PathBuf) -> (Settings, Self) {
        let settings = Settings::read(&file);
        let (changes, received) = unbounded();
        let (sender, results) = unbounded();
        let wake = Arc::new(OnceLock::<Wake>::new());
        let to_wake = Arc::clone(&wake);
        let report = move |problem| {
            let _ = sender.send(problem);
            if let Some(wake) = to_wake.get() {
                wake();
            }
        };
        let writer = thread::spawn(move || write_changes(&file, &received, report));
        let this = Self {
            saved: settings.clone(),
            changes: Some(changes),
            writer: Some(writer),
            results,
            problem: None,
            wake,
        };
        (settings, this)
    }

    /// `wake` is called, from another thread, when `problem` may have changed.
    pub fn when_it_fails(&self, wake: Wake) {
        let _ = self.wake.set(wake);
    }

    /// Why the last change could not be saved.
    pub fn problem(&mut self) -> Option<&str> {
        if let Some(last) = self.results.try_iter().last() {
            self.problem = last;
        }
        self.problem.as_deref()
    }

    /// Saves `settings` in the background if they are new.
    pub fn save(&mut self, settings: &Settings) {
        if *settings != self.saved {
            self.saved = settings.clone();
            if let Some(changes) = &self.changes {
                let _ = changes.send(settings.clone());
            }
        }
    }

    /// Waits until the last change is written. Nothing is saved after this.
    pub fn close(&mut self) {
        self.changes = None;
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

impl Drop for SettingsFile {
    fn drop(&mut self) {
        self.close();
    }
}

/// Without the text of the error, which can hold a whole path.
fn reason(error: &io::Error) -> &'static str {
    use io::ErrorKind::{PermissionDenied, QuotaExceeded, ReadOnlyFilesystem, StorageFull};
    match error.kind() {
        StorageFull | QuotaExceeded => "the disk is full",
        PermissionDenied | ReadOnlyFilesystem => "the app may not write there",
        _ => "the disk reported an error",
    }
}

/// Calls `report` when a write fails, and when one works again.
fn write_changes(file: &Path, changes: &Receiver<Settings>, report: impl Fn(Option<String>)) {
    let mut has_failed = false;
    for mut settings in changes {
        while let Ok(newer) = changes.recv_timeout(QUIET) {
            settings = newer;
        }
        let result = settings.write(file);
        if has_failed || result.is_err() {
            has_failed = result.is_err();
            let problem = |error| format!("The settings could not be saved: {}.", reason(&error));
            report(result.err().map(problem));
        }
    }
}

#[cfg(test)]
mod tests {
    use culler_core::{CameraKey, Correction};

    use super::*;

    #[test]
    fn paths_written_by_hand_are_spelled_as_the_system_does() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.json");
        let text = r#"{"last_folder": "/p//2026/", "favorites": ["/p/./b", "C:/Photos/2027"]}"#;
        std::fs::write(&path, text).unwrap();
        let settings = Settings::read(&path);
        let spelled = |path: &Path| path.to_str().unwrap().to_owned();
        let favorite = spelled(&settings.favorites[1]);
        if cfg!(windows) {
            assert_eq!(favorite, r"C:\Photos\2027");
            assert_eq!(spelled(&settings.favorites[0]), r"\p\b");
        } else {
            assert_eq!(favorite, "C:/Photos/2027");
            assert_eq!(spelled(&settings.favorites[0]), "/p/b");
            assert_eq!(spelled(&settings.last_folder.unwrap()), "/p/2026");
        }
    }

    #[test]
    fn settings_come_back() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("new folder/settings.json");
        let (settings, mut file) = SettingsFile::open(path.clone());
        assert_eq!(settings, Settings::default());
        assert!(!settings.auto_advance);
        let changed = Settings {
            last_folder: Some("/photos/Été d'or".into()),
            include_subfolders: true,
            favorites: vec!["/b".into(), "/a".into()],
            tab: Tab::Favorites,
            shows_folders: false,
            shows_details: false,
            folders_width: 200.0,
            details_width: 300.0,
            view: View::Filmstrip,
            thumbnail_size: 333.0,
            strip_size: 222.0,
            thumbnails_only: true,
            sort: Sort {
                key: SortKey::Rating,
                descending: true,
            },
            auto_advance: true,
            pins_filter: true,
            folds_more_filters: true,
            filter_share: 0.3,
            filter_columns: vec!["Shutter speed".into(), "Something new".into()],
            folded_filters: vec!["Something new".into(), "Lens".into()],
            knows_edits_column: true,
            knows_sharpness_column: true,
            knows_folded_sharpness: true,
            default_zoom: DefaultZoom::Fill,
            keeps_zoom: true,
            opens_full_screen: true,
            shows_burst_number: false,
            shows_folder_number: true,
            shows_focus: true,
            shows_warnings: true,
            stacks: false,
            stack_gap: 1.5,
            clocks: {
                let mut clocks = Clocks::default();
                for (folder, serial, seconds) in [
                    ("/photos", Some("4711"), 80),
                    ("/photos/b", Some("4711"), 0),
                    ("/photos", None, -86_400),
                ] {
                    let camera = CameraKey::new("X-T5", serial);
                    let correction = Correction::from_seconds(seconds);
                    clocks.put(Path::new(folder), &camera, correction);
                }
                clocks
            },
            copies_extensions: false,
            rename_patterns: vec!["{name}".into(), "{counter:01}".into()],
            last_pattern: "{counter:01}".into(),
            recent_apps: vec!["/Applications/B.app".into(), "/Applications/A.app".into()],
            check_for_updates: false,
        };
        file.save(&Settings::default());
        file.save(&changed);
        drop(file);
        assert_eq!(Settings::read(&path), changed);
        let files = std::fs::read_dir(path.parent().unwrap()).unwrap();
        assert_eq!(files.count(), 1, "no temporary file is left");
    }

    #[test]
    fn damaged_or_strange_settings_do_no_harm() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.json");
        for damaged in [
            "",
            "{\"favorites\": [",
            "\0\0\0",
            "{\"thumbnail_size\": \"x\"}",
        ] {
            std::fs::write(&path, damaged).unwrap();
            assert_eq!(Settings::read(&path), Settings::default());
        }
        // From another version, and out of range.
        let text = r#"{"thumbnail_size": 1e30, "new": 1, "stack_gap": 60}"#;
        std::fs::write(&path, text).unwrap();
        let settings = Settings::read(&path);
        assert_eq!(settings.stack_gap, *STACK_GAPS.end());
        assert_eq!(settings.thumbnail_size, *THUMBNAIL_SIZES.end());
        assert_eq!(settings.folders_width, Settings::default().folders_width);
    }

    #[test]
    fn a_bad_field_loses_only_itself() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.json");
        let text = r#"{"favorites": ["/a"], "thumbnail_size": "x", "auto_advance": true,
            "sort": {"key": "Beauty", "descending": true}}"#;
        std::fs::write(&path, text).unwrap();
        let expected = Settings {
            favorites: vec!["/a".into()],
            auto_advance: true,
            ..Settings::default()
        };
        assert_eq!(SettingsFile::open(path.clone()).0, expected);
        let files = std::fs::read_dir(folder.path()).unwrap();
        assert_eq!(files.count(), 1, "the file is not set aside for that");
    }

    #[test]
    fn a_damaged_correction_loses_only_itself() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.json");
        let text = r#"{"auto_advance": true, "clocks": [
            {"folder": "/a", "model": "X-T5", "serial": "4711", "seconds": 80},
            {"folder": "/b", "model": "X-T5", "seconds": "x"},
            {"folder": "/c", "model": "X-T5", "seconds": 9999999999999},
            {"folder": "/d", "model": "", "seconds": 80},
            7]}"#;
        std::fs::write(&path, text).unwrap();
        let settings = Settings::read(&path);
        assert!(settings.auto_advance);
        let camera = CameraKey::new("X-T5", Some("4711"));
        let correction = Correction::from_seconds(80).unwrap();
        let expected = [(Path::new("/a"), &camera, correction)];
        assert_eq!(settings.clocks.all(), expected);
    }

    #[test]
    fn settings_from_before_the_tabs_load_unchanged() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.json");
        let text = r#"{
            "last_folder": "/p/2026", "include_subfolders": false,
            "favorites": ["/p/b", "/p/Été d'or", "/Volumes/gone/a"],
            "shows_folders": true, "shows_details": false,
            "folders_width": 240.0, "details_width": 260.0, "thumbnail_size": 180.0,
            "sort": {"key": "Name", "descending": true}, "auto_advance": true
        }"#;
        std::fs::write(&path, text).unwrap();
        let settings = Settings::read(&path);
        let favorites = ["/p/b", "/p/Été d'or", "/Volumes/gone/a"].map(PathBuf::from);
        assert_eq!(settings.favorites, favorites);
        assert_eq!(settings.tab, Tab::Places);
        assert_eq!(settings.last_folder, Some("/p/2026".into()));
        assert_eq!(settings.thumbnail_size, 180.0);
        assert!(!settings.thumbnails_only);
        assert_eq!(settings.view, View::Gallery);
        assert!(settings.auto_advance && settings.sort.descending);
        assert!(!settings.pins_filter);
        assert!(!settings.folds_more_filters);
        assert_eq!(
            settings.filter_columns,
            ["Edits", "Sharpness", "File type", "Camera", "Lens", "ISO"]
        );
        assert_eq!(settings.default_zoom, DefaultZoom::Actual);
        assert!(!settings.keeps_zoom && !settings.opens_full_screen);
        assert!(settings.shows_burst_number && !settings.shows_folder_number);
        assert!(!settings.shows_focus && !settings.shows_warnings);
        assert!(settings.stacks);
        assert!(settings.check_for_updates);
        assert_eq!(settings.stack_gap, 0.5);
        assert_eq!(settings.clocks, Clocks::default());
        assert_eq!(settings.last_pattern, "{date}_{time}_{name}");
        assert_eq!(settings.rename_patterns, ["{date}_{time}_{name}"]);
        // A tab of a later version loses only itself.
        std::fs::write(&path, r#"{"tab": "Recent", "favorites": ["/a"]}"#).unwrap();
        let settings = Settings::read(&path);
        assert_eq!((settings.tab, settings.favorites.len()), (Tab::Places, 1));
    }

    #[test]
    fn settings_from_the_filter_menu_load_unchanged() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.json");
        let text = r#"{"open_filter_sections": ["Labels", "Lens"], "pins_filter": true,
            "favorites": ["/a"]}"#;
        std::fs::write(&path, text).unwrap();
        let expected = Settings {
            pins_filter: true,
            favorites: vec!["/a".into()],
            ..Settings::default()
        };
        assert_eq!(Settings::read(&path), expected);
        std::fs::write(&path, r#"{"filter_share": 5, "filter_columns": []}"#).unwrap();
        let settings = Settings::read(&path);
        assert_eq!(settings.filter_share, *FILTER_SHARES.end());
        assert_eq!(settings.filter_columns, ["Edits", "Sharpness"]);
    }

    #[test]
    fn what_was_set_for_the_filter_above_the_photos_is_kept_without_its_place() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.json");
        for (height, was_shown) in [("240.0", true), ("null", false), ("\"tall\"", false)] {
            let text = format!(
                r#"{{"filter_height": {height}, "knows_fitting_filter": true,
                "shows_filter": {was_shown}, "pins_filter": true, "filter_columns": ["Lens", "ISO"],
                "knows_edits_column": true, "knows_sharpness_column": true}}"#
            );
            std::fs::write(&path, text).unwrap();
            let expected = Settings {
                pins_filter: true,
                filter_columns: vec!["Lens".into(), "ISO".into()],
                ..Settings::default()
            };
            assert_eq!(Settings::read(&path), expected, "{height}");
            expected.write(&path).unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(!text.contains("filter_height") && !text.contains("shows_filter"));
        }
    }

    #[test]
    fn sharpness_is_folded_once_and_then_as_the_user_leaves_it() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("settings.json");
        let read = |text: &str| {
            std::fs::write(&file, text).unwrap();
            Settings::read(&file)
        };
        assert_eq!(Settings::default().folded_filters, ["Sharpness"]);
        assert_eq!(
            read(r#"{"shows_filter": false}"#).folded_filters,
            ["Sharpness"]
        );
        let old = r#"{"folded_filters": ["Lens"], "knows_sharpness_column": true}"#;
        let mut settings = read(old);
        assert_eq!(settings.folded_filters, ["Lens", "Sharpness"]);
        let old = r#"{"folded_filters": ["Sharpness", "Lens"]}"#;
        assert_eq!(read(old).folded_filters, ["Sharpness", "Lens"]);
        // Unfolded by the user.
        settings.folded_filters.pop();
        settings.write(&file).unwrap();
        assert_eq!(Settings::read(&file).folded_filters, ["Lens"]);
    }

    #[test]
    fn a_file_that_knows_only_some_of_the_newest_settings_loads() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.json");
        for (text, view, shows_focus) in [
            (
                r#"{"view": "Filmstrip", "strip_size": 200.0, "filter_height": 240.0}"#,
                View::Filmstrip,
                false,
            ),
            (
                r#"{"shows_focus": true, "filter_height": null, "knows_fitting_filter": true}"#,
                View::Gallery,
                true,
            ),
        ] {
            std::fs::write(&path, text).unwrap();
            let settings = Settings::read(&path);
            assert_eq!(settings.view, view, "{text}");
            assert_eq!(settings.shows_focus, shows_focus, "{text}");
            assert_eq!(settings.filter_share, 0.5, "{text}");
        }
    }

    #[test]
    fn new_columns_come_once_to_settings_from_before() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.json");
        std::fs::write(&path, r#"{"filter_columns": ["Lens", "Mood"]}"#).unwrap();
        let mut settings = Settings::read(&path);
        let expected = ["Edits", "Sharpness", "Lens", "Mood"];
        assert_eq!(settings.filter_columns, expected);
        settings.write(&path).unwrap();
        assert_eq!(Settings::read(&path), settings);
        for columns in [vec!["Lens".to_owned()], Vec::new()] {
            settings.filter_columns = columns;
            settings.write(&path).unwrap();
            assert_eq!(Settings::read(&path), settings, "the user removed it");
        }
        // From the version before, where the user had removed the other.
        let text = r#"{"filter_columns": ["Lens"], "knows_edits_column": true}"#;
        std::fs::write(&path, text).unwrap();
        assert_eq!(Settings::read(&path).filter_columns, ["Sharpness", "Lens"]);
        let text = r#"{"filter_columns": ["Lens", "Sharpness"], "knows_edits_column": true}"#;
        std::fs::write(&path, text).unwrap();
        assert_eq!(Settings::read(&path).filter_columns, ["Lens", "Sharpness"]);
    }

    #[test]
    fn an_unreadable_file_is_set_aside() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.json");
        let damaged = r#"{"favorites": ["/a", "#;
        std::fs::write(&path, damaged).unwrap();
        let (mut settings, mut file) = SettingsFile::open(path.clone());
        assert_eq!(settings, Settings::default());
        settings.auto_advance = true;
        file.save(&settings);
        drop(file);
        assert_eq!(SettingsFile::open(path).0, settings);
        let aside = folder.path().join("settings.damaged.json");
        assert_eq!(std::fs::read_to_string(aside).unwrap(), damaged);
    }
}
