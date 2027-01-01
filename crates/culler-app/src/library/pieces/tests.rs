//! Looking closely at an edited photo. The stand-in for its helper is that of the
//! tests for developing.

use std::fs;
use std::thread;
use std::time::Instant;

use culler_image::{ImageError, KeepError};
use eframe::egui::pos2;

use super::*;
use crate::library::ImageState;
use crate::library::developed::tests::{Bench, LARGE, look_at, sidecar};

const ALL: Rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
/// One of the six pieces.
const CORNER: Rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(0.2, 0.2));

/// Draws a frame with this photo zoomed in.
fn look(library: &mut Library, id: PhotoId, visible: Rect) -> Close {
    look_at(library, id);
    library.pieces(id, visible, 1, true)
}

#[track_caller]
fn complete(bench: &mut Bench, id: PhotoId, visible: Rect) -> Close {
    let mut close = Close::default();
    bench.until("pieces", |library| {
        close = look(library, id, visible);
        close.is_complete
    });
    close
}

fn places(close: &Close) -> Vec<(u32, u32)> {
    let keys = close.pieces.iter().map(|piece| piece.key);
    keys.map(|key| (key.column, key.row)).collect()
}

fn opened(names: &[&str]) -> Bench {
    let bench = Bench::new(names);
    bench.held.open();
    bench
}

#[test]
fn a_photo_gets_all_pieces_on_screen() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    let close = complete(&mut bench, id, ALL);
    let all = [(0, 0), (1, 0), (2, 0), (0, 1), (1, 1), (2, 1)];
    assert_eq!(places(&close), all);
    assert!(close.is_next && close.shortcoming.is_none());
    for piece in &close.pieces {
        assert_eq!(piece.size, (1200, 800));
        assert_eq!(piece.key.revision, bench.library.states[&id].image_revision);
    }
    // The same pixels are in both, where they touch.
    let (left, right) = (&close.pieces[0].image, &close.pieces[1].image);
    assert_eq!((left.width, right.width), (513, 514));
    let pixel = |image: &crate::jobs::Pixels, x: usize| image.rgb[x * 3];
    assert_eq!(pixel(left, 511), pixel(right, 0));
    assert_eq!(pixel(left, 512), pixel(right, 1));
    assert!(pixel(left, 0) < pixel(right, 500));
    // The brightness came with the large image, and was not measured again.
    let asked = bench.held.closely.lock().unwrap().clone();
    assert!(asked.iter().all(|(_, by)| *by != Some(4)), "{asked:?}");
    assert_eq!(asked[0], (0, None));
}

#[test]
fn nothing_is_read_before_the_view_rests() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    bench.until("large image", |library| {
        look_at(library, id);
        library.pieces(id, ALL, 1, false);
        library.is_developed(id, LARGE)
    });
    assert!(bench.held.closely.lock().unwrap().is_empty());
}

#[test]
fn what_is_around_follows_once_the_view_rests() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    let close = complete(&mut bench, id, CORNER);
    assert_eq!(places(&close), [(0, 0)]);
    bench.until("ring", |library| {
        look(library, id, CORNER);
        let wish = Wish {
            revision: library.states[&id].image_revision,
            by: 1,
            visible: ALL,
        };
        let images = library.tools.images();
        let ring = Area::of((1200, 800), CORNER, 1);
        let count = ring.keys(id, &wish).filter(|key| images.has_piece(key));
        count.count() == 4
    });
    // And then nothing more is done.
    bench.until("end", |library| {
        look(library, id, CORNER);
        !library.tools.queue.is_busy()
    });
    let asked = bench.held.closely.lock().unwrap().len();
    for _ in 0..50 {
        look(&mut bench.library, id, CORNER);
        bench.library.poll();
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(bench.held.closely.lock().unwrap().len(), asked);
}

/// Else it would be tried in each frame.
#[test]
fn what_is_around_is_left_out_without_room() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    complete(&mut bench, id, CORNER);
    // What is around it may have been begun already.
    bench.library.end_closeups();
    bench.until("end", |library| !library.tools.queue.is_busy());
    bench.library.change_images(|images| {
        images.retain_pieces(|key| (key.column, key.row) == (0, 0));
        images.reserve(99, 1 << 40);
    });
    let start = Instant::now();
    while start.elapsed() < AT_REST * 3 {
        look(&mut bench.library, id, CORNER);
        bench.library.poll();
        thread::sleep(Duration::from_millis(2));
    }
    let close = look(&mut bench.library, id, CORNER);
    assert!(close.is_complete);
    assert!(!bench.library.tools.queue.contains(id, Task::Pieces));
    let wish = Wish {
        revision: bench.library.states[&id].image_revision,
        by: 1,
        visible: CORNER,
    };
    let closeup = bench.library.tools.closeups.get(id).unwrap();
    assert!(!closeup.has_room_around(&wish));
}

#[test]
fn two_parts_that_are_missing_appear_together() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    complete(&mut bench, id, CORNER);
    // All but this one. What is around it may be on its way already.
    bench.library.end_closeups();
    bench.until("end", |library| !library.tools.queue.is_busy());
    let revision = bench.library.states[&id].image_revision;
    bench.library.change_images(|images| {
        images.retain_pieces(|key| (key.column, key.row) == (0, 0));
    });
    let close = complete(&mut bench, id, ALL);
    let groups: Vec<_> = close.pieces.iter().map(|piece| piece.group).collect();
    assert_ne!(groups[0], groups[1]);
    assert!(groups[2..].iter().all(|group| *group == groups[1]));
    assert_eq!(close.pieces[1].key.revision, revision);
}

/// The quick picture would take the place of the developed one, and then neither
/// has the same colors as the pieces.
#[test]
fn new_edits_keep_the_old_picture_and_its_pieces_until_they_are_developed() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    let before = complete(&mut bench, id, ALL);
    let old = before.pieces[0].key.revision;
    let sidecar_path = bench.folder.path().join("a.xmp");
    fs::write(sidecar_path, sidecar("+1.50")).unwrap();
    let mut is_changed = false;
    bench.until("new pieces", |library| {
        let close = look(library, id, ALL);
        is_changed |= library.states[&id].image_revision != old;
        let images = library.tools.images();
        let of = |look| images.revision((id, LARGE, look));
        assert_eq!(of(Look::Edited), None, "the quick one");
        let shown = of(Look::Developed).expect("there is none");
        assert!(close.pieces.iter().all(|piece| piece.key.revision <= shown));
        if is_changed && shown == old {
            assert_eq!(close.pieces.len(), 6);
            assert!(!close.is_complete);
        }
        is_changed && close.is_complete
    });
    let after = look(&mut bench.library, id, ALL);
    assert!(after.pieces[0].key.revision > old);
    assert_ne!(
        after.pieces[0].image.rgb[..],
        before.pieces[0].image.rgb[..]
    );
    // It is not read again for that.
    let asked = bench.held.closely.lock().unwrap().clone();
    assert_eq!(asked.iter().filter(|(_, by)| by.is_none()).count(), 1);
}

#[test]
fn a_photo_is_kept_for_a_moment_after_it_was_left() {
    let mut bench = opened(&["a", "b"]);
    let (a, b) = (bench.id("a"), bench.id("b"));
    complete(&mut bench, a, ALL);
    let ended = |bench: &Bench| bench.held.ended.lock().unwrap().clone();
    look_at(&mut bench.library, b);
    assert!(ended(&bench).is_empty());
    bench.until("end", |library| library.tools.closeups.get(a).is_none());
    assert_eq!(ended(&bench)[0], 0);
    assert!(!bench.library.has_pieces(a, Look::Original));
}

#[test]
fn only_one_photo_that_was_left_stays_unpacked() {
    let mut bench = opened(&["a", "b", "c"]);
    for name in ["a", "b", "c"] {
        let id = bench.id(name);
        bench.until("unpacking", |library| {
            look(library, id, ALL);
            let closeup = library.tools.closeups.get(id);
            closeup.is_some_and(|closeup| closeup.is_kept())
        });
    }
    assert!(bench.held.ended.lock().unwrap().contains(&0));
    assert!(bench.library.tools.closeups.get(bench.id("c")).is_some());
}

#[test]
fn all_helpers_end_at_once_when_nobody_looks() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    for what in 0..3 {
        complete(&mut bench, id, ALL);
        assert!(bench.library.tools.closeups.get(id).is_some());
        match what {
            0 => bench.library.end_closeups(),
            1 => drop(bench.library.image(id, Size::Full, Look::Original)),
            _ => bench.library.open(bench.folder.path().to_owned(), false),
        }
        assert!(bench.library.tools.closeups.get(id).is_none(), "{what}");
    }
}

#[test]
fn a_photo_without_pieces_is_shown_as_before() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    bench.until("metadata", |library| {
        look_at(library, id);
        library.is_developed(id, LARGE)
    });
    assert!(bench.library.has_pieces(id, Look::Edited));
    assert!(!bench.library.has_pieces(id, Look::Original));
    let broken = ImageError::Unsupported("broken".into());
    *bench.held.trouble.lock().unwrap() = Some(KeepError::Failed(broken));
    bench.until("failure", |library| {
        look(library, id, ALL);
        !library.has_pieces(id, Look::Edited)
    });
    bench.until("quick image", |library| {
        let image = library.image(id, Size::Full, Look::Edited);
        matches!(image, ImageState::Ready(_))
    });
    assert!(
        bench.library.is_developed(id, LARGE),
        "the fitted one stays"
    );
}

/// It is looked at again when the folder watch tells of the change.
#[test]
fn a_file_that_has_changed_is_not_asked_for_again() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    *bench.held.trouble.lock().unwrap() = Some(KeepError::Changed);
    let mut reason = None;
    bench.until("answer", |library| {
        reason = look(library, id, ALL).shortcoming;
        reason.is_some()
    });
    for _ in 0..50 {
        look(&mut bench.library, id, ALL);
        bench.library.poll();
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(bench.held.closely.lock().unwrap().len(), 1);
    assert!(bench.library.has_pieces(id, Look::Edited));
}

/// The brightness is not kept with compressed images.
#[test]
fn the_brightness_is_measured_if_the_large_image_lacks_it() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    let with = complete(&mut bench, id, ALL);
    bench.library.end_closeups();
    let key = (id, LARGE, Look::Developed);
    bench.library.change_images(|images| {
        let (image, revision) = images.get(key).unwrap();
        let mut facts = images.facts(key).unwrap().clone();
        facts.brightness = None;
        images.insert(key, image, facts, revision);
        images.retain_pieces(|_| false);
    });
    let without = complete(&mut bench, id, ALL);
    let asked = bench.held.closely.lock().unwrap().clone();
    assert!(asked.iter().any(|(_, by)| *by == Some(4)), "{asked:?}");
    assert_eq!(with.pieces.len(), without.pieces.len());
}
