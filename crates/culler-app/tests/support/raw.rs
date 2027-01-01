//! RAW files made up for tests.
#![allow(dead_code)]

/// A DNG with even gray or whatever `level` says, and a JPEG of
/// `preview_size` inside.
pub fn dng(
    size: (u32, u32),
    level: impl Fn(u32, u32) -> u16,
    preview: &[u8],
    preview_size: (u32, u32),
) -> Vec<u8> {
    file(
        ["Foo Cameras", "X-1"],
        &[],
        size,
        level,
        preview,
        preview_size,
    )
}

/// The same from a camera of this make and model, with the colors of its sensor.
pub fn dng_from(
    camera: [&str; 2],
    size: (u32, u32),
    level: impl Fn(u32, u32) -> u16,
    preview: &[u8],
    preview_size: (u32, u32),
) -> Vec<u8> {
    let ratios = |values: &[u32]| -> Vec<u8> {
        let values = values.iter().flat_map(|&value| [value, 6]);
        values.flat_map(u32::to_le_bytes).collect()
    };
    let colors = [
        (50721, 5, ratios(&[6, 0, 0, 0, 6, 0, 0, 0, 6])),
        (50728, 5, ratios(&[3, 6, 4])),
        (50778, 3, 21_u16.to_le_bytes().to_vec()),
    ];
    file(camera, &colors, size, level, preview, preview_size)
}

/// The same, but it does not say what its colors mean.
pub fn dng_without_colors(
    camera: [&str; 2],
    size: (u32, u32),
    level: impl Fn(u32, u32) -> u16,
    preview: &[u8],
    preview_size: (u32, u32),
) -> Vec<u8> {
    file(camera, &[], size, level, preview, preview_size)
}

/// Adds to one of these files, of a Canon EOS, that it focused in the middle.
pub fn with_focus(mut file: Vec<u8>, (width, height): (u32, u32)) -> Vec<u8> {
    let number = |file: &[u8], at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
    let (width, height) = (width as u16, height as u16);
    // See `focus.rs` of the decoder.
    let info = [
        26,
        9,
        1,
        1,
        width,
        height,
        width,
        height,
        width / 5,
        height / 5,
        0,
        0,
        1,
    ];
    let halves = |values: &[u16]| {
        values
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>()
    };
    let notes = directory(&mut file, &[(0x26, 3, halves(&info))]);
    // The notes are read from where they begin to the end of the file.
    let length = file.len() as u32 - notes;
    let exif = file.len() as u32;
    file.extend(1_u16.to_le_bytes());
    file.extend(halves(&[37500, 7]));
    file.extend([length.to_le_bytes(), notes.to_le_bytes(), [0; 4]].concat());
    // A copy of the first list, with one more entry in its place.
    let first = number(&file, 4) as usize;
    let count = usize::from(u16::from_le_bytes([file[first], file[first + 1]]));
    let mut entries: Vec<[u8; 12]> = (file[first + 2..][..count * 12].as_chunks().0).to_vec();
    let mut entry = [0; 12];
    entry[..2].copy_from_slice(&34665_u16.to_le_bytes());
    entry[2..4].copy_from_slice(&4_u16.to_le_bytes());
    entry[4..8].copy_from_slice(&1_u32.to_le_bytes());
    entry[8..].copy_from_slice(&exif.to_le_bytes());
    entries.push(entry);
    entries.sort_by_key(|entry| u16::from_le_bytes([entry[0], entry[1]]));
    let at = file.len() as u32;
    file.extend((count as u16 + 1).to_le_bytes());
    file.extend(entries.concat());
    file.extend([0; 4]);
    file[4..8].copy_from_slice(&at.to_le_bytes());
    file
}

type Entry = (u16, u16, Vec<u8>);

fn file(
    [make, model]: [&str; 2],
    colors: &[Entry],
    (width, height): (u32, u32),
    level: impl Fn(u32, u32) -> u16,
    preview: &[u8],
    preview_size: (u32, u32),
) -> Vec<u8> {
    let named = |name: &str| [name.as_bytes(), b"\0"].concat();
    const SENSOR_AT: u32 = 1 << 19;
    let mut out = b"II*\0\0\0\0\0".to_vec();
    let jpeg_at = data(&mut out, preview);
    let (short, long, text, byte, ratio) = (3, 4, 2, 1, 5);
    let words =
        |values: &[u32]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let halves =
        |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let inside = directory(
        &mut out,
        &[
            (254, long, words(&[1])),
            (256, long, words(&[preview_size.0])),
            (257, long, words(&[preview_size.1])),
            (258, short, halves(&[8, 8, 8])),
            (259, short, halves(&[7])),
            (262, short, halves(&[6])),
            (273, long, words(&[jpeg_at])),
            (277, short, halves(&[3])),
            (278, long, words(&[preview_size.1])),
            (279, long, words(&[preview.len() as u32])),
        ],
    );
    let mut entries = vec![
        (254, long, words(&[0])),
        (256, long, words(&[width])),
        (257, long, words(&[height])),
        (258, short, halves(&[16])),
        (259, short, halves(&[1])),
        (262, short, halves(&[32803])),
        (271, text, named(make)),
        (272, text, named(model)),
        (273, long, words(&[SENSOR_AT])),
        (274, short, halves(&[1])),
        (277, short, halves(&[1])),
        (278, long, words(&[height])),
        (279, long, words(&[width * height * 2])),
        (330, long, words(&[inside])),
        (33421, short, halves(&[2, 2])),
        (33422, byte, vec![0, 1, 1, 2]),
        (50706, byte, vec![1, 4, 0, 0]),
        (50708, text, named(&format!("{make} {model}"))),
        (50717, long, words(&[65535])),
        (50718, ratio, words(&[1, 1, 1, 1])),
    ];
    entries.extend_from_slice(colors);
    let first = directory(&mut out, &entries);
    out[4..8].copy_from_slice(&first.to_le_bytes());
    assert!(out.len() <= SENSOR_AT as usize, "the preview is too large");
    out.resize(SENSOR_AT as usize, 0);
    for y in 0..height {
        out.extend((0..width).flat_map(|x| level(x, y).to_le_bytes()));
    }
    out
}

/// Adds data and gives its place.
fn data(out: &mut Vec<u8>, bytes: &[u8]) -> u32 {
    let at = out.len() as u32;
    out.extend(bytes);
    out.resize(out.len().next_multiple_of(2), 0);
    at
}

/// Adds a directory of tags, types and values, and gives its place.
fn directory(out: &mut Vec<u8>, entries: &[Entry]) -> u32 {
    let mut directory = (entries.len() as u16).to_le_bytes().to_vec();
    for (tag, kind, bytes) in entries {
        let size = [0, 1, 1, 2, 4, 8][usize::from(*kind)];
        let count = (bytes.len() / size) as u32;
        let mut value = bytes.clone();
        if value.len() > 4 {
            value = data(out, bytes).to_le_bytes().to_vec();
        }
        value.resize(4, 0);
        directory.extend(tag.to_le_bytes());
        directory.extend(kind.to_le_bytes());
        directory.extend(count.to_le_bytes());
        directory.extend(value);
    }
    directory.extend([0; 4]);
    data(out, &directory)
}
