//! What the brightness of an image says about its exposure. Meant for a worker:
//! every pixel is looked at.

use culler_image::PixelBuf;
use rayon::prelude::*;

/// Pixels that one thread looks at in one go.
const CHUNK: usize = 1 << 16;

/// Whether a pixel has lost all detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Clip {
    #[default]
    None,
    /// Pure white: 254 or more in all three channels. Cameras often end there,
    /// and compression moves a level.
    Highlight,
    /// Pure black: 0 in all three channels.
    Shadow,
}

/// One [`Clip`] for each pixel of an image, row by row.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClipMask {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<Clip>,
}

/// Finds the pure white and pure black pixels of an image. Edits move both, so
/// this is for the picture before them.
pub fn clip_mask(image: &PixelBuf) -> ClipMask {
    let pixels = image.rgb.as_chunks::<3>().0;
    ClipMask {
        width: image.width,
        height: image.height,
        pixels: pixels
            .par_iter()
            .with_min_len(CHUNK)
            .map(|pixel| match pixel {
                [254..=255, 254..=255, 254..=255] => Clip::Highlight,
                [0, 0, 0] => Clip::Shadow,
                _ => Clip::None,
            })
            .collect(),
    }
}

/// How many pixels have each level, from 0 to 255, in each channel. Every
/// channel adds up to the number of pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Histogram {
    pub red: [u32; 256],
    pub green: [u32; 256],
    pub blue: [u32; 256],
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            red: [0; 256],
            green: [0; 256],
            blue: [0; 256],
        }
    }
}

impl Histogram {
    fn add(mut self, other: &Self) -> Self {
        for (to, from) in [
            (&mut self.red, &other.red),
            (&mut self.green, &other.green),
            (&mut self.blue, &other.blue),
        ] {
            for (to, from) in to.iter_mut().zip(from) {
                *to += from;
            }
        }
        self
    }
}

/// Counts the levels of an image as it is displayed.
pub fn histogram(image: &PixelBuf) -> Histogram {
    let pixels = image.rgb.as_chunks::<3>().0;
    pixels
        .par_chunks(CHUNK)
        .map(|pixels| {
            let mut counts = Histogram::default();
            for &[red, green, blue] in pixels {
                counts.red[usize::from(red)] += 1;
                counts.green[usize::from(green)] += 1;
                counts.blue[usize::from(blue)] += 1;
            }
            counts
        })
        .reduce(Histogram::default, |sum, part| sum.add(&part))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, pixels: &[[u8; 3]]) -> PixelBuf {
        PixelBuf {
            width,
            height: pixels.len() as u32 / width,
            rgb: pixels.as_flattened().to_vec(),
        }
    }

    #[test]
    fn only_the_extremes_in_all_channels_are_marked() {
        let mask = clip_mask(&image(
            2,
            &[
                [255, 255, 255],
                [0, 0, 0],
                [255, 255, 253],
                [0, 1, 0],
                [255, 0, 0],
                [254, 255, 254],
            ],
        ));
        assert_eq!((mask.width, mask.height), (2, 3));
        let mut expected = [Clip::None; 6];
        expected[0] = Clip::Highlight;
        expected[1] = Clip::Shadow;
        expected[5] = Clip::Highlight;
        assert_eq!(mask.pixels, expected);
        assert_eq!(clip_mask(&PixelBuf::default()), ClipMask::default());
    }

    #[test]
    fn every_channel_counts_every_pixel() {
        // More than one thread's share, and not a whole number of them.
        let count = CHUNK * 2 + 77;
        let pixels: Vec<[u8; 3]> = (0..count)
            .map(|n| [(n % 256) as u8, 9, if n < 10 { 255 } else { 0 }])
            .collect();
        let counts = histogram(&image(1, &pixels));
        for channel in [&counts.red, &counts.green, &counts.blue] {
            assert_eq!(channel.iter().sum::<u32>(), count as u32);
        }
        assert_eq!(counts.red[76], 513);
        assert_eq!(counts.red[77], 512);
        assert_eq!(counts.green[9], count as u32);
        assert_eq!((counts.blue[255], counts.blue[0]), (10, count as u32 - 10));
        assert_eq!(histogram(&PixelBuf::default()), Histogram::default());
    }
}
