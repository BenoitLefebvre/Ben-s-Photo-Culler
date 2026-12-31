//! Where the camera focused, from the notes that camera makers add to EXIF.
//! What they mean is known for Canon EOS and Fujifilm cameras only.

use crate::FocusArea;
use crate::decode::Kind;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::rc::Rc;

/// More than any camera writes. Damaged files can claim anything.
const MAX_ENTRIES: usize = 1000;
const MAX_VALUE: usize = 1 << 16;
const MAX_NOTES: u64 = 1 << 20;
const MAX_AREAS: usize = 2000;
const MAX_SEGMENTS: usize = 100;
const MAX_BOXES: usize = 100;

const EXIF: u32 = 34665;
const WIDTH: u32 = 40962;
const HEIGHT: u32 = 40963;
const MAKER_NOTE: u32 = 37500;

/// The areas in focus. Empty if the file does not record them, or not in a way
/// that is known to be right. `size` is that of the unrotated photo.
pub(crate) fn areas(
    path: &Path,
    kind: Option<&Kind>,
    camera: &str,
    size: (u32, u32),
) -> Vec<FocusArea> {
    let maker = if starts_with(camera, "Canon EOS") {
        canon
    } else if starts_with(camera, "Fujifilm") {
        fujifilm
    } else {
        return Vec::new();
    };
    find(path, kind)
        .and_then(|notes| maker(&notes))
        .filter(|(measured_on, _)| have_same_shape(*measured_on, size))
        .map(|(_, areas)| areas)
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

/// Reads bytes at a place, if there are that many.
type Read = Rc<dyn Fn(u64, usize) -> Option<Vec<u8>>>;

/// A block in the form of a TIFF file, or the notes inside one. Places are
/// counted from its start.
struct Block {
    read: Read,
    /// Where it starts.
    base: u64,
    is_big_endian: bool,
    /// The first directory.
    directory: u64,
    /// The block has nothing but the notes.
    is_notes_only: bool,
}

struct Entry {
    tag: u32,
    kind: u32,
    count: u32,
    value: [u8; 4],
}

impl Block {
    fn open(read: Read, is_notes_only: bool) -> Option<Self> {
        let start = read(0, 8)?;
        let is_big_endian = match &start[..4] {
            b"II*\0" => false,
            b"MM\0*" => true,
            _ => return None,
        };
        let mut block = Self {
            read,
            base: 0,
            is_big_endian,
            directory: 0,
            is_notes_only,
        };
        block.directory = block.number(&start[4..]).into();
        Some(block)
    }

    fn bytes(&self, at: u64, len: usize) -> Option<Vec<u8>> {
        (self.read)(self.base.checked_add(at)?, len)
    }

    fn number(&self, bytes: &[u8]) -> u32 {
        let add = |n: u32, &b: &u8| n << 8 | u32::from(b);
        if self.is_big_endian {
            bytes.iter().fold(0, add)
        } else {
            bytes.iter().rev().fold(0, add)
        }
    }

    fn find(&self, directory: u64, tag: u32) -> Option<Entry> {
        let count = self.number(&self.bytes(directory, 2)?) as usize;
        if count > MAX_ENTRIES {
            return None;
        }
        let bytes = self.bytes(directory + 2, count * 12)?;
        let mut entries = bytes.as_chunks::<12>().0.iter().map(|entry| Entry {
            tag: self.number(&entry[..2]),
            kind: self.number(&entry[2..4]),
            count: self.number(&entry[4..8]),
            value: *entry.last_chunk().expect("12 bytes"),
        });
        entries.find(|entry| entry.tag == tag)
    }

    /// The place that an entry points to.
    fn place(&self, entry: &Entry) -> u64 {
        self.number(&entry.value).into()
    }

    /// The 16-bit numbers of an entry.
    fn shorts(&self, entry: &Entry) -> Option<Vec<u16>> {
        let size = match entry.kind {
            1 | 7 => 1,
            3 => 2,
            _ => return None,
        };
        let len = usize::try_from(entry.count).ok()?.checked_mul(size)?;
        let bytes = match len {
            0..=4 => entry.value[..len].to_vec(),
            5..=MAX_VALUE => self.bytes(self.place(entry), len)?,
            _ => return None,
        };
        let pairs = bytes.as_chunks::<2>().0.iter();
        Some(pairs.map(|pair| self.number(pair) as u16).collect())
    }

    /// A single number of 16 or 32 bits.
    fn single(&self, entry: &Entry) -> Option<u32> {
        match (entry.kind, entry.count) {
            (3, 1) => Some(self.number(&entry.value[..2])),
            (4, 1) => Some(self.number(&entry.value)),
            _ => None,
        }
    }
}

/// The areas, and the size of the image that they were measured on.
type Found = ((u32, u32), Vec<FocusArea>);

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
    let &[length, _, count, valid, _, _, width, height, ref lists @ ..] = info.as_slice() else {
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
    Some(((width.into(), height.into()), areas))
}

/// `FocusPixel`: a pixel of the camera's own JPEG, whose size the EXIF gives.
/// In a RAW file that is the JPEG inside it, which is smaller than the photo.
fn fujifilm(block: &Block) -> Option<Found> {
    const FOCUS_PIXEL: u32 = 0x1023;
    let exif = block.place(&block.find(block.directory, EXIF)?);
    let size = |tag| block.single(&block.find(exif, tag)?);
    let (width, height) = (size(WIDTH)?, size(HEIGHT)?);
    // A block of its own: places count from its start, and its byte order does
    // not depend on that of the rest.
    let base = block.place(&block.find(exif, MAKER_NOTE)?);
    let header = block.bytes(base, 12)?;
    let mut notes = Block {
        read: Rc::clone(&block.read),
        base: block.base.checked_add(base)?,
        is_big_endian: false,
        directory: 0,
        is_notes_only: true,
    };
    notes.directory = notes.number(header.strip_prefix(b"FUJIFILM")?).into();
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
    Some(((width, height), vec![area]))
}

/// The block that holds the maker's notes.
fn find(path: &Path, kind: Option<&Kind>) -> Option<Block> {
    if let Some(Kind::Heif(heif)) = kind {
        return Block::open(in_memory(heif.exif()?), false);
    }
    let file = File::open(path).ok()?;
    let mut start = [0; 16];
    file.read_exact_at(&mut start, 0).ok()?;
    match &start {
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => {
            let read = move |at, len| read_at(&file, at, len);
            Block::open(Rc::new(read), false)
        }
        [0xFF, 0xD8, ..] => jpeg_exif(&file, 0),
        // Fujifilm RAW: the place of its JPEG.
        start if start.starts_with(b"FUJIFILMCCD-RAW") => {
            let place = read_at(&file, 84, 4)?.try_into().ok()?;
            jpeg_exif(&file, u32::from_be_bytes(place).into())
        }
        [
            _,
            _,
            _,
            _,
            b'f',
            b't',
            b'y',
            b'p',
            b'c',
            b'r',
            b'x',
            b' ',
            ..,
        ] => Block::open(in_memory(cr3_notes(&file)?), true),
        _ => None,
    }
}

fn read_at(file: &File, at: u64, len: usize) -> Option<Vec<u8>> {
    let mut bytes = vec![0; len];
    file.read_exact_at(&mut bytes, at).ok()?;
    Some(bytes)
}

fn in_memory(bytes: Vec<u8>) -> Read {
    Rc::new(move |at, len| {
        let at = usize::try_from(at).ok()?;
        bytes.get(at..at.checked_add(len)?).map(<[u8]>::to_vec)
    })
}

/// The EXIF of the JPEG that starts at `at`.
fn jpeg_exif(file: &File, at: u64) -> Option<Block> {
    let mut at = at + 2;
    for _ in 0..MAX_SEGMENTS {
        let &[0xFF, marker, high, low] = read_at(file, at, 4)?.as_slice() else {
            return None;
        };
        let len = usize::from(u16::from_be_bytes([high, low]));
        // The pixels follow.
        if marker == 0xDA || len < 2 {
            return None;
        }
        if marker == 0xE1 {
            let segment = read_at(file, at + 4, len - 2)?;
            if let Some(exif) = segment.strip_prefix(b"Exif\0\0") {
                return Block::open(in_memory(exif.to_vec()), false);
            }
        }
        at += 2 + len as u64;
    }
    None
}

/// The box of a Canon CR3 file with the maker's notes.
fn cr3_notes(file: &File) -> Option<Vec<u8>> {
    const CANON: [u8; 16] = [
        0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a,
        0x48,
    ];
    let end = file.metadata().ok()?.len();
    let movie = find_box(file, (0, end), b"moov", &[])?;
    let (at, end) = find_box(file, movie, b"uuid", &CANON)?;
    let (at, end) = find_box(file, (at, end), b"CMT3", &[])?;
    let len = Some(end - at).filter(|&len| len <= MAX_NOTES)?;
    read_at(file, at, len as usize)
}

/// Where the content of the first box of this kind starts and ends, of those
/// between two places. It must begin with `start`, which is left out.
fn find_box(
    file: &File,
    (mut at, end): (u64, u64),
    kind: &[u8; 4],
    start: &[u8],
) -> Option<(u64, u64)> {
    for _ in 0..MAX_BOXES {
        let header = read_at(file, at, 8)?;
        let (len, name) = header.split_first_chunk()?;
        let (header, len) = match u32::from_be_bytes(*len) {
            0 => (8, end.checked_sub(at)?),
            1 => {
                let len = read_at(file, at + 8, 8)?.try_into().ok()?;
                (16, u64::from_be_bytes(len))
            }
            len => (8, len.into()),
        };
        let next = at.checked_add(len).filter(|&next| next <= end)?;
        let content = at + header;
        if content > next {
            return None;
        }
        if name == kind {
            let after = content + start.len() as u64;
            if after <= next && read_at(file, content, start.len())? == start {
                return Some((after, next));
            }
        }
        at = next;
    }
    None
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
        let exif_at = 8 + 2 + 12 + 4;
        let notes_at = exif_at + 2 + 3 * 12 + 4;
        let inner = [
            (MAKER_NOTE, 7, notes(notes_at)),
            (WIDTH, 3, shorts(&[4000], big)),
            (HEIGHT, 4, number(3000, 4, big)),
        ];
        let first = [(EXIF, 4, number(exif_at, 4, big))];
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
        let entries = [
            (0x1000, 2, b"FINE \0\0\0".to_vec()),
            (0x1023, 3, shorts(&[x, y], false)),
        ];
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
        let canon = [boxed(b"CMT1", b"II*\0"), boxed(b"CMT3", notes)].concat();
        let movie = [
            boxed(b"uuid", &[7; 20]),
            boxed(b"uuid", &[&id[..], &canon].concat()),
        ];
        // A box with a 64-bit length comes before.
        let long = b"\0\0\0\x01free\0\0\0\0\0\0\0\x14abcd";
        let start = boxed(b"ftyp", b"crx \0\0\0\x01");
        [&start[..], long, &boxed(b"moov", &movie.concat())].concat()
    }

    fn found(bytes: &[u8], camera: &str, size: (u32, u32)) -> Vec<FocusArea> {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(bytes).unwrap();
        areas(file.path(), None, camera, size)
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
        assert_eq!(areas(Path::new("/nowhere"), None, EOS, SIZE), []);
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
                let found = areas(&path, None, camera, SIZE);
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
