//! What the photos' own metadata does to the list of photos.

mod support;

use culler_core::{Filter, Sort, visible};
use support::*;

/// EXIF with a capture time in one and the same second, and its fraction.
fn taken_at(fraction: [u8; 2]) -> Vec<u8> {
    let mut exif = b"II*\0\x08\0\0\0".to_vec();
    exif.extend(b"\x01\0\x69\x87\x04\0\x01\0\0\0\x1A\0\0\0\0\0\0\0");
    exif.extend(b"\x02\0\x03\x90\x02\0\x14\0\0\0\x38\0\0\0");
    exif.extend(b"\x91\x92\x02\0\x03\0\0\0");
    exif.extend([fraction[0], fraction[1], 0, 0]);
    exif.extend([0; 4]);
    exif.extend(b"2024:02:03 04:05:06\0");
    exif
}

#[test]
fn photos_of_one_second_are_sorted_by_its_fraction() {
    let fixture = Fixture::new();
    let image = RgbImage::from_pixel(60, 40, Rgb(RED));
    fixture.write("a.jpg", jpeg(&image, Some(taken_at(*b"70"))));
    fixture.write("b.jpg", jpeg(&image, Some(taken_at(*b"05"))));
    fixture.write("c.jpg", jpeg(&image, Some(taken_at(*b"38"))));
    let mut app = fixture.open();
    let ids = app.loaded(3);
    assert_eq!(app.photo(ids[1]).captured_nanos, Some(50_000_000));
    let photos = app.library.photos();
    let shown = visible(photos, &Filter::default(), Sort::default(), &HashMap::new());
    assert_eq!(shown, [ids[1], ids[2], ids[0]]);
}
