//! What the app remembers between runs.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};
use culler_core::{Sort, SortKey};
use serde::{Deserialize, Serialize};

pub const THUMBNAIL_SIZES: std::ops::RangeInclusive<f32> = 130.0..=420.0;
pub const FOLDERS_WIDTHS: std::ops::RangeInclusive<f32> = 160.0..=420.0;
pub const DETAILS_WIDTHS: std::ops::RangeInclusive<f32> = 200.0..=520.0;

/// While something is being dragged, it is saved this long after the end.
const QUIET: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub last_folder: Option<PathBuf>,
    pub include_subfolders: bool,
    pub favorites: Vec<PathBuf>,
    pub shows_folders: bool,
    pub shows_details: bool,
    pub folders_width: f32,
    pub details_width: f32,
    /// Width of a cell in points.
    pub thumbnail_size: f32,
    #[serde(with = "SortFields")]
    pub sort: Sort,
    /// Go on to the next photo after rating a single one.
    pub auto_advance: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            last_folder: None,
            include_subfolders: false,
            favorites: Vec::new(),
            shows_folders: true,
            shows_details: true,
            folders_width: 220.0,
            details_width: 260.0,
            thumbnail_size: 200.0,
            sort: Sort::default(),
            auto_advance: false,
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
    /// The settings in `file`. The defaults if there is none or it is damaged.
    fn read(file: &Path) -> Self {
        let bytes = std::fs::read(file).unwrap_or_default();
        let mut settings: Self = serde_json::from_slice(&bytes).unwrap_or_default();
        for (value, range) in [
            (&mut settings.folders_width, FOLDERS_WIDTHS),
            (&mut settings.details_width, DETAILS_WIDTHS),
            (&mut settings.thumbnail_size, THUMBNAIL_SIZES),
        ] {
            *value = value.clamp(*range.start(), *range.end());
        }
        settings
    }

    fn write(&self, file: &Path) -> io::Result<()> {
        let folder = file.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder)?;
        let mut new = tempfile::NamedTempFile::new_in(folder)?;
        new.write_all(&serde_json::to_vec_pretty(self)?)?;
        new.persist(file)?;
        Ok(())
    }
}

/// Writes the settings when they change, on a thread of its own.
pub struct SettingsFile {
    saved: Settings,
    changes: Option<Sender<Settings>>,
    writer: Option<JoinHandle<()>>,
}

impl SettingsFile {
    /// Reads `file`, so not for the window's thread once the window is open.
    pub fn open(file: PathBuf) -> (Settings, Self) {
        let settings = Settings::read(&file);
        let (changes, received) = unbounded();
        let writer = thread::spawn(move || write_changes(&file, &received));
        let this = Self {
            saved: settings.clone(),
            changes: Some(changes),
            writer: Some(writer),
        };
        (settings, this)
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

fn write_changes(file: &Path, changes: &Receiver<Settings>) {
    for mut settings in changes {
        while let Ok(newer) = changes.recv_timeout(QUIET) {
            settings = newer;
        }
        if let Err(error) = settings.write(file) {
            eprintln!("The settings could not be saved: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            favorites: vec!["/a".into(), "/b".into()],
            shows_folders: false,
            shows_details: false,
            folders_width: 200.0,
            details_width: 300.0,
            thumbnail_size: 333.0,
            sort: Sort {
                key: SortKey::Rating,
                descending: true,
            },
            auto_advance: true,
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
        std::fs::write(&path, r#"{"thumbnail_size": 1e30, "new": 1}"#).unwrap();
        let settings = Settings::read(&path);
        assert_eq!(settings.thumbnail_size, *THUMBNAIL_SIZES.end());
        assert_eq!(settings.folders_width, Settings::default().folders_width);
    }
}
