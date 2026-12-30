use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use crossbeam_channel::{Receiver, unbounded};
use culler_core::scan;
use culler_xmp::Rating;
use tempfile::TempDir;

use super::*;

const LIMIT: Duration = Duration::from_secs(60);

struct Fixture {
    folder: TempDir,
    ratings: Ratings,
    events: Receiver<SidecarEvent>,
    photos: Vec<PathBuf>,
    retries: Receiver<DueRetry>,
}

fn listed(count: usize) -> Fixture {
    let folder = tempfile::tempdir().unwrap();
    for n in 0..count {
        fs::write(folder.path().join(format!("{n:03}.jpg")), "").unwrap();
    }
    open(folder)
}

fn open(folder: TempDir) -> Fixture {
    let (sender, events) = unbounded();
    let (sender_of_retries, retries) = unbounded();
    let mut ratings = Ratings::new(SidecarStore::new(sender), sender_of_retries);
    let photos = scan(folder.path(), false).unwrap();
    for photo in &photos {
        ratings.list(photo.id, photo);
        ratings.set_embedded(&photo.primary, None);
    }
    Fixture {
        folder,
        ratings,
        events,
        photos: photos.into_iter().map(|photo| photo.primary).collect(),
        retries,
    }
}

impl Fixture {
    fn next(&self) -> SidecarEvent {
        self.events.recv_timeout(LIMIT).expect("no event")
    }

    fn rate(&mut self, stars: u8) {
        let change = Change {
            rating: Some(Rating::Stars(stars)),
            label: None,
        };
        self.ratings.change(&self.photos[0], &change);
    }

    fn shown(&self) -> Option<Rating> {
        self.ratings.get(&self.photos[0]).unwrap().shown.rating
    }
}

#[test]
fn an_outdated_result_is_what_a_failure_goes_back_to() {
    let mut fixture = listed(1);
    fixture.ratings.load_more();
    let loaded = fixture.next();
    fixture.ratings.handle(loaded);
    fixture.rate(3);
    let first = [fixture.next(), fixture.next()];
    let mode = fs::Permissions::from_mode(0o555);
    fs::set_permissions(fixture.folder.path(), mode).unwrap();
    fixture.rate(5);
    let failed = fixture.next();
    let mode = fs::Permissions::from_mode(0o755);
    fs::set_permissions(fixture.folder.path(), mode).unwrap();
    for event in first {
        fixture.ratings.handle(event);
        assert_eq!(fixture.shown(), Some(Rating::Stars(5)));
    }
    assert_eq!(fixture.ratings.pending(), 1);
    fixture.ratings.handle(failed);
    assert_eq!(fixture.shown(), Some(Rating::Stars(3)));
    assert_eq!(fixture.ratings.pending(), 0);
    let news = fixture.ratings.take_news();
    assert_eq!(news.errors.len(), 1);
    assert_eq!(news.refused, fixture.photos);
}

#[test]
fn an_outdated_failure_still_shows_its_message() {
    let mut fixture = listed(1);
    fixture.ratings.load_more();
    let loaded = fixture.next();
    fixture.ratings.handle(loaded);
    fixture.rate(3);
    fixture.rate(4);
    let path = fixture
        .ratings
        .get(&fixture.photos[0])
        .unwrap()
        .path
        .clone();
    fixture.ratings.handle(SidecarEvent::Failed {
        path,
        id: PhotoId(0),
        change: 1,
        message: "Why.".into(),
        on_disk: None,
    });
    assert_eq!(fixture.shown(), Some(Rating::Stars(4)));
    let news = fixture.ratings.take_news();
    let expected = format!("{}: Why.", fixture.photos[0].display());
    assert_eq!(news.errors, [expected]);
    assert!(news.refused.is_empty());
}

#[test]
fn nothing_is_saved_before_the_sidecar_is_loaded() {
    let mut fixture = listed(1);
    fixture.rate(3);
    assert_eq!(fixture.shown(), Some(Rating::Stars(3)));
    assert!(fixture.ratings.store().flush(Duration::ZERO), "a save");
    fixture.ratings.load_more();
    let loaded = fixture.next();
    assert!(matches!(loaded, SidecarEvent::Loaded { change: 0, .. }));
    fixture.ratings.handle(loaded);
    for _ in 0..2 {
        let event = fixture.next();
        fixture.ratings.handle(event);
    }
    assert_eq!(fixture.ratings.pending(), 0);
    assert!(fixture.photos[0].with_extension("xmp").exists());
}

#[test]
fn an_urgent_photo_does_not_wait_for_the_whole_folder() {
    let mut fixture = listed(LOADS * 2);
    let last = fixture.photos.last().unwrap().clone();
    fixture.ratings.load_more();
    fixture.ratings.hurry(&last);
    let mut answered = 0;
    while !fixture.ratings.get(&last).unwrap().is_answered {
        let event = fixture.next();
        fixture.ratings.handle(event);
        fixture.ratings.load_more();
        answered += 1;
    }
    assert_eq!(answered, LOADS + 1);
}

#[test]
fn an_old_retry_does_not_count_for_a_newer_change() {
    let mut fixture = listed(1);
    let sidecar = fixture.photos[0].with_extension("xmp");
    fs::write(&sidecar, "<x:xmpmeta").unwrap();
    let fail_to_load = |fixture: &mut Fixture| {
        fixture.ratings.load_more();
        let failed = fixture.next();
        assert!(matches!(failed, SidecarEvent::Failed { .. }));
        fixture.ratings.handle(failed);
    };
    fail_to_load(&mut fixture);
    let (photo, first, _) = fixture.retries.try_recv().unwrap();
    // Rated just before the first retry is due.
    fixture.rate(4);
    fail_to_load(&mut fixture);
    let (_, second, _) = fixture.retries.try_recv().unwrap();
    fixture.ratings.retry(&photo, first);
    fixture.ratings.load_more();
    assert_eq!(fixture.ratings.get(&photo).unwrap().load, Load::Failed);
    assert_eq!(fixture.ratings.pending(), 1);
    fixture.ratings.retry(&photo, second);
    fail_to_load(&mut fixture);
    assert_eq!(fixture.ratings.pending(), 0);
    assert_eq!(fixture.ratings.take_news().refused, fixture.photos);
}

/// `A.CR3`, with a JPEG or without, and an `A.xmp` of 5 stars that belongs
/// to the JPEG.
fn pair(with_jpeg: bool) -> Fixture {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("A.CR3"), "").unwrap();
    if with_jpeg {
        fs::write(folder.path().join("A.jpg"), "").unwrap();
    }
    let five = Change {
        rating: Some(Rating::Stars(5)),
        label: None,
    };
    let sidecar = culler_xmp::apply(None, &five, "2026", "JPG").unwrap();
    fs::write(folder.path().join("A.xmp"), sidecar).unwrap();
    open(folder)
}

impl Fixture {
    /// Handles events until nothing is loading or pending.
    fn settle(&mut self) {
        self.ratings.load_more();
        while self.ratings.pending() > 0 || self.ratings.loading > 0 {
            let event = self.next();
            self.ratings.handle(event);
            self.ratings.load_more();
        }
    }

    fn list_again(&mut self) {
        for photo in scan(self.folder.path(), false).unwrap() {
            self.ratings.list(photo.id, &photo);
        }
    }

    fn on_disk(&self, name: &str) -> Option<Rating> {
        let bytes = fs::read(self.folder.path().join(name)).ok()?;
        culler_xmp::parse(&bytes).unwrap().rating
    }
}

#[test]
fn a_sent_change_moves_along_when_a_pair_file_arrives() {
    let mut fixture = pair(false);
    fixture.settle();
    fixture.rate(2);
    assert!(fixture.ratings.get(&fixture.photos[0]).unwrap().is_sent());
    fs::write(fixture.folder.path().join("A.jpg"), "").unwrap();
    fixture.list_again();
    fixture.settle();
    assert_eq!(fixture.on_disk("A.xmp"), Some(Rating::Stars(2)));
    assert_eq!(fixture.shown(), Some(Rating::Stars(2)));
    assert!(fixture.ratings.take_news().errors.is_empty());
}

#[test]
fn a_held_change_moves_along_when_a_pair_file_leaves() {
    let mut fixture = pair(true);
    fixture.rate(2);
    assert!(fixture.ratings.get(&fixture.photos[0]).unwrap().is_held());
    fs::remove_file(fixture.folder.path().join("A.jpg")).unwrap();
    fixture.list_again();
    fixture.settle();
    assert_eq!(fixture.on_disk("A.CR3.xmp"), Some(Rating::Stars(2)));
    assert_eq!(fixture.on_disk("A.xmp"), Some(Rating::Stars(5)));
    assert_eq!(fixture.shown(), Some(Rating::Stars(2)));
}

#[test]
fn a_result_for_a_sidecar_no_longer_used_changes_nothing() {
    let mut fixture = pair(false);
    fixture.settle();
    fixture.rate(2);
    let track = fixture.ratings.get(&fixture.photos[0]).unwrap();
    let (path, change) = (track.path.clone(), track.newest);
    fixture.ratings.handle(SidecarEvent::Foreign {
        path: path.clone(),
        id: PhotoId(0),
        change,
    });
    let track = fixture.ratings.get(&fixture.photos[0]).unwrap();
    assert_eq!(track.held.rating, Some(Rating::Stars(2)));
    assert_eq!(track.newest, 0);
    // The same path again, but this change is held once more.
    fixture.ratings.handle(SidecarEvent::Failed {
        path,
        id: PhotoId(0),
        change: change + 1,
        message: "Why.".into(),
        on_disk: None,
    });
    assert_eq!(fixture.shown(), Some(Rating::Stars(2)));
    assert_eq!(fixture.ratings.pending(), 1);
    assert!(fixture.ratings.take_news().errors.is_empty());
}
