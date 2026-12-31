//! RAW files made up for tests.

/// A DNG with even gray or whatever `level` says, and a JPEG of
/// `preview_size` inside.
pub fn dng(
    (width, height): (u32, u32),
    level: impl Fn(u32, u32) -> u16,
    preview: &[u8],
    preview_size: (u32, u32),
) -> Vec<u8> {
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
    let first = directory(
        &mut out,
        &[
            (254, long, words(&[0])),
            (256, long, words(&[width])),
            (257, long, words(&[height])),
            (258, short, halves(&[16])),
            (259, short, halves(&[1])),
            (262, short, halves(&[32803])),
            (271, text, b"Foo Cameras\0".to_vec()),
            (272, text, b"X-1\0".to_vec()),
            (273, long, words(&[SENSOR_AT])),
            (274, short, halves(&[1])),
            (277, short, halves(&[1])),
            (278, long, words(&[height])),
            (279, long, words(&[width * height * 2])),
            (330, long, words(&[inside])),
            (33421, short, halves(&[2, 2])),
            (33422, byte, vec![0, 1, 1, 2]),
            (50706, byte, vec![1, 4, 0, 0]),
            (50708, text, b"Foo X-1\0".to_vec()),
            (50717, long, words(&[65535])),
            (50718, ratio, words(&[1, 1, 1, 1])),
        ],
    );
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
fn directory(out: &mut Vec<u8>, entries: &[(u16, u16, Vec<u8>)]) -> u32 {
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
