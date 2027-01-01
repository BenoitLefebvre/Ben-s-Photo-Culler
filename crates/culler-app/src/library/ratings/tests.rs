use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use crossbeam_channel::{Receiver, unbounded};
use culler_core::scan;
use culler_xmp::{Label, Rating};
use tempfile::TempDir;

use super::*;
use crate::moved::Moved;

const LIMIT: Duration = Duration::from_secs(60);
/// The size and date of a photo.
const FILE: (u64, SystemTime) = (7, SystemTime::UNIX_EPOCH);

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
        self.ratings.change(&self.photos[0], &change, FILE);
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
        seen: None,
        before_save: None,
        overtaken: Change::default(),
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

/// The sidecar has the new rating by then. That is not what was there before, or
/// undo would find that nothing was changed.
#[test]
fn a_saved_change_is_not_taken_for_the_rating_before_when_a_pair_file_arrives() {
    let mut fixture = pair(false);
    fs::remove_file(fixture.folder.path().join("A.xmp")).unwrap();
    fixture.list_again();
    fixture.settle();
    let primary = fixture.photos[0].clone();
    fixture.ratings.embedded_is_unreadable(&primary);
    fixture.rate(2);
    assert!(fixture.ratings.get(&primary).unwrap().is_sent());
    fs::write(fixture.folder.path().join("A.jpg"), "").unwrap();
    fixture.list_again();
    fixture.settle();
    assert_eq!(fixture.on_disk("A.xmp"), Some(Rating::Stars(2)));
    assert_eq!(fixture.ratings.take_news().learned, []);
    let keeps = fixture.ratings.cancel(&primary, true, false);
    assert_eq!(keeps, (true, false), "it was saved");
}

/// A rating of a run that was cut off waits to be saved for a JPEG. Then its RAW arrives,
/// and another app has rated the photo since.
#[test]
fn a_change_of_an_earlier_run_stays_bound_when_its_photo_joins_a_raw() {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("A.jpg"), "").unwrap();
    let mut fixture = open(folder);
    fixture.settle();
    let jpeg = fixture.photos[0].clone();
    fixture.ratings.await_embedded(&jpeg);
    let photo = scan(fixture.folder.path(), false).unwrap().remove(0);
    let four = Change {
        rating: Some(Rating::Stars(4)),
        label: None,
    };
    let file = (photo.size, photo.modified);
    let left = Held::new(&jpeg, file, Some(Marks::default()), &four);
    fixture.ratings.take_back(photo.id, &photo, left);
    assert!(fixture.ratings.get(&jpeg).unwrap().is_held());
    let two = Change {
        rating: Some(Rating::Stars(2)),
        label: None,
    };
    let by_another_app = culler_xmp::apply(None, &two, "2026", "JPG").unwrap();
    fs::write(fixture.folder.path().join("A.xmp"), by_another_app).unwrap();
    let raw = fixture.folder.path().join("A.CR3");
    fs::write(&raw, "").unwrap();
    fixture.list_again();
    fixture.ratings.set_embedded(&raw, None);
    fixture.ratings.absorb(&jpeg, &raw, &jpeg);
    fixture.settle();
    assert_eq!(fixture.on_disk("A.xmp"), Some(Rating::Stars(2)));
    let unsaved = fixture.ratings.unsaved();
    let unsaved: Vec<_> = unsaved.into_iter().map(|u| (u.photo, u.change)).collect();
    assert_eq!(unsaved, [(raw, four)]);
}

fn stars(stars: u8) -> Change {
    Change {
        rating: Some(Rating::Stars(stars)),
        label: None,
    }
}

impl Fixture {
    /// 4 stars of a run that was cut off, for a photo that had none then. Returns
    /// the photo.
    fn take_back_four(&mut self) -> Photo {
        let photo = scan(self.folder.path(), false).unwrap().remove(0);
        let file = (photo.size, photo.modified);
        let left = Held::new(&photo.primary, file, Some(Marks::default()), &stars(4));
        self.ratings.take_back(photo.id, &photo, left);
        photo
    }
}

/// The rating of a run that was cut off waits for the photo to be read, while a label
/// that the user gives is saved. Another app rates the photo after that.
#[test]
fn a_change_of_an_earlier_run_stays_bound_while_another_part_is_saved() {
    let mut fixture = listed(1);
    fixture.settle();
    let primary = fixture.photos[0].clone();
    let red = Change {
        rating: None,
        label: Some(Some(culler_xmp::Label::Red)),
    };
    fixture.ratings.change(&primary, &red, FILE);
    assert!(fixture.ratings.get(&primary).unwrap().is_sent());
    fixture.ratings.await_embedded(&primary);
    fixture.take_back_four();
    assert!(fixture.ratings.get(&primary).unwrap().is_held());
    for _ in 0..2 {
        let event = fixture.next();
        fixture.ratings.handle(event);
    }
    assert!(!fixture.ratings.get(&primary).unwrap().is_sent());
    let sidecar = fixture.folder.path().join("000.xmp");
    let labelled = fs::read(&sidecar).unwrap();
    let by_another_app = culler_xmp::apply(Some(&labelled), &stars(2), "2026", "JPG").unwrap();
    fs::write(&sidecar, by_another_app).unwrap();
    fixture.ratings.set_embedded(&primary, None);
    fixture.settle();
    assert_eq!(fixture.on_disk("000.xmp"), Some(Rating::Stars(2)));
    let unsaved = fixture.ratings.unsaved();
    let unsaved: Vec<_> = unsaved.into_iter().map(|u| (u.photo, u.change)).collect();
    assert_eq!(unsaved, [(primary, stars(4))]);
}

/// The user rates the photo again before the app hears that the rating of the earlier
/// run was left out. The line is about that one.
#[test]
fn what_is_told_as_overtaken_is_what_was_left_out() {
    let mut fixture = listed(1);
    fixture.settle();
    let primary = fixture.photos[0].clone();
    fixture.take_back_four();
    let track = fixture.ratings.get(&primary).unwrap();
    let (path, change) = (track.path.clone(), track.newest);
    fixture.rate(5);
    let on_disk = XmpData {
        rating: Some(Rating::Stars(2)),
        ..XmpData::default()
    };
    fixture.ratings.handle(SidecarEvent::Failed {
        path,
        id: PhotoId(0),
        change,
        message: "Why.".into(),
        on_disk: Some(on_disk),
        seen: None,
        before_save: None,
        overtaken: stars(4),
    });
    let errors = fixture.ratings.take_news().errors;
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].contains("4 stars. This was given before"),
        "{errors:?}"
    );
    assert_eq!(fixture.shown(), Some(Rating::Stars(5)));
    assert_eq!(fixture.ratings.pending(), 1);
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
        seen: None,
        before_save: None,
        overtaken: Change::default(),
    });
    assert_eq!(fixture.shown(), Some(Rating::Stars(2)));
    assert_eq!(fixture.ratings.pending(), 1);
    assert!(fixture.ratings.take_news().errors.is_empty());
}

impl Fixture {
    /// Renames the first photo with its sidecar, and tells the ratings.
    fn move_to(&mut self, name: &str) {
        let from = self.photos[0].clone();
        let to = self.folder.path().join(name);
        let sidecar = &self.ratings.get(&from).unwrap().path;
        if sidecar.exists() {
            fs::rename(sidecar, to.with_extension("xmp")).unwrap();
        }
        fs::rename(&from, &to).unwrap();
        let mut photos = scan(self.folder.path(), false).unwrap().into_iter();
        let photo = photos.find(|photo| photo.primary == to);
        self.ratings.relocate(&[Moved { from, to: photo }], true);
        self.photos[0] = to;
    }

    fn freeze(&mut self) {
        self.ratings.freeze(&self.photos[0]);
    }

    fn thaw(&mut self) {
        self.ratings.thaw(&self.photos[0]);
        self.ratings.load_more();
    }

    fn is_settled(&self) -> bool {
        self.ratings.is_settled(&self.photos[0])
    }

    /// Handles events until the photo can be moved.
    fn until_settled(&mut self) {
        self.ratings.load_more();
        while !self.is_settled() {
            let event = self.next();
            self.ratings.handle(event);
            self.ratings.load_more();
        }
    }
}

#[test]
fn a_rating_given_while_a_photo_moves_arrives_at_the_new_place() {
    let mut fixture = listed(1);
    fixture.settle();
    fixture.freeze();
    fixture.rate(4);
    assert_eq!(fixture.shown(), Some(Rating::Stars(4)));
    assert!(fixture.is_settled());
    assert!(fixture.ratings.store().flush(Duration::ZERO), "a save");
    fixture.move_to("new.jpg");
    assert_eq!(fixture.shown(), Some(Rating::Stars(4)));
    assert_eq!(fixture.on_disk("new.xmp"), None);
    fixture.thaw();
    fixture.settle();
    assert_eq!(fixture.on_disk("new.xmp"), Some(Rating::Stars(4)));
    assert_eq!(fixture.on_disk("000.xmp"), None);
    assert_eq!(fixture.shown(), Some(Rating::Stars(4)));
}

#[test]
fn a_rating_given_just_before_is_saved_before_the_photo_moves() {
    let mut fixture = listed(1);
    fixture.settle();
    fixture.rate(3);
    fixture.freeze();
    fixture.rate(5);
    assert!(!fixture.is_settled());
    fixture.until_settled();
    assert_eq!(fixture.on_disk("000.xmp"), Some(Rating::Stars(3)));
    assert_eq!(fixture.shown(), Some(Rating::Stars(5)));
    fixture.move_to("new.jpg");
    fixture.thaw();
    fixture.settle();
    assert_eq!(fixture.on_disk("new.xmp"), Some(Rating::Stars(5)));
    assert_eq!(fixture.on_disk("000.xmp"), None);
}

#[test]
fn a_rating_that_waits_for_the_metadata_is_saved_before_the_photo_moves() {
    let mut fixture = listed(1);
    fixture.ratings.await_embedded(&fixture.photos[0]);
    fixture.settle();
    fixture.rate(3);
    assert!(fixture.ratings.get(&fixture.photos[0]).unwrap().is_held());
    fixture.freeze();
    fixture.until_settled();
    assert_eq!(fixture.on_disk("000.xmp"), Some(Rating::Stars(3)));
}

#[test]
fn a_photo_does_not_move_while_its_sidecar_is_read() {
    let mut fixture = listed(1);
    fixture.ratings.load_more();
    fixture.freeze();
    assert!(!fixture.is_settled());
    fixture.until_settled();
    // Nor is it read from then on, also if the folder scan finds it changed.
    fixture.ratings.reload(&fixture.photos[0]);
    fixture.ratings.load_more();
    assert!(fixture.is_settled());
    fixture.thaw();
    assert!(!fixture.is_settled(), "it should be read again");
}

#[test]
fn a_photo_that_was_not_moved_is_saved_where_it_is() {
    let mut fixture = listed(1);
    fixture.settle();
    fixture.freeze();
    fixture.rate(4);
    fixture.thaw();
    fixture.settle();
    assert_eq!(fixture.on_disk("000.xmp"), Some(Rating::Stars(4)));
}

#[test]
fn the_last_of_many_changes_during_a_move_counts() {
    let mut fixture = listed(1);
    fixture.settle();
    fixture.freeze();
    for n in 0..50 {
        fixture.rate(n % 5 + 1);
    }
    fixture.rate(2);
    fixture.move_to("new.jpg");
    fixture.rate(3);
    fixture.thaw();
    fixture.settle();
    assert_eq!(fixture.on_disk("new.xmp"), Some(Rating::Stars(3)));
}

#[test]
fn a_change_during_a_move_is_pending_when_the_app_ends() {
    let mut fixture = listed(1);
    fixture.settle();
    fixture.freeze();
    fixture.rate(4);
    fixture.ratings.close();
    assert_eq!(fixture.ratings.pending(), 1);
    assert_eq!(fixture.ratings.unsaved().len(), 1);
    assert!(fixture.ratings.store().flush(Duration::ZERO), "a save");
    fixture.move_to("new.jpg");
    fixture.thaw();
    fixture.settle();
    assert_eq!(fixture.on_disk("new.xmp"), Some(Rating::Stars(4)));
}

#[test]
fn a_photo_whose_rating_could_not_be_saved_can_move() {
    let mut fixture = listed(1);
    fixture.settle();
    let folder = fixture.folder.path().to_owned();
    let allow = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
    allow(0o555);
    fixture.rate(4);
    fixture.freeze();
    fixture.until_settled();
    allow(0o755);
    let before = fixture.ratings.unsaved();
    assert_eq!(before.len(), 1);
    fixture.move_to("new.jpg");
    fixture.thaw();
    let after = fixture.ratings.unsaved();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].photo, fixture.photos[0]);
    assert!(after[0].reason.is_some());
    assert_eq!(after[0].reason, before[0].reason);
    assert_eq!(after[0].change, before[0].change);
}

#[test]
fn photos_that_swap_their_names_keep_their_ratings() {
    let mut fixture = listed(2);
    fixture.settle();
    let [a, b] = [fixture.photos[0].clone(), fixture.photos[1].clone()];
    let stars = |stars| Change {
        rating: Some(Rating::Stars(stars)),
        label: None,
    };
    for (photo, rating) in [(&a, 1), (&b, 2)] {
        fixture.ratings.change(photo, &stars(rating), FILE);
    }
    fixture.settle();
    for photo in [&a, &b] {
        fixture.ratings.freeze(photo);
    }
    fixture.ratings.change(&a, &stars(5), FILE);
    let aside = fixture.folder.path().join("aside");
    for extension in ["jpg", "xmp"] {
        let [a, b] = [&a, &b].map(|path| path.with_extension(extension));
        fs::rename(&a, &aside).unwrap();
        fs::rename(&b, &a).unwrap();
        fs::rename(&aside, &b).unwrap();
    }
    let photos = scan(fixture.folder.path(), false).unwrap();
    let moved = |from: &PathBuf, to: &PathBuf| Moved {
        from: from.clone(),
        to: photos.iter().find(|photo| photo.primary == *to).cloned(),
    };
    fixture
        .ratings
        .relocate(&[moved(&a, &b), moved(&b, &a)], true);
    for photo in [&a, &b] {
        fixture.ratings.thaw(photo);
    }
    fixture.settle();
    assert_eq!(fixture.on_disk("001.xmp"), Some(Rating::Stars(5)));
    assert_eq!(fixture.on_disk("000.xmp"), Some(Rating::Stars(2)));
    for (photo, rating) in [(&a, 2), (&b, 5)] {
        let shown = fixture.ratings.get(photo).unwrap().shown.rating;
        assert_eq!(shown, Some(Rating::Stars(rating)));
    }
}

#[test]
fn a_rating_of_a_photo_nobody_can_find_is_reported() {
    let mut fixture = listed(1);
    fixture.settle();
    fixture.freeze();
    fixture.rate(4);
    let from = fixture.photos[0].clone();
    fixture.ratings.relocate(&[Moved { from, to: None }], true);
    assert_eq!(fixture.ratings.pending(), 0);
    let unsaved = fixture.ratings.unsaved();
    assert_eq!(unsaved.len(), 1);
    assert!(unsaved[0].reason.is_some());
    assert_eq!(fixture.ratings.take_news().errors.len(), 1);
}

#[test]
fn the_sidecar_in_use_stays_known_while_a_photo_waits_to_move() {
    let mut fixture = pair(false);
    // It turns out that `A.xmp` is not this photo's.
    fixture.settle();
    let own = fixture.folder.path().join("A.CR3.xmp");
    let photo = fixture.photos[0].clone();
    assert_eq!(fixture.ratings.get(&photo).unwrap().path, own);
    fixture.freeze();
    fixture.ratings.reload(&photo);
    fixture.ratings.load_more();
    assert!(fixture.is_settled());
    assert_eq!(fixture.ratings.get(&photo).unwrap().path, own);
    fixture.rate(3);
    fixture.thaw();
    fixture.settle();
    assert_eq!(fixture.on_disk("A.CR3.xmp"), Some(Rating::Stars(3)));
    assert_eq!(fixture.on_disk("A.xmp"), Some(Rating::Stars(5)));
}

#[test]
fn a_photo_whose_sidecar_was_never_read_waits_for_that() {
    let mut fixture = pair(false);
    fixture.freeze();
    assert!(!fixture.is_settled(), "whose sidecar is it?");
    fixture.until_settled();
    let track = fixture.ratings.get(&fixture.photos[0]).unwrap();
    assert!(track.is_answered);
    assert_eq!(track.path, fixture.folder.path().join("A.CR3.xmp"));
}

#[test]
fn a_retry_waits_until_the_photo_has_moved() {
    let mut fixture = listed(1);
    let sidecar = fixture.photos[0].with_extension("xmp");
    fs::write(&sidecar, "<x:xmpmeta").unwrap();
    fixture.settle();
    let (photo, number, _) = fixture.retries.try_recv().unwrap();
    fixture.freeze();
    assert!(fixture.is_settled());
    fixture.ratings.retry(&photo, number);
    fixture.ratings.load_more();
    assert!(fixture.is_settled());
    fs::remove_file(&sidecar).unwrap();
    fixture.thaw();
    fixture.settle();
    let track = fixture.ratings.get(&photo).unwrap();
    assert_eq!(track.problem, None);
}

/// Else it would take the place of something newer, or be given to the wrong photo.
#[test]
fn what_was_refused_is_not_tried_again() {
    let mut fixture = listed(2);
    let change = Change {
        rating: Some(Rating::Stars(3)),
        label: None,
    };
    let [failed, refused] = [0, 1].map(|n| fixture.photos[n].clone());
    lose(
        &mut fixture.ratings.lost,
        &failed,
        &change,
        "Why.",
        Some(Given::File(FILE.0, FILE.1)),
    );
    let lost = [Held::new(&failed, FILE, None, &change)];
    assert_eq!(fixture.ratings.lost(), lost);
    fixture.ratings.refuse(&refused, &change, "Why.");
    assert_eq!(fixture.ratings.lost(), lost);
    // Of both, nobody can tell what to save.
    fixture.ratings.refuse(&failed, &change, "Why.");
    assert_eq!(fixture.ratings.lost(), []);
    assert_eq!(fixture.ratings.unsaved().len(), 2);
}

/// The second change was given to another photo that has the name now.
#[test]
fn what_was_given_for_two_files_is_not_tried_again() {
    let label = Change {
        rating: None,
        label: Some(Some(Label::Red)),
    };
    let other = (8, FILE.1);
    for (file, is_certain) in [(FILE, true), (other, false)] {
        // Both still to be saved, and then one given up before the other.
        for is_settled in [false, true] {
            let mut fixture = listed(1);
            fixture.settle();
            let folder = fixture.folder.path().to_owned();
            let allow =
                |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
            allow(0o555);
            fixture.rate(4);
            if is_settled {
                fixture.until_settled();
            }
            let photo = fixture.photos[0].clone();
            fixture.ratings.change(&photo, &label, file);
            fixture.until_settled();
            allow(0o755);
            assert_eq!(fixture.ratings.unsaved().len(), 1);
            assert_eq!(fixture.ratings.lost().len(), usize::from(is_certain));
        }
    }
}
