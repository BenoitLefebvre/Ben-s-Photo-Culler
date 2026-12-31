//! Edited RAW photos, which are developed from the sensor data in the background.

#[path = "support/raw.rs"]
mod raw;
mod support;

use culler_app::files::Order;
use culler_core::files::OnClash;
use raw::dng_from;
use support::*;

const CANON: [&str; 2] = ["Canon", "Canon EOS R5 Mark II"];
const EXPOSURE: &str =
    r#"crs:ProcessVersion="15.4" crs:HasSettings="True" crs:Exposure2012="+0.50""#;
const DARKER: &str = r#"crs:ProcessVersion="15.4" crs:HasSettings="True" crs:Exposure2012="-1.00""#;
const LEFT_HALF: &str = r#"crs:ProcessVersion="15.4" crs:HasSettings="True" crs:HasCrop="True" crs:CropLeft="0" crs:CropTop="0" crs:CropRight="0.5" crs:CropBottom="1" crs:CropAngle="0""#;

const GRID: Size = Size::Grid;
const LARGE: Size = Size::Large;
const EDITED: Look = Look::Edited;

/// A RAW file whose camera made a red JPEG of gray sensor data, so that it is
/// clear what an image was made from.
fn raw_from(camera: [&str; 2], (width, height): (u32, u32)) -> Vec<u8> {
    let preview = jpeg(&RgbImage::from_pixel(width, height, Rgb(RED)), None);
    let level = |x, _| 6000 + (x * 6000 / width) as u16;
    dng_from(camera, (width, height), level, &preview, (width, height))
}

/// Also if it is dark. Developed, the gray is pink with the made-up colors.
fn is_reddish(image: &PixelBuf) -> bool {
    let [red, _, blue] = image.rgb[..3] else {
        return false;
    };
    red / 2 > blue
}

fn canon() -> Vec<u8> {
    raw_from(CANON, (900, 600))
}

fn edited_raw() -> Fixture {
    let fixture = Fixture::new();
    fixture.write("a.dng", canon());
    fixture.write("a.xmp", sidecar(EXPOSURE));
    fixture
}

fn ready(state: ImageState) -> Option<Arc<PixelBuf>> {
    match state {
        ImageState::Ready(image) => Some(image),
        ImageState::Failed(why) => panic!("no image: {why}"),
        _ => None,
    }
}

/// Everything that `image` gives, in turn, until the developed one is there.
fn shown_until_developed(app: &mut App, id: PhotoId, size: Size) -> Vec<Arc<PixelBuf>> {
    let mut all: Vec<Arc<PixelBuf>> = Vec::new();
    app.until("the developed image", |library| {
        library.set_priority(Some(id), &[], &[]);
        match ready(library.image(id, size, EDITED)) {
            Some(image) if !all.last().is_some_and(|last| Arc::ptr_eq(last, &image)) => {
                all.push(image);
            }
            Some(_) => {}
            None => assert!(all.is_empty(), "there was an image before"),
        }
        library.is_developed(id, size).then_some(())
    });
    all
}

/// Lets everything that is asked for in this state be done.
fn settle(app: &mut App, id: PhotoId, sizes: &[Size]) {
    let mut quiet = Instant::now();
    app.until("the end of the work", |library| {
        library.set_priority(Some(id), &[], &[]);
        for &size in sizes {
            library.image(id, size, EDITED);
        }
        if library.is_busy() {
            quiet = Instant::now();
        }
        (quiet.elapsed() > Duration::from_millis(300)).then_some(())
    });
}

#[test]
fn an_edited_raw_is_shown_at_once_and_then_developed() {
    let fixture = edited_raw();
    let mut app = fixture.open();
    let id = app.listed(1)[0];
    for size in [LARGE, GRID] {
        let shown = shown_until_developed(&mut app, id, size);
        let last = shown.last().unwrap();
        assert!(!is_red(last), "{size:?}: this is the camera's picture");
        if size == LARGE {
            assert_eq!(shown.len(), 2);
            assert!(is_red(&shown[0]));
            assert_eq!(shape(&shown[0]), shape(last), "it would jump");
        }
        // It stays.
        let again = ready(app.library.image(id, size, EDITED)).unwrap();
        assert!(Arc::ptr_eq(&again, last));
        assert!(app.library.current_image(id, size, EDITED).is_some());
    }
    let original = app.image(id, LARGE, Look::Original);
    assert!(is_red(&original));
    assert_eq!(app.photo(id).problem, None);
}

#[test]
fn only_edited_raws_of_known_cameras_are_developed() {
    let fixture = Fixture::new();
    fixture.write("camera.dng", raw_from(["Foo Cameras", "X-1"], (900, 600)));
    fixture.write("cropped.dng", canon());
    fixture.write("plain.dng", canon());
    fixture.photo("photo.jpg", RED);
    for (name, edits) in [
        ("camera.xmp", EXPOSURE),
        ("cropped.xmp", LEFT_HALF),
        ("photo.xmp", EXPOSURE),
    ] {
        fixture.write(name, sidecar(edits));
    }
    let mut app = fixture.open();
    let ids = app.loaded(4);
    for &id in &ids {
        for size in [GRID, LARGE] {
            app.until("the image", |library| {
                library.set_priority(Some(id), &[], &[]);
                assert!(!library.is_on_its_way(id, size, Look::Developed));
                ready(library.image(id, size, EDITED))
            });
            app.library.image(id, size, EDITED);
            assert!(!app.library.is_on_its_way(id, size, Look::Developed));
            assert!(!app.library.is_developed(id, size));
        }
    }
}

/// Its sensor data is cut off, but the camera's picture is there.
#[test]
fn a_raw_that_cannot_be_developed_stays_as_it_is_and_is_not_tried_again() {
    let recorder = Recorder::new();
    let fixture = Fixture::new();
    // The values are for the camera, but the file does not say enough.
    let preview = jpeg(&RgbImage::from_pixel(900, 600, Rgb(RED)), None);
    let bytes = raw::dng_without_colors(CANON, (900, 600), |_, _| 9000, &preview, (900, 600));
    fixture.write("a.dng", bytes);
    fixture.write("a.xmp", sidecar(EXPOSURE));
    let mut app = fixture.open_with(LibraryConfig {
        decoder: recorder.decoder(),
        ..fixture.config()
    });
    let id = app.listed(1)[0];
    settle(&mut app, id, &[LARGE, GRID]);
    let image = ready(app.library.image(id, LARGE, EDITED)).unwrap();
    assert!(is_red(&image));
    assert!(!app.library.is_developed(id, LARGE));
    assert_eq!(app.photo(id).problem, None);
    let asked = recorder.requests("a.dng");
    assert!(asked > 3, "it was never tried: {asked}");
    // Not for other edits either, but the quick image follows them.
    fixture.write("a.xmp", sidecar(DARKER));
    app.library.refocused();
    app.until("the new edits", |library| {
        library.set_priority(Some(id), &[], &[]);
        let now = ready(library.image(id, LARGE, EDITED))?;
        assert!(!library.is_on_its_way(id, LARGE, Look::Developed));
        (now != image).then_some(())
    });
    settle(&mut app, id, &[LARGE, GRID]);
    let quick = recorder.requests("a.dng") - asked;
    assert!(quick <= 2, "asked {quick} times for two quick images");

    // Another file is another matter.
    fixture.write("a.dng", canon());
    app.library.refocused();
    app.until("the developed image", |library| {
        library.set_priority(Some(id), &[], &[]);
        library.image(id, LARGE, EDITED);
        library.is_developed(id, LARGE).then_some(())
    });
}

/// A drive that was too slow may answer the next time, a damaged file does not.
#[test]
fn a_failed_reading_is_tried_once_more() {
    let recorder = Recorder::new();
    let fixture = Fixture::new();
    let mut bytes = canon();
    bytes.truncate((1 << 19) + 1000);
    fixture.write("a.dng", &bytes);
    fixture.write("a.xmp", sidecar(EXPOSURE));
    let mut app = fixture.open_with(LibraryConfig {
        decoder: recorder.decoder(),
        ..fixture.config()
    });
    let id = app.listed(1)[0];
    settle(&mut app, id, &[LARGE]);
    let mut asked = vec![recorder.requests("a.dng")];
    for _ in 0..2 {
        app.library.refocused();
        settle(&mut app, id, &[LARGE]);
        asked.push(recorder.requests("a.dng"));
    }
    assert!(asked[1] > asked[0] && asked[2] == asked[1], "{asked:?}");
    let image = ready(app.library.image(id, LARGE, EDITED)).unwrap();
    assert!(is_red(&image));
    assert_eq!(app.photo(id).problem, None);
}

#[test]
fn other_edits_keep_the_picture_until_the_new_one_is_there() {
    let fixture = edited_raw();
    let mut app = fixture.open();
    let id = app.listed(1)[0];
    let before = shown_until_developed(&mut app, id, LARGE).pop().unwrap();
    fixture.write("a.xmp", sidecar(DARKER));
    app.library.refocused();
    let shown = shown_until_developed_again(&mut app, id, &before);
    assert!(Arc::ptr_eq(&shown[0], &before));
    assert_eq!(shown.len(), 3, "the old one, a quick one, the new one");
    println!(
        "TMP {:?}",
        shown
            .iter()
            .map(|i| i.rgb[..3].to_vec())
            .collect::<Vec<_>>()
    );
    assert!(is_reddish(&shown[1]) && !is_reddish(&shown[2]));
    assert!(shown[2].rgb[0] < before.rgb[0]);
    assert_ne!(shown[1], shown[2]);
}

fn shown_until_developed_again(
    app: &mut App,
    id: PhotoId,
    before: &Arc<PixelBuf>,
) -> Vec<Arc<PixelBuf>> {
    let mut all = vec![Arc::clone(before)];
    app.until("the new image", |library| {
        library.set_priority(Some(id), &[], &[]);
        let image = ready(library.image(id, LARGE, EDITED)).expect("an empty frame");
        if !Arc::ptr_eq(all.last().unwrap(), &image) {
            all.push(image);
        }
        (all.len() > 1 && library.is_developed(id, LARGE)).then_some(())
    });
    all
}

/// Images are dropped from memory when there is no room for them, but are still
/// there in compressed form.
#[test]
fn coming_back_shows_the_developed_picture_at_once() {
    let fixture = edited_raw();
    fixture.write("b.dng", canon());
    let mut app = fixture.open_with(LibraryConfig {
        memory_limit: 1_700_000,
        ..fixture.config()
    });
    let ids = app.listed(2);
    shown_until_developed(&mut app, ids[0], LARGE);
    app.until("room to be needed", |library| {
        library.set_priority(Some(ids[1]), &[], &[]);
        library.image(ids[1], LARGE, EDITED);
        library.image(ids[1], GRID, EDITED);
        (!library.has_image(ids[0], LARGE, EDITED)).then_some(())
    });
    let shown = shown_until_developed(&mut app, ids[0], LARGE);
    assert_eq!(shown.len(), 1, "the quick one was shown again");
    assert!(!is_red(&shown[0]));
}

#[test]
fn a_photo_that_the_app_renames_keeps_its_developed_picture() {
    let recorder = Recorder::new();
    let fixture = edited_raw();
    let mut app = fixture.open_with(LibraryConfig {
        decoder: recorder.decoder(),
        journal: Some(fixture.config.path().join("journal")),
        ..fixture.config()
    });
    let id = app.listed(1)[0];
    let image = shown_until_developed(&mut app, id, LARGE).pop().unwrap();
    settle(&mut app, id, &[LARGE, GRID]);
    let order = Order::Rename(vec![(id, "b".to_owned())]);
    app.library
        .prepare_files(&[id], order, OnClash::Skip)
        .unwrap();
    let prepared = app.until("the plan", Library::take_prepared);
    app.library.run_files(prepared.plan);
    app.until("the new name", |library| {
        library.photos()[0].primary.ends_with("b.dng").then_some(())
    });
    assert!(app.library.is_developed(id, LARGE));
    let now = ready(app.library.image(id, LARGE, EDITED)).unwrap();
    assert!(Arc::ptr_eq(&now, &image));
    settle(&mut app, id, &[LARGE, GRID]);
    assert_eq!(recorder.requests("b.dng"), 0);
}

/// All thumbnails come first. Nobody has to look at the photos.
#[test]
fn the_thumbnails_of_a_folder_are_developed_in_the_background() {
    let fixture = Fixture::new();
    for name in ["a", "b", "c"] {
        fixture.write(&format!("{name}.dng"), canon());
        fixture.write(&format!("{name}.xmp"), sidecar(EXPOSURE));
    }
    let mut app = fixture.open();
    let ids = app.loaded(3);
    app.until("the end of the work", |library| {
        (!library.is_busy()).then_some(())
    });
    for id in ids {
        // The first thing to be seen is the developed one.
        let shown = shown_until_developed(&mut app, id, GRID);
        assert_eq!(shown.len(), 1);
        assert!(!is_red(&shown[0]));
    }
}

/// While the user waits for every pixel, seconds of developing would be in the
/// way.
#[test]
fn nothing_large_is_developed_while_every_pixel_is_awaited() {
    let fixture = edited_raw();
    fixture.write("b.dng", canon());
    fixture.write("b.xmp", sidecar(EXPOSURE));
    let mut app = fixture.open();
    let ids = app.listed(2);
    app.library.await_full(true);
    let look_at_both = |library: &mut Library| {
        library.set_priority(Some(ids[0]), &[], &[ids[1]]);
        for id in &ids {
            library.image(*id, LARGE, EDITED);
        }
    };
    let mut quiet = Instant::now();
    app.until("the end of the work", |library| {
        look_at_both(library);
        for &id in &ids {
            assert!(!library.is_on_its_way(id, LARGE, Look::Developed));
        }
        if library.is_busy() {
            quiet = Instant::now();
        }
        (quiet.elapsed() > Duration::from_millis(300)).then_some(())
    });
    assert!(ids.iter().all(|&id| !app.library.is_developed(id, LARGE)));
    assert!(app.library.await_full(false));
    let on_their_way = |library: &Library| {
        let ids = ids.iter();
        let is_so = |id: &&PhotoId| library.is_on_its_way(**id, LARGE, Look::Developed);
        ids.filter(is_so).count()
    };
    look_at_both(&mut app.library);
    assert_eq!(on_their_way(&app.library), 2);
    // One may have begun. The other is given up.
    app.library.await_full(true);
    assert!(on_their_way(&app.library) < 2);
    app.library.await_full(false);
    app.until("the developed images", |library| {
        look_at_both(library);
        ids.iter()
            .all(|&id| library.is_developed(id, LARGE))
            .then_some(())
    });
}
