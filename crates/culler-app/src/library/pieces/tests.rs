//! Looking closely at an edited photo. The stand-in for its helper is that of the
//! tests for developing.

use std::collections::HashMap;
use std::fs;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Instant;

use culler_image::{ColorShift, ImageError, KeepError};
use eframe::egui::{pos2, vec2};

use super::*;
use crate::files::{How, Order};
use crate::jobs::{Facts, PieceKey};
use crate::library::ImageState;
use crate::library::developed::tests::{Bench, Held, LARGE, SHIFT, look_at, sidecar};

const ALL: Rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
/// One of the six pieces.
const CORNER: Rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(0.2, 0.2));

/// Draws a frame with this photo zoomed in, as the loupe does for one of several.
fn look_beside(library: &mut Library, id: PhotoId, near: &[PhotoId], visible: Rect) -> Close {
    library.set_priority(Some(id), &[], near);
    for &id in near.iter().chain(&[id]) {
        library.image(id, LARGE, Look::Edited);
    }
    library.pieces(id, visible, 1, true)
}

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
    // The closeup counts as ended an instant before its helper is told.
    let held = bench.held.clone();
    bench.until("end", |library| {
        library.tools.closeups.get(a).is_none() && !held.ended.lock().unwrap().is_empty()
    });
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

/// As when the user steps on with the zoom kept: the photo left is a neighbor then.
#[test]
fn only_one_photo_that_was_left_stays_unpacked_beside_its_neighbors() {
    let mut bench = opened(&["a", "b", "c"]);
    let [a, b, c] = ["a", "b", "c"].map(|name| bench.id(name));
    for (id, near) in [(a, vec![b]), (b, vec![c, a]), (c, vec![b])] {
        bench.until("unpacking", |library| {
            look_beside(library, id, &near, ALL);
            let closeup = library.tools.closeups.get(id);
            closeup.is_some_and(|closeup| closeup.is_kept())
        });
    }
    assert!(bench.held.ended.lock().unwrap().contains(&0));
    assert!(bench.library.tools.closeups.get(a).is_none());
    assert!(bench.library.tools.closeups.get(c).is_some());
}

/// Its work would hold up the photo that is looked at now.
#[test]
fn nothing_more_is_made_of_a_photo_that_was_left_for_its_neighbor() {
    let mut bench = opened(&["a", "b"]);
    let (a, b) = (bench.id("a"), bench.id("b"));
    bench.until("large images", |library| {
        look_beside(library, a, &[b], CORNER);
        let images = library.tools.images();
        [a, b]
            .iter()
            .all(|&id| images.revision((id, LARGE, Look::Developed)).is_some())
    });
    // From here on, only the piece in the corner is missing.
    bench.library.end_closeups();
    bench.until("end", |library| !library.tools.queue.is_busy());
    bench
        .library
        .change_images(|images| images.retain_pieces(|_| false));
    bench.held.parts.lock().unwrap().clear();
    bench.held.hold_helpers(true);
    let held = Arc::clone(&bench.held);
    let unpacked = held.closely.lock().unwrap().len();
    bench.until("unpacking", |library| {
        look_beside(library, a, &[b], CORNER);
        held.closely.lock().unwrap().len() > unpacked
    });
    bench.held.hold_helpers(false);
    bench.until("a part", |library| {
        look_beside(library, a, &[b], CORNER);
        // The noise is measured right before it.
        let is_read = held.closely.lock().unwrap().len() > unpacked + 1;
        held.hold_helpers(is_read);
        is_read
    });
    let start = Instant::now();
    while start.elapsed() < AT_REST * 2 {
        look_beside(&mut bench.library, b, &[a], CORNER);
        bench.library.poll();
        thread::sleep(Duration::from_millis(2));
    }
    bench.held.hold_helpers(false);
    let complete = |library: &mut Library| look_beside(library, b, &[a], CORNER).is_complete;
    bench.until("its neighbor", complete);
    let parts = bench.held.parts.lock().unwrap().clone();
    let first = parts[0].0;
    let of_a = parts.iter().filter(|(number, _)| *number == first).count();
    assert!(of_a <= 1, "{parts:?}");
}

/// The pixels of each piece, by column and row.
fn pixels(close: &Close) -> HashMap<(u32, u32), Vec<u8>> {
    let pieces = close.pieces.iter();
    pieces
        .map(|piece| ((piece.key.column, piece.key.row), piece.image.rgb.to_vec()))
        .collect()
}

/// What is shown is always of one state: the large image and all pieces over it.
#[test]
fn what_changes_while_a_helper_works_is_never_mixed_with_what_was() {
    const NEW_FILE: &str = "another photo";
    // In a library that never saw another state.
    let fresh = |content: &str, exposure: &str| {
        let mut bench = Bench::with(&[("a", content, exposure)]);
        bench.held.open();
        let id = bench.id("a");
        pixels(&complete(&mut bench, id, ALL))
    };
    let was = fresh("a", "+0.50");
    for (is_file, while_unpacking) in [(false, true), (false, false), (true, true), (true, false)] {
        let what = format!("file: {is_file}, while unpacking: {while_unpacking}");
        let is = match is_file {
            true => fresh(NEW_FILE, "+0.50"),
            false => fresh("a", "-1.00"),
        };
        assert!(was.iter().all(|(place, old)| is[place] != *old), "{what}");
        let mut bench = opened(&["a"]);
        let id = bench.id("a");
        bench.until("large image", |library| {
            look_at(library, id);
            library.is_developed(id, LARGE)
        });
        let held = Arc::clone(&bench.held);
        hang(&mut bench, id, while_unpacking);
        let old = bench.library.states[&id].image_revision;
        match is_file {
            true => fs::write(bench.folder.path().join("a.cr3"), NEW_FILE).unwrap(),
            false => fs::write(bench.folder.path().join("a.xmp"), sidecar("-1.00")).unwrap(),
        }
        bench.library.refocused();
        let mut is_let_go = false;
        bench.until("the new state", |library| {
            let close = look(library, id, ALL);
            let now = library.states[&id].image_revision;
            if now != old && !is_let_go {
                assert!(!close.is_complete, "{what}");
                assert!(is_file || held.hanging() == 1, "{what}");
                let_go(&held);
                is_let_go = true;
            }
            let expected = match close.revision == Some(old) {
                true => &was,
                false => &is,
            };
            for (place, shown) in pixels(&close) {
                assert!(shown == expected[&place], "{what}: {place:?}");
            }
            now != old && close.is_complete && close.revision == Some(now)
        });
        // Another file needs another helper, other edits do not.
        let asked = held.closely.lock().unwrap().clone();
        let unpacked = asked.iter().filter(|(_, by)| by.is_none()).count();
        assert_eq!(unpacked, 1 + usize::from(is_file), "{what}: {asked:?}");
        assert_eq!(held.ended.lock().unwrap().contains(&0), is_file, "{what}");
    }
}

/// Looks at a photo until its helper hangs: while it unpacks, or reads a part.
#[track_caller]
fn hang(bench: &mut Bench, id: PhotoId, while_unpacking: bool) {
    let held = Arc::clone(&bench.held);
    held.hold_helpers(while_unpacking);
    held.hold_parts(!while_unpacking);
    bench.until("a helper that hangs", |library| {
        look(library, id, ALL);
        held.hanging() == 1
    });
    let is_part = !held.parts.lock().unwrap().is_empty();
    assert_eq!(is_part, !while_unpacking);
}

fn let_go(held: &Held) {
    held.hold_helpers(false);
    held.hold_parts(false);
}

#[test]
fn a_photo_left_while_it_is_unpacked_gets_no_pieces() {
    let mut bench = opened(&["a", "b"]);
    let (a, b) = (bench.id("a"), bench.id("b"));
    let held = Arc::clone(&bench.held);
    held.hold_helpers(true);
    bench.until("unpacking", |library| {
        look_beside(library, a, &[b], ALL);
        !held.closely.lock().unwrap().is_empty()
    });
    look_beside(&mut bench.library, b, &[a], ALL);
    held.hold_helpers(false);
    bench.until("its neighbor", |library| {
        let close = look_beside(library, b, &[a], ALL);
        assert!(close.pieces.iter().all(|piece| piece.key.photo == b));
        close.is_complete
    });
    let asked = held.closely.lock().unwrap().clone();
    assert!(
        asked
            .iter()
            .all(|(number, by)| *number != 0 || by.is_none()),
        "{asked:?}"
    );
}

#[test]
fn panning_asks_for_what_is_missing_and_first_for_what_is_on_screen() {
    const LEFT: Rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(0.2, 1.0));
    const MIDDLE: Rect = Rect::from_min_max(pos2(0.1, 0.0), pos2(0.6, 1.0));
    let mut bench = opened(&["a", "b"]);
    let (id, other) = (bench.id("a"), bench.id("b"));
    complete(&mut bench, id, LEFT);
    // Without what is around it.
    bench.library.end_closeups();
    bench.until("end", |library| !library.tools.queue.is_busy());
    bench
        .library
        .change_images(|images| images.retain_pieces(|key| key.column == 0));
    bench.held.parts.lock().unwrap().clear();
    let close = complete(&mut bench, id, MIDDLE);
    assert_eq!(places(&close), [(0, 0), (1, 0), (0, 1), (1, 1)]);
    bench.until("ring", |library| {
        look(library, id, MIDDLE);
        library
            .tools
            .images()
            .size_of_pieces(id, &wish_of(library, id))
            .is_some()
            && held_columns(library, id) == [0, 1, 2]
    });
    let parts = bench.held.parts.lock().unwrap().clone();
    // Each with some pixels around it for the filters.
    let columns: Vec<_> = (parts.iter())
        .map(|(_, part)| ((part.left + 60) / 512, (part.left + part.width - 60) / 512))
        .collect();
    assert_eq!(columns, [(1, 1), (2, 2)], "{parts:?}");

    // Two photos side by side ask for theirs one after the other.
    let see = |library: &mut Library| {
        library.set_compared(Some(id), &[other], &[other]);
        [id, other].map(|id| {
            library.image(id, LARGE, Look::Edited);
            library.pieces(id, ALL, 1, true).is_complete
        })
    };
    let held = Arc::clone(&bench.held);
    held.hold_parts(true);
    bench.until("both large images", |library| {
        see(library);
        let are_kept = [id, other].map(|id| library.tools.closeups.get(id));
        let mut are_kept = are_kept.iter().flatten().filter(|one| one.is_kept());
        are_kept.nth(1).is_some()
            && [id, other]
                .iter()
                .all(|&id| library.is_developed(id, LARGE))
            && held.hanging() == 1
    });
    let start = Instant::now();
    while start.elapsed() < AT_REST * 2 {
        assert!(see(&mut bench.library).contains(&false));
        bench.library.poll();
        thread::sleep(Duration::from_millis(2));
        assert_eq!(bench.held.hanging(), 1);
    }
    bench.held.hold_parts(false);
    bench.until("both", |library| see(library) == [true; 2]);
    assert_eq!(
        bench
            .held
            .most_reading
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
}

fn wish_of(library: &Library, id: PhotoId) -> Wish {
    Wish {
        revision: library.states[&id].image_revision,
        by: 1,
        visible: ALL,
    }
}

/// The columns of which all pieces are in memory.
fn held_columns(library: &Library, id: PhotoId) -> Vec<u32> {
    let images = library.tools.images();
    let keys: Vec<_> = Area::of((1200, 800), ALL, 0)
        .keys(id, &wish_of(library, id))
        .collect();
    let is_there = |column: &u32| {
        let mut of = keys.iter().filter(|key| key.column == *column);
        of.all(|key| images.has_piece(key))
    };
    (0..3).filter(is_there).collect()
}

/// A pan while a part is made: what is on screen now is next, not the old view.
#[test]
fn a_pan_while_a_part_is_made_changes_what_comes_next() {
    const OTHER: Rect = Rect::from_min_max(pos2(0.9, 0.9), pos2(1.0, 1.0));
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    bench.until("large image", |library| {
        look_at(library, id);
        library.is_developed(id, LARGE)
    });
    let held = Arc::clone(&bench.held);
    bench.until("a part", |library| {
        look(library, id, CORNER);
        let is_read = held.closely.lock().unwrap().len() > 1;
        held.hold_helpers(is_read);
        is_read
    });
    look(&mut bench.library, id, OTHER);
    thread::sleep(AT_REST * 2);
    held.hold_helpers(false);
    let close = complete(&mut bench, id, OTHER);
    assert_eq!(places(&close), [(2, 1)]);
    let parts = held.parts.lock().unwrap().clone();
    assert!(parts[1].1.left > 900 && parts[1].1.top > 400, "{parts:?}");
}

/// The window draws with these, and would stand still.
#[test]
fn nothing_waits_while_a_helper_hangs() {
    for while_unpacking in [true, false] {
        let mut bench = opened(&["a", "b"]);
        let (a, b) = (bench.id("a"), bench.id("b"));
        bench.until("large image", |library| {
            look_at(library, a);
            library.is_developed(a, LARGE)
        });
        let held = Arc::clone(&bench.held);
        hang(&mut bench, a, while_unpacking);
        let quickly = |what: &str, library: &mut Library, work: &dyn Fn(&mut Library)| {
            let start = Instant::now();
            work(library);
            // Far more than it takes, and far less than the helper hangs.
            let took = start.elapsed();
            assert!(took < Duration::from_secs(1), "{what}: {took:?}");
        };
        let library = &mut bench.library;
        for id in [a, b, a] {
            for visible in [ALL, CORNER] {
                quickly("look", library, &|library| {
                    look(library, id, visible);
                });
                quickly("poll", library, &|library| {
                    library.poll();
                });
            }
        }
        // The other photo may have begun as well.
        assert!(held.hanging() >= 1);
        quickly("end", library, &|library| library.end_closeups());
        quickly("look again", library, &|library| {
            look(library, a, ALL);
        });
        let folder = bench.folder.path();
        quickly("open", library, &|library| {
            library.open(folder.to_owned(), false);
        });
        bench.until("end", |library| !library.tools.queue.is_busy());
    }
}

/// The helper opens the file by its name, which may be gone by then.
#[test]
fn a_photo_renamed_while_it_is_unpacked_keeps_its_pieces() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    let held = Arc::clone(&bench.held);
    held.hold_helpers(true);
    bench.until("unpacking", |library| {
        look(library, id, ALL);
        !held.closely.lock().unwrap().is_empty()
    });
    bench.start(id, Order::Rename(vec![(id, "b".to_owned())]));
    bench.until("new name", |library| {
        let primary = &library.photos()[0].primary;
        primary.file_stem().unwrap() == "b"
    });
    let gone = ImageError::Io(std::io::ErrorKind::NotFound.into());
    *held.trouble.lock().unwrap() = Some(KeepError::Failed(gone));
    held.hold_helpers(false);
    let close = complete(&mut bench, id, ALL);
    assert_eq!(close.pieces.len(), 6);
    assert!(held.trouble.lock().unwrap().is_none());
}

/// An image with every pixel takes far more.
#[test]
fn without_memory_for_a_piece_less_is_made_and_not_more() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    fail_for_memory(&mut bench, id, |_| false);
    let mut reason = None;
    bench.until("shortcoming", |library| {
        reason = look(library, id, CORNER).shortcoming;
        reason.is_some()
    });
    assert_eq!(reason.as_deref(), Some("not enough memory"));
    assert!(bench.library.has_pieces(id, Look::Edited));
    let tasks = [Task::Pieces, Task::Image(Size::Full, Look::Edited)];
    assert!(
        !tasks
            .iter()
            .any(|&task| bench.library.tools.queue.contains(id, task))
    );
    // Another view is tried at once.
    complete(&mut bench, id, ALL);
}

/// The view in the corner has only these pieces, and then the system has no memory
/// for more.
#[track_caller]
fn fail_for_memory(bench: &mut Bench, id: PhotoId, stays: impl Fn(&PieceKey) -> bool) {
    complete(bench, id, CORNER);
    bench.library.end_closeups();
    bench.until("end", |library| !library.tools.queue.is_busy());
    bench
        .library
        .change_images(|images| images.retain_pieces(stays));
    let held = Arc::clone(&bench.held);
    held.hold_helpers(true);
    bench.until("a helper", |library| {
        look(library, id, CORNER);
        library.tools.closeups.get(id).is_some()
    });
    let state = &bench.library.states[&id];
    let job = Job {
        photo: id,
        revision: state.image_revision,
        source: Arc::clone(&state.source),
        recipe: Arc::clone(&state.recipe),
        task: Task::Pieces,
        dimensions: None,
        fill: false,
        needs: 0,
    };
    assert!(bench.library.apply_closeup(&job, Err(Trouble::NoMemory)));
    held.parts.lock().unwrap().clear();
    held.hold_helpers(false);
}

#[test]
fn what_is_around_waits_as_well_without_memory() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    fail_for_memory(&mut bench, id, |key| (key.column, key.row) == (0, 0));
    let held = Arc::clone(&bench.held);
    let start = Instant::now();
    while start.elapsed() < AT_REST * 4 {
        let close = look(&mut bench.library, id, CORNER);
        // Nothing that is on screen is missing.
        assert!(close.is_complete && close.shortcoming.is_none());
        bench.library.poll();
        thread::sleep(Duration::from_millis(2));
    }
    assert!(held.parts.lock().unwrap().is_empty());
    // It is tried again later.
    bench.until("ring", |library| {
        look(library, id, CORNER);
        !held.parts.lock().unwrap().is_empty()
    });
}

/// Until `a` is there large and its helper hangs. `b` is the next photo, and has
/// not been looked at.
fn ahead(ways: impl FnOnce(&mut Bench, PhotoId, PhotoId)) {
    let mut bench = opened(&["a", "b", "c"]);
    let (a, b) = (bench.id("a"), bench.id("b"));
    bench.until("large image", |library| {
        look_at(library, a);
        library.is_developed(a, LARGE) && !library.tools.queue.is_busy()
    });
    hang(&mut bench, a, true);
    let start = Instant::now();
    while start.elapsed() < AT_REST * 2 {
        look_beside(&mut bench.library, a, &[b], ALL);
        bench.library.poll();
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(bench.held.read(), ["a"]);
    ways(&mut bench, a, b);
}

/// With all pieces on screen missing, the next photo is not developed yet.
#[test]
fn the_next_photo_waits_until_the_view_is_whole() {
    ahead(|bench, a, b| {
        // A thumbnail on screen comes all the same.
        let c = bench.id("c");
        fs::write(bench.folder.path().join("c.xmp"), sidecar("-1.00")).unwrap();
        bench.library.refocused();
        let before = bench.library.states[&c].image_revision;
        bench.until("thumbnail", |library| {
            library.set_priority(Some(a), &[c], &[b]);
            library.pieces(a, ALL, 1, true);
            library.image(c, Size::Grid, Look::Edited);
            library.states[&c].image_revision > before && library.is_developed(c, Size::Grid)
        });
        assert_eq!(bench.held.read(), ["a"]);
        let_go(&bench.held);
        let held = Arc::clone(&bench.held);
        bench.until("the view", |library| {
            // Also not in the moment between unpacking and the first part.
            assert_eq!(held.read(), ["a"]);
            look_beside(library, a, &[b], ALL).is_complete
        });
        bench.until("the next photo", |library| {
            look_beside(library, a, &[b], ALL);
            library.is_developed(b, LARGE)
        });
    });
}

#[test]
fn the_next_photo_waits_no_longer_once_the_view_is_left() {
    ahead(|bench, a, b| {
        // Zoomed out. Nothing else tells the queue.
        assert!(bench.library.tools.queue.holds_ahead());
        bench.library.leave_closeup(a);
        assert!(!bench.library.tools.queue.holds_ahead());
        bench.until("the next photo", |library| {
            library.set_priority(Some(a), &[], &[b]);
            library.image(b, LARGE, Look::Edited);
            library.is_developed(b, LARGE)
        });
    });
    ahead(|bench, _, _| {
        // No more frames are drawn, as when the window is hidden.
        assert!(bench.library.tools.queue.is_busy());
        bench.until("the next photo", |library| !library.tools.queue.is_busy());
    });
}

#[test]
fn the_next_photo_waits_no_longer_after_a_failure() {
    ahead(|bench, a, b| {
        let broken = ImageError::Io(std::io::ErrorKind::InvalidData.into());
        *bench.held.trouble.lock().unwrap() = Some(KeepError::Failed(broken));
        let_go(&bench.held);
        bench.until("the failure", |library| {
            look_beside(library, a, &[b], ALL);
            library.states[&a].failed.contains_key(&PIECES)
        });
        bench.until("the next photo", |library| {
            look_beside(library, a, &[b], ALL);
            library.is_developed(b, LARGE)
        });
    });
    ahead(|bench, a, b| {
        let closeup = bench.library.tools.closeups.get(a).unwrap();
        closeup.note_lack_of_memory();
        look_beside(&mut bench.library, a, &[b], ALL);
        assert!(!bench.library.tools.queue.holds_ahead());
        bench.until("the next photo", |library| {
            look_beside(library, a, &[b], ALL);
            library.is_developed(b, LARGE)
        });
    });
}

/// Draws a frame of a photo zoomed in with "Keep zoom". Whether its own view is
/// whole, and those of its neighbors.
fn step(library: &mut Library, id: PhotoId, near: &[PhotoId], visible: Rect) -> (bool, bool) {
    let close = look_beside(library, id, near, visible);
    let is_whole = close.is_complete;
    let is_ahead = close.is_settled && near.iter().all(|&id| library.pieces_ahead(id, visible, 1));
    (is_whole, is_ahead)
}

#[test]
fn with_the_zoom_kept_the_neighbors_have_their_view_and_no_helper() {
    let mut bench = opened(&["a", "b", "c"]);
    let [a, b, c] = ["a", "b", "c"].map(|name| bench.id(name));
    let held = Arc::clone(&bench.held);
    bench.until("the neighbors", |library| {
        assert!(held.alive() <= 2);
        step(library, b, &[c, a], CORNER) == (true, true)
    });
    for id in [a, c] {
        assert!(bench.library.tools.closeups.get(id).is_none());
    }
    assert!(bench.library.tools.closeups.get(b).is_some());
    assert_eq!(held.alive(), 1);
    // And then nothing more is done, also once the helper left alone would have ended.
    bench.until("end", |library| {
        step(library, b, &[c, a], CORNER);
        !library.tools.queue.is_busy()
    });
    let asked = held.closely.lock().unwrap().len();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        assert_eq!(step(&mut bench.library, b, &[c, a], CORNER), (true, true));
        bench.library.poll();
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(held.closely.lock().unwrap().len(), asked);
    assert_eq!(held.alive(), 1);
    // Only what is seen was made of them.
    let images = bench.library.tools.images();
    for id in [a, c] {
        let keys = Area::of((1200, 800), ALL, 0).keys(id, &wish_of(&bench.library, id));
        assert_eq!(keys.filter(|key| images.has_piece(key)).count(), 1);
    }
    drop(images);
    // The next one is sharp in its first frame, before anything is asked for.
    bench.library.set_priority(Some(c), &[], &[b]);
    let close = bench.library.pieces(c, CORNER, 1, false);
    assert!(close.is_complete && close.pieces.len() == 1);
}

#[test]
fn a_neighbor_that_is_unpacked_when_the_user_gets_there_goes_on() {
    let mut bench = opened(&["a", "b", "c"]);
    let [a, b, c] = ["a", "b", "c"].map(|name| bench.id(name));
    // With all around it. Else that would be held too, and the neighbor comes after it.
    bench.until("its pieces", |library| {
        step(library, a, &[], CORNER) == (true, true)
    });
    let held = Arc::clone(&bench.held);
    held.hold_helpers(true);
    bench.until("its neighbor", |library| {
        step(library, a, &[b], CORNER);
        held.closely.lock().unwrap().contains(&(1, None))
    });
    look_beside(&mut bench.library, b, &[c, a], ALL);
    held.hold_helpers(false);
    bench.until("its pieces", |library| {
        look_beside(library, b, &[c, a], ALL).is_complete
    });
    let asked = held.closely.lock().unwrap().clone();
    let unpacked: Vec<_> = asked.iter().filter(|(_, by)| by.is_none()).collect();
    assert_eq!(unpacked, [&(0, None), &(1, None)]);

    // One that the user jumps away from ends at once.
    held.hold_helpers(true);
    bench.until("the next", |library| {
        step(library, b, &[c, a], ALL);
        held.closely.lock().unwrap().contains(&(2, None))
    });
    bench.library.set_priority(Some(a), &[], &[b]);
    assert!(held.ended.lock().unwrap().contains(&2));
    assert!(bench.library.tools.closeups.get(c).is_none());
}

/// As with a click on the photo after the next one: the one between is a neighbor of
/// both.
#[test]
fn jumping_over_a_neighbor_leaves_two_photos_unpacked() {
    let mut bench = opened(&["a", "b", "c", "d"]);
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|name| bench.id(name));
    let held = Arc::clone(&bench.held);
    // With what is around it: read under the hold, that would keep the neighbor waiting.
    bench.until("the view", |library| step(library, a, &[], CORNER).1);
    held.hold_helpers(true);
    bench.until("its neighbor", |library| {
        step(library, a, &[b], CORNER);
        library.tools.closeups.get(b).is_some()
    });
    assert_eq!(held.alive(), 2);
    bench.until("the photo beyond", |library| {
        look_beside(library, c, &[d, b], CORNER);
        assert!(held.alive() <= 2);
        library.tools.closeups.get(c).is_some()
    });
    assert!(bench.library.tools.closeups.get(b).is_none());
    held.hold_helpers(false);
    bench.until("its neighbors", |library| {
        assert!(held.alive() <= 2);
        step(library, c, &[d, b], CORNER) == (true, true)
    });
}

/// Work in the background can take the room while a neighbor is unpacked.
#[test]
fn a_neighbor_for_which_there_was_no_room_is_not_unpacked_again_at_once() {
    let mut bench = opened(&["a", "b"]);
    let (a, b) = (bench.id("a"), bench.id("b"));
    let held = Arc::clone(&bench.held);
    bench.until("the view", |library| step(library, a, &[], CORNER).1);
    held.hold_helpers(true);
    bench.until("its neighbor", |library| {
        step(library, a, &[b], CORNER);
        held.hanging() == 1
    });
    let fill = |library: &mut Library| {
        library.change_images(|images| images.reserve(99, 1 << 40));
    };
    fill(&mut bench.library);
    held.hold_helpers(false);
    bench.until("no room", |library| {
        step(library, a, &[b], CORNER);
        library.tools.closeups.get(b).is_none()
    });
    // It comes back, and goes again each time.
    bench.library.change_images(|images| images.release(99));
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        step(&mut bench.library, a, &[b], CORNER);
        bench.library.poll();
        thread::sleep(Duration::from_millis(5));
    }
    let unpacked = |held: &Held| {
        let asked = held.closely.lock().unwrap();
        asked.iter().filter(|(_, by)| by.is_none()).count()
    };
    assert_eq!(unpacked(&held), 2);
    bench.until("another try", |library| step(library, a, &[b], CORNER).1);
    assert_eq!(unpacked(&held), 3);
}

/// At 100%, the user is more likely to go on in the photo than to the next one.
#[test]
fn neighbors_wait_until_the_view_rests_and_has_all_that_is_around_it() {
    let mut bench = opened(&["a", "b"]);
    let (a, b) = (bench.id("a"), bench.id("b"));
    let held = Arc::clone(&bench.held);
    bench.until("large images", |library| {
        look_beside(library, a, &[b], CORNER);
        library.is_developed(b, LARGE)
    });
    bench.until("its neighbor", |library| {
        step(library, a, &[b], CORNER);
        let has_begun = library.tools.closeups.get(b).is_some();
        if has_begun {
            let wish = wish_of(library, a);
            let images = library.tools.images();
            let mut ring = Area::of((1200, 800), CORNER, 1).keys(a, &wish);
            assert!(
                ring.all(|key| images.has_piece(&key)),
                "the ring comes first"
            );
        }
        has_begun || library.has_view_ahead(b)
    });
    bench.until("the neighbor", |library| step(library, a, &[b], CORNER).1);

    // All that is seen now is there. Small steps, without a rest.
    bench
        .library
        .change_images(|images| images.retain_pieces(|key| key.photo == a));
    bench.until("everything", |library| step(library, a, &[], ALL).1);
    let count = held.closely.lock().unwrap().len();
    let start = Instant::now();
    let mut moved = 0.0;
    while start.elapsed() < AT_REST * 4 {
        moved = 0.001 - moved;
        let seen = CORNER.translate(vec2(moved, 0.0));
        let (is_whole, _) = step(&mut bench.library, a, &[b], seen);
        assert!(is_whole);
        bench.library.poll();
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(held.closely.lock().unwrap().len(), count);
    bench.until("the neighbor again", |library| {
        step(library, a, &[b], CORNER).1
    });
}

/// Such a pane would hold up everything else for good.
#[test]
fn a_pane_without_room_holds_nothing() {
    let mut bench = opened(&["a", "b", "c", "d", "e"]);
    let ids = ["a", "b", "c", "d"].map(|name| bench.id(name));
    let others = [ids[1], ids[2], ids[3]];
    let held = Arc::clone(&bench.held);
    // The last pane is too small, unless it `has_room`.
    let see = |library: &mut Library, has_room: bool| {
        library.set_compared(Some(ids[0]), &others, &others);
        let all = ids.map(|id| {
            library.image(id, LARGE, Look::Edited);
            if id == ids[3] && !has_room {
                library.leave_closeup(id);
                return library.is_developed(id, LARGE);
            }
            library.pieces(id, CORNER, 1, true).is_complete
        });
        all.iter().all(|is_complete| *is_complete)
    };
    bench.until("the others", |library| see(library, false));
    assert!(!bench.library.tools.queue.holds_ahead());
    held.hold_helpers(true);
    bench.until("its helper", |library| {
        see(library, true);
        held.hanging() == 1
    });
    assert!(bench.library.tools.queue.holds_ahead());
    see(&mut bench.library, false);
    assert!(!bench.library.tools.queue.holds_ahead());
    held.hold_helpers(false);
}

#[test]
fn neighbors_give_way_to_the_view() {
    neighbors_give_way(false);
}

/// On a slow computer, what is around the view is still being read when the room goes.
#[test]
fn neighbors_give_way_to_the_view_while_more_of_it_is_read() {
    neighbors_give_way(true);
}

fn neighbors_give_way(is_being_read: bool) {
    let mut bench = opened(&["a", "b"]);
    let (a, b) = (bench.id("a"), bench.id("b"));
    let held = Arc::clone(&bench.held);
    // Without room, no helper is begun.
    let close = complete(&mut bench, a, CORNER);
    if is_being_read {
        bench.until("rest", |library| {
            look_beside(library, a, &[], CORNER).is_settled
        });
        let on_screen = places(&close);
        held.hold_parts(true);
        bench.library.change_images(|images| {
            images.retain_pieces(|key| on_screen.contains(&(key.column, key.row)));
        });
        bench.until("the read around the view", |library| {
            look_beside(library, a, &[], CORNER);
            held.hanging() == 1
        });
    }
    bench
        .library
        .change_images(|images| images.reserve(99, 1 << 40));
    let start = Instant::now();
    while start.elapsed() < AT_REST * 2 {
        assert_eq!(step(&mut bench.library, a, &[b], CORNER), (true, false));
        bench.library.poll();
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        held.closely
            .lock()
            .unwrap()
            .iter()
            .all(|(one, _)| *one == 0)
    );
    // What is around the view is made or was refused, and nothing of it is under way:
    // with room again, it would be read while the helpers are held below.
    held.hold_parts(false);
    bench.until("the end of the work around the view", |library| {
        look_beside(library, a, &[b], CORNER).is_settled && !library.is_busy()
    });
    bench.library.change_images(|images| images.release(99));
    // What is unpacked while the user moves on in the photo goes no further.
    held.hold_helpers(true);
    bench.until("its neighbor", |library| {
        step(library, a, &[b], CORNER);
        held.closely.lock().unwrap().contains(&(1, None))
    });
    held.hold_helpers(false);
    held.hold_parts(true);
    held.parts.lock().unwrap().clear();
    bench.library.change_images(|images| {
        images.retain_pieces(|key| (key.column, key.row) == (0, 0));
    });
    bench.until("a part", |library| {
        step(library, a, &[b], ALL);
        held.hanging() == 1
    });
    let start = Instant::now();
    while start.elapsed() < AT_REST * 2 {
        step(&mut bench.library, a, &[b], ALL);
        bench.library.poll();
        thread::sleep(Duration::from_millis(2));
    }
    held.hold_parts(false);
    bench.until("the view", |library| step(library, a, &[b], ALL).0);
    let parts = held.parts.lock().unwrap().clone();
    let first_of_b = parts.iter().position(|(one, _)| *one == 1);
    assert!(first_of_b.is_none_or(|at| at >= 2), "{parts:?}");
    bench.until("its neighbor", |library| step(library, a, &[b], ALL).1);
}

/// The focused photo is unpacked first, and nothing is made around it before all
/// that is on screen is there.
#[test]
fn compared_photos_all_get_what_is_on_screen_first() {
    let mut bench = opened(&["a", "b", "c", "d"]);
    // As the window does, the focused one asks first.
    let ids = ["b", "a", "c", "d"].map(|name| bench.id(name));
    let others = [ids[1], ids[2], ids[3]];
    let see = |library: &mut Library, by: u32, visible: Rect| {
        library.set_compared(Some(ids[0]), &others, &others);
        ids.map(|id| {
            library.image(id, LARGE, Look::Edited);
            library.pieces(id, visible, by, true)
        })
    };
    let held = Arc::clone(&bench.held);
    bench.until("large images", |library| {
        library.set_compared(Some(ids[0]), &others, &others);
        ids.iter().all(|&id| {
            library.image(id, LARGE, Look::Edited);
            library.is_developed(id, LARGE)
        })
    });
    held.hold_helpers(true);
    bench.until("two helpers", |library| {
        see(library, 1, CORNER);
        held.hanging() == 2
    });
    let kept = held.closely.lock().unwrap().clone();
    assert!(kept.contains(&(0, None)), "{kept:?}");
    held.hold_helpers(false);
    bench.until("all four", |library| {
        see(library, 1, CORNER)
            .iter()
            .all(|close| close.is_complete)
    });
    assert_eq!(held.alive(), 4);
    let parts = held.parts.lock().unwrap().clone();
    let first: std::collections::HashSet<_> = parts[..4].iter().map(|(one, _)| *one).collect();
    assert_eq!(first.len(), 4, "{parts:?}");

    // New edits of one: the others stay as they are.
    let old = bench.library.states[&ids[2]].image_revision;
    fs::write(bench.folder.path().join("c.xmp"), sidecar("-1.00")).unwrap();
    bench.library.refocused();
    bench.until("new edits", |library| {
        let all = see(library, 1, CORNER);
        for at in [0, 1, 3] {
            assert!(all[at].is_complete);
        }
        all[2].is_complete && library.states[&ids[2]].image_revision > old
    });
}

/// Zooming back and forth over the border between the levels.
#[test]
fn no_piece_is_of_the_wrong_level() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    complete(&mut bench, id, ALL);
    for round in 0..40_u32 {
        let by = 1 + round % 2;
        for _ in 0..5 {
            look_at(&mut bench.library, id);
            let close = bench.library.pieces(id, ALL, by, true);
            let size = (1200 / by, 800 / by);
            for piece in &close.pieces {
                assert_eq!((piece.key.by, piece.size), (by, size));
            }
            bench.library.poll();
            thread::sleep(Duration::from_millis(1));
        }
    }
    bench.until("half of the pixels", |library| {
        look_at(library, id);
        library.pieces(id, ALL, 2, true).is_complete
    });
    complete(&mut bench, id, ALL);
    // And then there is an end.
    bench.until("end", |library| {
        look(library, id, ALL);
        !library.tools.queue.is_busy()
    });
}

#[test]
fn a_photo_moved_away_while_its_helper_works_leaves_nothing() {
    for while_unpacking in [true, false] {
        let mut bench = opened(&["a", "b"]);
        let (id, other) = (bench.id("a"), bench.id("b"));
        hang(&mut bench, id, while_unpacking);
        let to = tempfile::tempdir().unwrap();
        let order = Order::Transfer {
            to: to.path().to_owned(),
            how: How::Move,
        };
        bench.start(id, order);
        bench.until("one photo less", |library| {
            library.photos().len() == 1 && library.take_outcome().is_some()
        });
        let held = Arc::clone(&bench.held);
        let_go(&held);
        bench.until("its helper to end", |_| held.alive() == 0);
        assert!(to.path().join("a.cr3").exists());
        let images = bench.library.tools.images();
        assert!(
            Area::of((1200, 800), ALL, 0)
                .keys(
                    id,
                    &Wish {
                        revision: 1,
                        by: 1,
                        visible: ALL
                    }
                )
                .all(|key| !images.has_piece(&key))
        );
        drop(images);
        complete(&mut bench, other, ALL);
    }
}

#[test]
fn a_photo_renamed_while_a_part_is_read_keeps_its_pieces() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    hang(&mut bench, id, false);
    bench.start(id, Order::Rename(vec![(id, "b".to_owned())]));
    bench.until("new name", |library| {
        let primary = &library.photos()[0].primary;
        primary.file_stem().unwrap() == "b"
    });
    let_go(&bench.held);
    assert_eq!(complete(&mut bench, id, ALL).pieces.len(), 6);
    assert_eq!(bench.library.photos()[0].problem, None);
}

impl Bench {
    /// No helper keeps it, none of it is held, and nothing is counted for it.
    #[track_caller]
    fn is_rid_of(&mut self, id: PhotoId) {
        assert!(self.library.tools.closeups.get(id).is_none());
        self.holds_nothing_of(id);
        // What was asked for counts for two frames.
        for _ in 0..3 {
            self.library.set_priority(None, &[], &[]);
        }
        self.until("the end of the helper", |library| {
            library.set_priority(None, &[], &[]);
            library.tools.images().held() == 0
        });
        let images = self.library.tools.images();
        for by in [1, 2] {
            for revision in 0..=self.library.last_revision {
                let wish = Wish {
                    revision,
                    by,
                    visible: ALL,
                };
                assert_eq!(images.size_of_pieces(id, &wish), None);
            }
        }
    }

    /// How often a photo was unpacked.
    fn unpacked(&self) -> usize {
        let asked = self.held.closely.lock().unwrap();
        asked.iter().filter(|(_, by)| by.is_none()).count()
    }

    /// Refreshes the folder while this photo is zoomed in.
    #[track_caller]
    fn refresh_zoomed(&mut self, id: PhotoId) -> usize {
        assert!(self.library.read_again());
        let mut found = None;
        self.until("the end of the refresh", |library| {
            look(library, id, ALL);
            found = library.take_found();
            found.is_some()
        });
        found.unwrap().changed
    }
}

#[test]
fn a_refresh_makes_the_view_anew_only_for_what_has_changed() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    complete(&mut bench, id, ALL);
    bench.refresh_zoomed(id);
    let first = complete(&mut bench, id, ALL).pieces[0].key.revision;
    assert_eq!(bench.refresh_zoomed(id), 0);
    let same = complete(&mut bench, id, ALL).pieces[0].key.revision;
    assert_eq!((same, bench.unpacked()), (first, 1));

    // Other edits are other pieces of the same unpacked photo.
    fs::write(bench.path("a.xmp"), sidecar("+1.50")).unwrap();
    bench.refresh_zoomed(id);
    bench.until("new edits", |library| {
        look(library, id, ALL);
        library.states[&id].image_revision > first
    });
    let edited = complete(&mut bench, id, ALL).pieces[0].key.revision;
    assert!(edited > first);
    assert_eq!(bench.unpacked(), 1);

    // Another file is unpacked itself.
    fs::write(bench.path("a.cr3"), "another photo").unwrap();
    bench.refresh_zoomed(id);
    bench.until("another photo", |library| {
        look(library, id, ALL);
        library.states[&id].image_revision > edited
    });
    assert!(complete(&mut bench, id, ALL).pieces[0].key.revision > edited);
    assert_eq!(bench.unpacked(), 2);
    assert!(bench.held.ended.lock().unwrap().contains(&0));
}

#[test]
fn a_photo_trashed_while_it_is_zoomed_in_leaves_nothing() {
    let mut bench = opened(&["a", "b"]);
    let id = bench.id("a");
    complete(&mut bench, id, ALL);
    bench.start(id, Order::Trash);
    bench.until("one photo less", |library| {
        library.photos().len() == 1 && library.take_outcome().is_some()
    });
    bench.is_rid_of(id);
}

/// The JPEG has no pieces. With its RAW it has, until that goes.
#[test]
fn a_raw_that_joins_its_jpeg_has_pieces_until_it_goes() {
    let mut bench = opened(&["b"]);
    fs::write(bench.path("a.jpg"), "a").unwrap();
    fs::write(bench.path("a.xmp"), sidecar("+0.50")).unwrap();
    bench.library.refocused();
    bench.until("two photos", |library| library.photos().len() == 2);
    let id = bench.id("a");
    bench.until("the JPEG", |library| look_at(library, id).is_some());
    assert!(!bench.library.has_pieces(id, Look::Edited));

    fs::write(bench.path("a.cr3"), "a").unwrap();
    assert!(bench.library.read_again());
    bench.until("one photo of both", |library| {
        library.photos().len() == 2 && library.photos()[0].paired.len() == 1
    });
    assert_eq!(bench.id("a"), id);
    complete(&mut bench, id, ALL);

    fs::remove_file(bench.path("a.cr3")).unwrap();
    assert!(bench.library.read_again());
    bench.until("the JPEG alone", |library| {
        library.photos().len() == 2 && library.photos()[0].paired.is_empty()
    });
    assert_ne!(bench.id("a"), id);
    bench.is_rid_of(id);
}

/// Nobody may look at it again, so its helper would keep the old file for a while.
#[test]
fn the_helper_of_a_photo_that_was_left_ends_when_its_file_changes() {
    let mut bench = opened(&["a", "b"]);
    let (id, other) = (bench.id("a"), bench.id("b"));
    complete(&mut bench, id, ALL);
    look_at(&mut bench.library, other);
    let before = bench.library.states[&id].file_revision;
    fs::write(bench.path("a.cr3"), "another photo").unwrap();
    assert!(bench.library.tools.closeups.get(id).is_some());
    assert!(bench.library.read_again());
    let mut is_kept = true;
    bench.until("another file", |library| {
        is_kept = library.tools.closeups.get(id).is_some();
        library.states[&id].file_revision > before
    });
    assert!(!is_kept);
}

/// The sidecar that asks for it, or not.
fn aligning(asks: bool) -> String {
    let value = u8::from(asks);
    let with = format!("crs:AutoLateralCA=\"{value}\" crs:HasSettings");
    sidecar("+0.50").replace("crs:HasSettings", &with)
}

/// The large image has measured what the lens shifts, and its pieces are without the
/// same. With other settings, all of it is made anew.
#[test]
fn pieces_have_the_same_colors_as_the_large_image_under_them() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    let held = Arc::clone(&bench.held);
    let none = ColorShift::default();
    complete(&mut bench, id, ALL);
    let mut before = bench.library.states[&id].image_revision;
    for (asks, expected) in [(true, SHIFT), (false, none), (true, SHIFT)] {
        let used = std::mem::take(&mut *held.shifts.lock().unwrap());
        assert!(!used.is_empty());
        assert!(
            used.iter()
                .all(|shift| (*shift == none) != (expected == none)),
            "{used:?}"
        );
        fs::write(bench.folder.path().join("a.xmp"), aligning(asks)).unwrap();
        bench.library.refocused();
        bench.until("new pieces", |library| {
            let close = look(library, id, ALL);
            let images = library.tools.images();
            let facts = images.facts((id, LARGE, Look::Developed));
            if library.states[&id].image_revision > before && close.is_next {
                let shift = facts.expect("no large image").shift;
                assert_eq!(shift, asks.then_some(SHIFT));
                return close.is_complete;
            }
            false
        });
        let now = bench.library.states[&id].image_revision;
        let close = look(&mut bench.library, id, ALL);
        assert!(close.pieces.iter().all(|piece| piece.key.revision == now));
        before = now;
    }
    assert!(held.shifts.lock().unwrap().contains(&SHIFT));
    assert_eq!(
        held.shifts_measured.load(Ordering::SeqCst),
        0,
        "it was known"
    );
}

/// Then it is measured once more, and never left out.
#[test]
fn the_shift_is_measured_if_the_large_image_lacks_it() {
    let mut bench = opened(&["a"]);
    let id = bench.id("a");
    fs::write(bench.folder.path().join("a.xmp"), aligning(true)).unwrap();
    bench.library.refocused();
    let key = (id, LARGE, Look::Developed);
    bench.until("the large image", |library| {
        look_at(library, id);
        let images = library.tools.images();
        images.facts(key).is_some_and(|facts| facts.shift.is_some())
    });
    bench.library.change_images(|images| {
        let revision = images.revision(key).unwrap();
        let facts = Facts {
            shift: None,
            ..images.facts(key).unwrap().clone()
        };
        let (image, _) = images.get(key).unwrap();
        images.insert(key, image, facts, revision);
    });
    complete(&mut bench, id, ALL);
    let held = &bench.held;
    assert_eq!(held.shifts_measured.load(Ordering::SeqCst), 1);
    assert!(
        held.shifts
            .lock()
            .unwrap()
            .iter()
            .all(|shift| *shift == SHIFT)
    );
}
