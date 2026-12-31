//! Where the camera focused, from the notes that camera makers add to EXIF.
//! What they mean is known for Canon EOS and Fujifilm cameras only.

use crate::FocusArea;
use crate::block::{self, Block, Part};
use crate::decode::Kind;
use std::path::Path;

const MAX_AREAS: usize = 2000;

const PROGRAM: u32 = 305;
const EXIF: u32 = 34665;
const WIDTH: u32 = 40962;
const HEIGHT: u32 = 40963;
const MAKER_NOTE: u32 = 37500;

/// The areas in focus. Empty if the file does not record them, or not in a way
/// that is known to be right. `size` is that of the unrotated photo.
///
/// Programs keep the maker's notes when they crop or turn a JPEG, although the
/// places in them are wrong from then on. RAW files stay as they are.
pub(crate) fn areas(
    path: &Path,
    kind: Option<&Kind>,
    camera: &str,
    size: (u32, u32),
    is_raw: bool,
) -> Vec<FocusArea> {
    let maker = if starts_with(camera, "Canon EOS") {
        canon
    } else if starts_with(camera, "Fujifilm") {
        fujifilm
    } else {
        return Vec::new();
    };
    block::find(path, kind, Part::Notes)
        .and_then(|notes| maker(&notes))
        .filter(|found| have_same_shape(found.measured_on, size))
        .filter(|found| is_raw || (found.is_untouched && found.recorded == size))
        .map(|found| found.areas)
        .unwrap_or_default()
}

fn starts_with(text: &str, start: &str) -> bool {
    text.get(..start.len())
        .is_some_and(|found| found.eq_ignore_ascii_case(start))
}

/// Another shape means that the image was turned or cropped after the camera
/// wrote the notes, so that the place would be wrong.
fn have_same_shape(a: (u32, u32), b: (u32, u32)) -> bool {
    let shape = |(w, h): (u32, u32)| f64::from(w) / f64::from(h);
    (0.98..1.02).contains(&(shape(a) / shape(b)))
}

struct Found {
    areas: Vec<FocusArea>,
    /// The size of the image that they are measured on.
    measured_on: (u32, u32),
    /// The size of the image as the camera saved it.
    recorded: (u32, u32),
    /// No other program has left its name.
    is_untouched: bool,
}

/// `AFInfo2`: a list of numbers that begins with its own length in bytes. The
/// areas are relative to the center of the image, and up is positive.
fn canon(block: &Block) -> Option<Found> {
    const AF_INFO_2: u32 = 0x26;
    let notes = if block.is_notes_only {
        block.directory
    } else {
        let exif = block.place(&block.find(block.directory, EXIF)?);
        block.place(&block.find(exif, MAKER_NOTE)?)
    };
    let info = block.shorts(&block.find(notes, AF_INFO_2)?)?;
    let &[
        length,
        _,
        count,
        valid,
        saved_width,
        saved_height,
        width,
        height,
        ref lists @ ..,
    ] = info.as_slice()
    else {
        return None;
    };
    if usize::from(length) != info.len() * 2 || width == 0 || height == 0 {
        return None;
    }
    let count = usize::from(count);
    let list = |index: usize| lists.get(index * count..(index + 1) * count);
    let (widths, heights) = (list(0)?, list(1)?);
    let (across, up) = (list(2)?, list(3)?);
    let in_focus = lists.get(4 * count..4 * count + count.div_ceil(16))?;

    let part = |number: u16, of: u16| f32::from(number.cast_signed()) / f32::from(of);
    let areas = (0..count.min(valid.into()))
        .filter(|i| in_focus[i / 16] >> (i % 16) & 1 == 1)
        .map(|i| FocusArea {
            x: 0.5 + part(across[i], width),
            y: 0.5 - part(up[i], height),
            width: part(widths[i], width).clamp(0.0, 1.0),
            height: part(heights[i], height).clamp(0.0, 1.0),
        })
        .filter(|area| (0.0..=1.0).contains(&area.x) && (0.0..=1.0).contains(&area.y))
        .take(MAX_AREAS)
        .collect();
    Some(Found {
        areas,
        measured_on: (width.into(), height.into()),
        recorded: (saved_width.into(), saved_height.into()),
        // These cameras leave the name out.
        is_untouched: block.is_notes_only || block.find(block.directory, PROGRAM).is_none(),
    })
}

/// `FocusPixel`: a pixel of the camera's own JPEG, whose size the EXIF gives.
/// In a RAW file that is the JPEG inside it, which is smaller than the photo.
/// It counts only if the camera focused by itself and had no doubts.
fn fujifilm(block: &Block) -> Option<Found> {
    const FOCUS_MODE: u32 = 0x1021;
    const FOCUS_PIXEL: u32 = 0x1023;
    const FOCUS_WARNING: u32 = 0x1301;
    let exif = block.place(&block.find(block.directory, EXIF)?);
    let size = |tag| block.single(&block.find(exif, tag)?);
    let (width, height) = (size(WIDTH)?, size(HEIGHT)?);
    // A block of its own: places count from its start, and its byte order does
    // not depend on that of the rest.
    let base = block.place(&block.find(exif, MAKER_NOTE)?);
    let header = block.bytes(base, 12)?;
    let directory = header.strip_prefix(b"FUJIFILM")?;
    let notes = block.little_endian_part(base, directory)?;
    let setting = |tag| notes.single(&notes.find(notes.directory, tag)?);
    let is_auto = setting(FOCUS_MODE) == Some(0);
    if !is_auto || setting(FOCUS_WARNING).is_some_and(|warning| warning != 0) {
        return None;
    }
    let pixel = notes.shorts(&notes.find(notes.directory, FOCUS_PIXEL)?)?;
    let &[x, y] = pixel.as_slice() else {
        return None;
    };
    let (x, y) = (u32::from(x), u32::from(y));
    // Zeros stand for no focus.
    if (x, y) == (0, 0) || x >= width || y >= height {
        return None;
    }
    let part = |pixel: u32, of: u32| ((f64::from(pixel) + 0.5) / f64::from(of)) as f32;
    let area = FocusArea {
        x: part(x, width),
        y: part(y, height),
        width: 0.0,
        height: 0.0,
    };
    let program = block.find(block.directory, PROGRAM);
    let program = program.and_then(|entry| block.value(&entry));
    Some(Found {
        areas: vec![area],
        measured_on: (width, height),
        recorded: (width, height),
        is_untouched: program.is_some_and(|name| name.starts_with(b"Digital Camera")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const EOS: &str = "Canon EOS R5m2";
    const GFX: &str = "Fujifilm GFX100S II";
    const SIZE: (u32, u32) = (8000, 6000);

    fn number(value: usize, len: usize, big: bool) -> Vec<u8> {
        let bytes = (value as u32).to_be_bytes();
        let mut bytes = bytes[4 - len..].to_vec();
        if !big {
            bytes.reverse();
        }
        bytes
    }

    fn shorts(values: &[i32], big: bool) -> Vec<u8> {
        let numbers = values.iter().map(|&v| number(v as u16 as usize, 2, big));
        numbers.flatten().collect()
    }

    /// A directory that will stand at `at`, followed by its values.
    fn directory(entries: &[(u32, u32, Vec<u8>)], at: usize, big: bool) -> Vec<u8> {
        let mut out = number(entries.len(), 2, big);
        let mut far: Vec<u8> = Vec::new();
        let far_at = at + 2 + entries.len() * 12 + 4;
        for (tag, kind, value) in entries {
            let size = [0, 1, 1, 2, 4, 8, 1, 1][*kind as usize];
            out.extend(number(*tag as usize, 2, big));
            out.extend(number(*kind as usize, 2, big));
            out.extend(number(value.len() / size, 4, big));
            if value.len() > 4 {
                out.extend(number(far_at + far.len(), 4, big));
                far.extend(value);
            } else {
                let mut value = value.clone();
                value.resize(4, 0);
                out.extend(value);
            }
        }
        out.extend([0; 4]);
        out.extend(far);
        out
    }

    fn header(big: bool) -> Vec<u8> {
        let mark = if big {
            b"MM\0*\0\0\0\x08"
        } else {
            b"II*\0\x08\0\0\0"
        };
        mark.to_vec()
    }

    /// EXIF whose notes are made by `notes` for the place they will have.
    fn exif(big: bool, notes: impl Fn(usize) -> Vec<u8>) -> Vec<u8> {
        exif_by("Digital Camera X", big, notes)
    }

    /// The same with the name of the program that wrote it, if any.
    fn exif_by(program: &str, big: bool, notes: impl Fn(usize) -> Vec<u8>) -> Vec<u8> {
        let mut program = program.as_bytes().to_vec();
        program.resize(program.len().next_multiple_of(2), 0);
        let has_program = !program.is_empty();
        let far = if program.len() > 4 { program.len() } else { 0 };
        let exif_at = 8 + 2 + 12 * (1 + usize::from(has_program)) + 4 + far;
        let notes_at = exif_at + 2 + 3 * 12 + 4;
        let inner = [
            (MAKER_NOTE, 7, notes(notes_at)),
            (WIDTH, 3, shorts(&[4000], big)),
            (HEIGHT, 4, number(3000, 4, big)),
        ];
        let mut first = vec![(EXIF, 4, number(exif_at, 4, big))];
        if has_program {
            first.insert(0, (0x131, 2, program));
        }
        [
            header(big),
            directory(&first, 8, big),
            directory(&inner, exif_at, big),
        ]
        .concat()
    }

    /// `AFInfo2` for areas given as width, height, across, up, and whether in
    /// focus. The last `unused` of them do not count.
    fn af_info(areas: &[(i32, i32, i32, i32, bool)], unused: usize) -> Vec<i32> {
        let count = areas.len();
        let mut info = vec![0, 9, count as i32, (count - unused) as i32];
        info.extend([8000, 6000, 8000, 6000]);
        info.extend(areas.iter().map(|a| a.0));
        info.extend(areas.iter().map(|a| a.1));
        info.extend(areas.iter().map(|a| a.2));
        info.extend(areas.iter().map(|a| a.3));
        for group in areas.chunks(16) {
            let bits = group.iter().rev().fold(0, |n, a| n << 1 | i32::from(a.4));
            info.push(bits);
        }
        info.extend([0; 5]);
        info[0] = info.len() as i32 * 2;
        info
    }

    fn canon_notes(info: &[i32], at: usize, big: bool) -> Vec<u8> {
        let entries = [(1, 3, shorts(&[7], big)), (0x26, 3, shorts(info, big))];
        directory(&entries, at, big)
    }

    fn fuji_notes(x: i32, y: i32) -> Vec<u8> {
        fuji_notes_with(x, y, Some(0), Some(0))
    }

    fn fuji_notes_with(x: i32, y: i32, mode: Option<i32>, warning: Option<i32>) -> Vec<u8> {
        let mut entries = vec![(0x1000, 2, b"FINE \0\0\0".to_vec())];
        entries.extend(mode.map(|mode| (0x1021, 3, shorts(&[mode], false))));
        entries.push((0x1023, 3, shorts(&[x, y], false)));
        entries.extend(warning.map(|warning| (0x1301, 3, shorts(&[warning], false))));
        let directory = directory(&entries, 12, false);
        [&b"FUJIFILM\x0C\0\0\0"[..], &directory].concat()
    }

    fn jpeg(exif: &[u8]) -> Vec<u8> {
        let segment = |marker: u8, body: &[u8]| {
            let len = (body.len() as u16 + 2).to_be_bytes();
            [&[0xFF, marker], &len[..], body].concat()
        };
        [
            b"\xFF\xD8".to_vec(),
            segment(0xE0, b"JFIF\0"),
            segment(0xE1, b"http://ns.adobe.com/xap/1.0/\0<x/>"),
            segment(0xE1, &[b"Exif\0\0", exif].concat()),
            segment(0xDA, &[0; 6]),
        ]
        .concat()
    }

    fn raf(jpeg: &[u8]) -> Vec<u8> {
        let mut out = b"FUJIFILMCCD-RAW 0201".to_vec();
        out.resize(84, 0);
        out.extend(148u32.to_be_bytes());
        out.extend((jpeg.len() as u32).to_be_bytes());
        out.resize(148, 0);
        out.extend(jpeg);
        out
    }

    fn cr3(notes: &[u8]) -> Vec<u8> {
        let boxed = |name: &[u8; 4], content: &[u8]| {
            let len = (content.len() as u32 + 8).to_be_bytes();
            [&len[..], name, content].concat()
        };
        let id = b"\x85\xc0\xb6\x87\x82\x0f\x11\xe0\x81\x11\xf4\xce\x46\x2b\x6a\x48";
        let canon = [boxed(b"CMT1", b"II*\0\x4D\0\0\0"), boxed(b"CMT3", notes)].concat();
        let movie = [
            boxed(b"uuid", &[7; 20]),
            boxed(b"uuid", &[&id[..], &canon].concat()),
        ];
        // A box with a 64-bit length comes before.
        let long = b"\0\0\0\x01free\0\0\0\0\0\0\0\x14abcd";
        let start = boxed(b"ftyp", b"crx \0\0\0\x01");
        [&start[..], long, &boxed(b"moov", &movie.concat())].concat()
    }

    /// In a RAW file.
    fn found(bytes: &[u8], camera: &str, size: (u32, u32)) -> Vec<FocusArea> {
        found_in(bytes, camera, size, true)
    }

    fn found_in(bytes: &[u8], camera: &str, size: (u32, u32), is_raw: bool) -> Vec<FocusArea> {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(bytes).unwrap();
        areas(file.path(), None, camera, size, is_raw)
    }

    fn area(x: f32, y: f32, width: f32, height: f32) -> FocusArea {
        FocusArea {
            x,
            y,
            width,
            height,
        }
    }

    /// Right and above the center; not in focus; at the center.
    fn three() -> Vec<i32> {
        af_info(
            &[
                (800, 600, 2000, 1500, true),
                (800, 600, 100, 100, false),
                (400, 300, 0, 0, true),
            ],
            0,
        )
    }

    fn three_found() -> [FocusArea; 2] {
        [area(0.75, 0.25, 0.1, 0.1), area(0.5, 0.5, 0.05, 0.05)]
    }

    #[test]
    fn canon_areas_in_focus_count_from_the_center_and_upwards() {
        for big in [false, true] {
            let exif = exif(big, |at| canon_notes(&three(), at, big));
            assert_eq!(found(&jpeg(&exif), EOS, SIZE), three_found(), "{big}");
            // CR2 files are built like TIFF.
            assert_eq!(found(&exif, EOS, SIZE), three_found(), "{big}");
            let notes = [header(big), canon_notes(&three(), 8, big)].concat();
            assert_eq!(found(&cr3(&notes), EOS, SIZE), three_found(), "{big}");
        }
    }

    #[test]
    fn the_two_blocks_of_a_cr3_file_are_told_apart() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&cr3(&header(false))).unwrap();
        let open = |part| block::find(file.path(), None, part).unwrap();
        let (main, notes) = (open(Part::Main), open(Part::Notes));
        assert_eq!((main.directory, main.is_notes_only), (0x4D, false));
        assert_eq!((notes.directory, notes.is_notes_only), (8, true));
    }

    #[test]
    fn canon_areas_that_say_nothing_are_left_out() {
        let read = |info: &[i32]| {
            found(
                &jpeg(&exif(false, |at| canon_notes(info, at, false))),
                EOS,
                SIZE,
            )
        };
        // None in focus, or only beyond those that are valid.
        assert_eq!(read(&af_info(&[(9, 9, 1, 1, false)], 0)), []);
        assert_eq!(
            read(&af_info(&[(9, 9, 1, 1, false), (9, 9, 1, 1, true)], 1)),
            []
        );
        // Outside the image.
        assert_eq!(read(&af_info(&[(9, 9, 4001, 0, true)], 0)), []);
        // The 17th is in a second group of 16.
        let mut many = vec![(80, 60, 0, 0, false); 20];
        many[16] = (80, 60, -4000, -3000, true);
        assert_eq!(read(&af_info(&many, 0)), [area(0.0, 1.0, 0.01, 0.01)]);
        // Lengths that do not agree, and no size to measure by.
        for (place, value) in [(0, 40), (2, 4), (2, 30000), (6, 0), (7, 0)] {
            let mut info = three();
            info[place] = value;
            assert_eq!(read(&info), [], "{place}: {value}");
        }
    }

    #[test]
    fn fujifilm_gives_a_pixel_of_the_cameras_jpeg() {
        let pixel = |x, y| exif(false, |_| fuji_notes(x, y));
        let expected = [area(1000.5 / 4000.0, 750.5 / 3000.0, 0.0, 0.0)];
        let exif = pixel(1000, 750);
        assert_eq!(found(&jpeg(&exif), GFX, SIZE), expected);
        assert_eq!(found(&raf(&jpeg(&exif)), GFX, SIZE), expected);
        for (x, y) in [(0, 0), (4000, 5), (5, 3000)] {
            assert_eq!(found(&jpeg(&pixel(x, y)), GFX, SIZE), [], "{x}, {y}");
        }
    }

    #[test]
    fn what_is_not_known_to_be_right_is_not_recorded() {
        let canon = jpeg(&exif(false, |at| canon_notes(&three(), at, false)));
        let fuji = jpeg(&exif(false, |_| fuji_notes(5, 5)));
        // Up may be down in compact cameras.
        for camera in ["Canon PowerShot G7 X", "Nikon Z 9", "", "é"] {
            assert_eq!(found(&canon, camera, SIZE), []);
            assert_eq!(found(&fuji, camera, SIZE), []);
        }
        // Turned or cropped by a program afterwards, or of unknown size.
        for size in [(6000, 8000), (6000, 6000), (0, 0)] {
            assert_eq!(found(&canon, EOS, size), [], "{size:?}");
            assert_eq!(found(&fuji, GFX, size), [], "{size:?}");
        }
        assert_eq!(found(&canon, EOS, (800, 601)), three_found());
        assert_eq!(found(b"nothing", EOS, SIZE), []);
        assert_eq!(areas(Path::new("/nowhere"), None, EOS, SIZE, true), []);
    }

    #[test]
    fn an_image_that_a_program_has_changed_is_not_recorded() {
        let canon = |program: &str| {
            jpeg(&exif_by(program, false, |at| {
                canon_notes(&three(), at, false)
            }))
        };
        let fuji = |program: &str| jpeg(&exif_by(program, false, |_| fuji_notes(5, 5)));
        let camera = "Digital Camera X";
        assert_eq!(found_in(&canon(""), EOS, SIZE, false), three_found());
        assert_eq!(found_in(&fuji(camera), GFX, (4000, 3000), false).len(), 1);
        // Cropped or made smaller in the same proportions.
        for (width, height) in [(4000, 3000), (7999, 6000), (2000, 1500)] {
            assert_eq!(found_in(&canon(""), EOS, (width, height), false), []);
            // The size inside a RAW file is another matter.
            assert_eq!(found(&canon(""), EOS, (width, height)), three_found());
        }
        for size in [(2000, 1500), (8000, 6000)] {
            assert_eq!(found_in(&fuji(camera), GFX, size, false), []);
        }
        // Turned by 180 degrees, the size is the same: the program's name is
        // the only trace.
        for program in ["GIMP 2.10", "15.1"] {
            assert_eq!(found_in(&canon(program), EOS, SIZE, false), []);
            assert_eq!(found_in(&fuji(program), GFX, (4000, 3000), false), []);
        }
        // Fujifilm cameras always give theirs, so somebody took it out.
        assert_eq!(found_in(&fuji(""), GFX, (4000, 3000), false), []);
    }

    #[test]
    fn fujifilm_must_have_focused_by_itself_and_with_success() {
        let read = |mode, warning| {
            let exif = exif(false, |_| fuji_notes_with(5, 5, mode, warning));
            found(&jpeg(&exif), GFX, SIZE).len()
        };
        assert_eq!(read(Some(0), Some(0)), 1);
        assert_eq!(read(Some(0), None), 1);
        assert_eq!(read(Some(1), Some(0)), 0, "manual");
        assert_eq!(read(Some(65535), Some(0)), 0, "movie");
        assert_eq!(read(None, Some(0)), 0, "unknown");
        assert_eq!(read(Some(0), Some(1)), 0, "out of focus");
    }

    #[test]
    fn damaged_files_give_nothing_or_places_inside_the_photo() {
        let canon = exif(false, |at| canon_notes(&three(), at, false));
        let notes = [header(true), canon_notes(&three(), 8, true)].concat();
        let files = [
            (jpeg(&canon), EOS),
            (canon, EOS),
            (cr3(&notes), EOS),
            (raf(&jpeg(&exif(false, |_| fuji_notes(9, 9)))), GFX),
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        for (bytes, camera) in files {
            let check = |bytes: &[u8]| {
                std::fs::write(&path, bytes).unwrap();
                let found = areas(&path, None, camera, SIZE, true);
                for area in &found {
                    let numbers = [area.x, area.y, area.width, area.height];
                    assert!(numbers.iter().all(|v| (0.0..=1.0).contains(v)), "{area:?}");
                }
                found.len()
            };
            assert!(check(&bytes) > 0);
            for len in 0..bytes.len() {
                check(&bytes[..len]);
            }
            for at in 0..bytes.len() {
                for value in [0, 1, 0x7F, 0xFF] {
                    let mut bytes = bytes.clone();
                    bytes[at] = value;
                    check(&bytes);
                    // Two bytes make lengths and places huge.
                    let next = (at + 1).min(bytes.len() - 1);
                    bytes[next] = value;
                    check(&bytes);
                }
            }
        }
    }
}
