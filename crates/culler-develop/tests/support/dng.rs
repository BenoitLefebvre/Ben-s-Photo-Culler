//! Writes made-up photos as RAW files.

use culler_image::{Sensor, SensorBuf};

/// A RAW file that has one color of each pixel, red first.
pub fn dng_of(pixels: &SensorBuf, about: &Sensor) -> Vec<u8> {
    let (width, height) = (pixels.width, pixels.height);
    let words =
        |values: &[u32]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let halves =
        |values: &[u16]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let ratios = |values: &[f32]| -> Vec<u8> {
        let values = values.iter().map(|v| (v * 10_000.0).round() as i32);
        values
            .flat_map(|v| [v.to_le_bytes(), 10_000_i32.to_le_bytes()])
            .flatten()
            .collect()
    };
    const AT: u32 = 4096;
    let neutral = about.multipliers.map(|m| 1.0 / m);
    let entries: Vec<(u16, u16, Vec<u8>)> = vec![
        (254, 4, words(&[0])),
        (256, 4, words(&[width])),
        (257, 4, words(&[height])),
        (258, 3, halves(&[16])),
        (259, 3, halves(&[1])),
        (262, 3, halves(&[32803])),
        (271, 2, b"Foo Cameras\0".to_vec()),
        (272, 2, b"X-1\0".to_vec()),
        (273, 4, words(&[AT])),
        (274, 3, halves(&[1])),
        (277, 3, halves(&[1])),
        (278, 4, words(&[height])),
        (279, 4, words(&[width * height * 2])),
        (33421, 3, halves(&[2, 2])),
        (33422, 1, vec![0, 1, 1, 2]),
        (50706, 1, vec![1, 4, 0, 0]),
        (50708, 2, b"Foo Cameras X-1\0".to_vec()),
        (50714, 4, words(&[2000])),
        (50717, 4, words(&[62000])),
        (50721, 10, ratios(about.cam_xyz.as_flattened())),
        (50728, 5, ratios(&neutral)),
        (50778, 3, halves(&[21])),
    ];
    let mut out = b"II*\0\x08\0\0\0".to_vec();
    out.extend((entries.len() as u16).to_le_bytes());
    let mut values = Vec::new();
    let values_at = 8 + 2 + entries.len() * 12 + 4;
    for (tag, kind, bytes) in &entries {
        let size = [0, 1, 1, 2, 4, 8, 0, 0, 0, 0, 8][usize::from(*kind)];
        out.extend(tag.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(((bytes.len() / size) as u32).to_le_bytes());
        let mut value = bytes.clone();
        if value.len() > 4 {
            value = words(&[(values_at + values.len()) as u32]);
            values.extend(bytes);
            values.resize(values.len().next_multiple_of(2), 0);
        }
        value.resize(4, 0);
        out.extend(value);
    }
    out.extend([0; 4]);
    out.extend(values);
    assert!(out.len() <= AT as usize);
    out.resize(AT as usize, 0);
    let pixels = pixels.rgb.as_chunks::<3>().0;
    out.extend(pixels.iter().enumerate().flat_map(|(i, pixel)| {
        let (x, y) = (i % width as usize, i / width as usize);
        pixel[(x & 1) + (y & 1)].to_le_bytes()
    }));
    out
}
