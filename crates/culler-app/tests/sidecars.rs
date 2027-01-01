use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crossbeam_channel::{Receiver, unbounded};
use culler_app::files::Seen;
use culler_app::sidecars::{Owner, SidecarEvent, SidecarStore};
use culler_core::PhotoId;
use culler_xmp::{Change, Label, Rating, XmpData, parse};
use tempfile::TempDir;

/// Far longer than anything here takes, so that a busy machine is no failure.
const LIMIT: Duration = Duration::from_secs(60);
const ID: PhotoId = PhotoId(7);

const EXISTING: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
   xmp:Rating="2"
   xmp:MetadataDate="2026-01-01T00:00:00Z"
   crs:Exposure2012="+0.50"/>
 </rdf:RDF>
</x:xmpmeta>
"#;

fn rate(stars: u8) -> Change {
    Change {
        rating: Some(Rating::Stars(stars)),
        label: None,
    }
}

fn set_label(label: Option<Label>) -> Change {
    Change {
        rating: None,
        label: Some(label),
    }
}

struct Fixture {
    folder: TempDir,
    store: SidecarStore,
    events: Receiver<SidecarEvent>,
}

impl Fixture {
    fn new() -> Self {
        let (sender, events) = unbounded();
        Self {
            folder: tempfile::tempdir().unwrap(),
            store: SidecarStore::new(sender),
            events,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn existing(&self, content: &str) -> PathBuf {
        let path = self.path("A.xmp");
        fs::write(&path, content).unwrap();
        path
    }

    fn save(&self, path: &Path, change: Change) -> u64 {
        let owner = Owner {
            // Any file that is there. The folders of the tests stay easy to count.
            photo: concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml").into(),
            extension: "cr3".to_owned(),
            accepted: vec!["cr3".to_owned()],
            unreadable: None,
        };
        self.store.save(ID, path.to_owned(), owner, change)
    }

    fn next(&self) -> SidecarEvent {
        self.events.recv_timeout(LIMIT).expect("no event")
    }

    /// Waits for a save that succeeds, and returns what it reports.
    #[track_caller]
    fn saved(&self) -> XmpData {
        let data = self.loaded();
        let event = self.next();
        assert!(matches!(event, SidecarEvent::Saved { id: ID, .. }));
        data
    }

    #[track_caller]
    fn loaded(&self) -> XmpData {
        match self.next() {
            SidecarEvent::Loaded { id: ID, data, .. } => data,
            other => panic!("expected values, got {other:?}"),
        }
    }

    #[track_caller]
    fn failed(&self) -> (String, Option<XmpData>) {
        match self.next() {
            SidecarEvent::Failed {
                id: ID,
                message,
                on_disk,
                ..
            } => {
                let folder = self.folder.path().file_name().unwrap().to_str().unwrap();
                assert!(!message.contains(folder), "names the folder: {message}");
                (message, on_disk)
            }
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    fn names(&self) -> Vec<String> {
        names(self.folder.path())
    }
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn seen(path: &Path) -> Seen {
    let now = fs::metadata(path).unwrap();
    Seen {
        size: now.len(),
        modified: now.modified().unwrap(),
    }
}

fn on_disk(path: &Path) -> XmpData {
    parse(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn creates_a_sidecar() {
    let f = Fixture::new();
    let path = f.path("Été d'or.xmp");
    f.save(&path, rate(4));
    let data = f.saved();
    assert_eq!(data.rating, Some(Rating::Stars(4)));
    assert_eq!(data.sidecar_for_extension.as_deref(), Some("CR3"));
    assert_eq!(on_disk(&path), data);
    assert_eq!(f.names().len(), 1);
}

#[test]
fn dates_a_change_in_local_time_with_its_offset() {
    let f = Fixture::new();
    let path = f.path("A.xmp");
    f.save(&path, rate(4));
    f.saved();
    let text = fs::read_to_string(path).unwrap();
    let (_, rest) = text.split_once("xmp:MetadataDate=\"").unwrap();
    let (date, _) = rest.split_once('"').unwrap();
    let shape: String = date
        .chars()
        .map(|c| if c.is_ascii_digit() { '0' } else { c })
        .collect();
    assert_eq!(shape.replace('+', "-"), "0000-00-00T00:00:00-00:00");
}

#[test]
fn keeps_edits_made_by_another_app_between_saves() {
    let f = Fixture::new();
    let path = f.existing(EXISTING);
    f.save(&path, rate(3));
    f.saved();
    let edited = fs::read_to_string(&path).unwrap().replace("+0.50", "+1.25");
    fs::write(&path, &edited).unwrap();
    f.save(&path, rate(5));
    let data = f.saved();
    assert_eq!(data.rating, Some(Rating::Stars(5)));
    // The event carries the other app's edit as well.
    assert_eq!(data.develop.unwrap().number("Exposure2012"), Some(1.25));
    assert!(fs::read_to_string(&path).unwrap().contains("+1.25"));
}

#[test]
fn the_last_of_many_rapid_saves_wins() {
    let f = Fixture::new();
    let path = f.path("A.xmp");
    for press in 0..50 {
        f.save(&path, rate(press % 5));
    }
    let change = f.save(&path, rate(5));
    assert_eq!(change, 51);
    assert!(f.store.flush(LIMIT));
    assert_eq!(on_disk(&path).rating, Some(Rating::Stars(5)));
    assert_eq!(f.names(), ["A.xmp"]);
    // Whatever was merged, the last two events tell the final state.
    let events: Vec<_> = f.events.try_iter().collect();
    // What was there before depends on how many were merged.
    let before_save = events.iter().rev().find_map(|event| match event {
        SidecarEvent::Loaded { before_save, .. } => before_save.clone(),
        _ => None,
    });
    assert!(before_save.is_some());
    let expected = [
        SidecarEvent::Loaded {
            path: path.clone(),
            id: ID,
            change,
            data: on_disk(&path),
            seen: Some(seen(&path)),
            before_save,
        },
        SidecarEvent::Saved {
            path,
            id: ID,
            change,
        },
    ];
    assert!(events.ends_with(&expected), "{events:?}");
}

#[test]
fn quick_changes_of_rating_and_label_both_land() {
    let f = Fixture::new();
    let path = f.existing(EXISTING);
    f.save(&path, rate(4));
    f.save(&path, set_label(Some(Label::Red)));
    assert!(f.store.flush(LIMIT));
    let data = on_disk(&path);
    assert_eq!(data.rating, Some(Rating::Stars(4)));
    assert_eq!(data.label, Some(Label::Red));
}

#[test]
fn setting_then_clearing_a_label_ends_cleared() {
    let f = Fixture::new();
    let path = f.existing(EXISTING);
    f.save(&path, set_label(Some(Label::Red)));
    f.save(&path, set_label(None));
    assert!(f.store.flush(LIMIT));
    let data = on_disk(&path);
    assert_eq!((data.label, data.label_cleared), (None, true));
}

#[test]
fn an_empty_change_writes_nothing() {
    let f = Fixture::new();
    let path = f.path("A.xmp");
    f.save(&path, Change::default());
    assert!(f.store.flush(LIMIT));
    assert!(f.names().is_empty());
    assert!(f.events.is_empty());
}

#[test]
fn leaves_a_damaged_sidecar_as_it_is() {
    let f = Fixture::new();
    let broken = &EXISTING[..EXISTING.len() / 2];
    let path = f.existing(broken);
    f.save(&path, rate(5));
    let (message, data) = f.failed();
    assert_eq!(
        message,
        "The change to “A.xmp” was not saved: the file is damaged."
    );
    assert_eq!(data, None);
    assert_eq!(fs::read_to_string(&path).unwrap(), broken);
    assert_eq!(f.names(), ["A.xmp"]);
}

#[test]
fn reports_a_missing_folder_without_creating_it() {
    let f = Fixture::new();
    let folder = f.path("gone");
    f.save(&folder.join("A.xmp"), rate(5));
    let (message, data) = f.failed();
    assert!(message.contains("folder is missing"), "{message}");
    assert_eq!(data, None);
    assert!(!folder.exists());
}

#[test]
fn saves_nothing_for_a_photo_that_is_gone() {
    let f = Fixture::new();
    for existing in [None, Some(EXISTING)] {
        let path = f.path("A.xmp");
        if let Some(content) = existing {
            f.existing(content);
        }
        let before = f.names();
        let owner = Owner {
            photo: f.path("A.CR3"),
            extension: "cr3".to_owned(),
            accepted: vec!["cr3".to_owned()],
            unreadable: None,
        };
        f.store.save(ID, path.clone(), owner, rate(5));
        let (message, data) = f.failed();
        assert_eq!(
            message,
            "The change to “A.xmp” was not saved: the photo was moved, renamed or deleted."
        );
        assert_eq!(data.unwrap().rating, existing.map(|_| Rating::Stars(2)));
        assert_eq!(f.names(), before);
        assert_eq!(fs::read_to_string(&path).ok().as_deref(), existing);
    }
}

#[test]
fn loads_a_sidecar() {
    let f = Fixture::new();
    f.store.load(ID, f.existing(EXISTING));
    assert_eq!(f.loaded(), parse(EXISTING.as_bytes()).unwrap());
    f.store.load(ID, f.path("missing.xmp"));
    assert_eq!(f.loaded(), XmpData::default());
}

#[test]
fn reports_a_sidecar_that_cannot_be_loaded() {
    let f = Fixture::new();
    f.store.load(ID, f.existing("<broken"));
    let (message, data) = f.failed();
    assert_eq!(message, "“A.xmp” could not be read: the file is damaged.");
    assert_eq!(data, None);
    // Not an unrated photo: its ratings may be on a drive that is gone.
    f.store.load(ID, f.path("gone/A.xmp"));
    assert!(f.failed().0.contains("folder is missing"));
}

#[test]
fn dropping_the_store_finishes_the_saves() {
    let f = Fixture::new();
    let paths: Vec<_> = (0..20).map(|n| f.path(&format!("{n}.xmp"))).collect();
    for path in &paths {
        f.save(path, rate(3));
    }
    drop(f.store);
    for path in &paths {
        assert_eq!(on_disk(path).rating, Some(Rating::Stars(3)));
    }
}

/// Renaming over it would work, but the user locked it. On Windows this is
/// the mark that a file is read-only.
#[test]
fn refuses_a_read_only_sidecar() {
    let f = Fixture::new();
    let path = f.existing(EXISTING);
    let mut mark = fs::metadata(&path).unwrap().permissions();
    mark.set_readonly(true);
    fs::set_permissions(&path, mark).unwrap();
    f.save(&path, rate(5));
    let (_, data) = f.failed();
    assert_eq!(data.unwrap().rating, Some(Rating::Stars(2)));
    assert_eq!(fs::read_to_string(&path).unwrap(), EXISTING);
    assert_eq!(f.names(), ["A.xmp"]);
    assert!(fs::metadata(&path).unwrap().permissions().readonly());
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn reports_a_read_only_folder() {
        let f = Fixture::new();
        let folder = f.path("locked");
        fs::create_dir(&folder).unwrap();
        let path = folder.join("A.xmp");
        fs::write(&path, EXISTING).unwrap();
        set_mode(&folder, 0o555);
        f.save(&path, rate(5));
        let (message, data) = f.failed();
        f.save(&folder.join("B.xmp"), rate(5));
        let (_, missing) = f.failed();
        set_mode(&folder, 0o755);
        assert!(message.contains("read-only"), "{message}");
        assert_eq!(data.unwrap().rating, Some(Rating::Stars(2)));
        assert_eq!(missing, Some(XmpData::default()));
        assert_eq!(fs::read_to_string(&path).unwrap(), EXISTING);
        assert_eq!(names(&folder), ["A.xmp"]);
    }

    #[test]
    fn keeps_permissions_and_extended_attributes() {
        let f = Fixture::new();
        let path = f.existing(EXISTING);
        set_mode(&path, 0o640);
        xattr::set(&path, "user.culler.test", b"tag").unwrap();
        f.save(&path, rate(5));
        f.saved();
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
        let tag = xattr::get(&path, "user.culler.test").unwrap();
        assert_eq!(tag.as_deref(), Some(b"tag".as_slice()));
    }

    #[test]
    fn refuses_a_link_and_keeps_its_target() {
        let f = Fixture::new();
        let target = f.path("target.xmp");
        fs::write(&target, EXISTING).unwrap();
        let link = f.path("A.xmp");
        symlink(&target, &link).unwrap();
        f.save(&link, rate(5));
        let (message, data) = f.failed();
        assert!(message.contains("link to another file"), "{message}");
        assert_eq!(data.unwrap().rating, Some(Rating::Stars(2)));
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), EXISTING);

        let dangling = f.path("B.xmp");
        symlink(f.path("nowhere.xmp"), &dangling).unwrap();
        f.save(&dangling, rate(5));
        assert!(f.failed().0.contains("link to another file"));
        assert_eq!(f.names(), ["A.xmp", "B.xmp", "target.xmp"]);
    }
}
