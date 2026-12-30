//! Photoshop files: the flattened image that Photoshop stores after the layers.

use crate::ImageError;
use crate::PixelBuf;
use crate::color::{self, Converter, Finisher, Rows, Source};
use std::fs::File;
use std::os::unix::fs::FileExt;

/// An open file. Its pixels are read only when decoded.
pub(crate) struct PsdFile {
    pub width: u32,
    pub height: u32,
    pub icc: Option<Vec<u8>>,
    /// A TIFF structure, as in other EXIF blocks.
    pub exif: Option<Vec<u8>>,
    pub xmp: Option<Vec<u8>>,
    channels: u16,
    depth: u16,
    mode: u16,
    /// PSB, the variant for very large images.
    is_large: bool,
    file: File,
    image_at: u64,
}

const GRAY: u16 = 1;
const RGB: u16 = 3;
const CMYK: u16 = 4;
/// Profiles, EXIF and XMP are far smaller.
const MAX_RESOURCES: u64 = 256 << 20;

/// Where the rows of the wanted channels are, one channel after another.
struct Layout {
    channels: usize,
    row_len: usize,
    is_packed: bool,
    /// The start of each row, and the end of the last.
    offsets: Vec<u64>,
}

fn cut_short() -> ImageError {
    ImageError::Corrupt("the Photoshop file ends too early".into())
}

fn read_at(file: &File, at: u64, len: usize) -> Result<Vec<u8>, ImageError> {
    // Checked first, so that a damaged length reserves nothing.
    if at.saturating_add(len as u64) > file.metadata()?.len() {
        return Err(cut_short());
    }
    let mut bytes = vec![0; len];
    file.read_exact_at(&mut bytes, at)?;
    Ok(bytes)
}

fn number(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |n, &b| n << 8 | u64::from(b))
}

impl PsdFile {
    pub(crate) fn open(file: File) -> Result<Self, ImageError> {
        let header = read_at(&file, 0, 26)?;
        let is_large = number(&header[4..6]) == 2;
        let block = |at: u64, length_bytes: usize| -> Result<(u64, u64), ImageError> {
            let len = number(&read_at(&file, at, length_bytes)?);
            Ok((at + length_bytes as u64, len))
        };
        let after = |(at, len): (u64, u64)| at.checked_add(len).ok_or_else(cut_short);
        let color_table = block(26, 4)?;
        let resources = block(after(color_table)?, 4)?;
        let mut psd = Self {
            channels: number(&header[12..14]) as u16,
            height: number(&header[14..18]) as u32,
            width: number(&header[18..22]) as u32,
            depth: number(&header[22..24]) as u16,
            mode: number(&header[24..26]) as u16,
            is_large,
            icc: None,
            exif: None,
            xmp: None,
            image_at: 0,
            file,
        };
        // Damage after this point leaves the size known, for the metadata.
        let _ = psd.read_resources(resources);
        let layers_at = after(resources)?;
        let length_bytes = if is_large { 8 } else { 4 };
        if let Ok(len) = read_at(&psd.file, layers_at, length_bytes) {
            psd.image_at = after((layers_at + length_bytes as u64, number(&len)))?;
        }
        Ok(psd)
    }

    fn read_resources(&mut self, (at, len): (u64, u64)) -> Option<()> {
        if len > MAX_RESOURCES {
            return None;
        }
        let bytes = read_at(&self.file, at, len as usize).ok()?;
        let mut rest = bytes.as_slice();
        let mut take = |len: usize| -> Option<&[u8]> {
            let (taken, after) = rest.split_at_checked(len)?;
            rest = after;
            Some(taken)
        };
        loop {
            take(4)?;
            let id = number(take(2)?);
            // The name and the data are both padded to an even length.
            let name_len = take(1)?[0];
            take(usize::from(name_len) | 1)?;
            let len = number(take(4)?) as usize;
            let data = take(len)?;
            match id {
                1039 => self.icc = Some(data.to_vec()),
                1058 => self.exif = Some(data.to_vec()),
                1060 => self.xmp = Some(data.to_vec()),
                _ => {}
            }
            take(len % 2)?;
        }
    }

    fn layout(&self) -> Result<Layout, ImageError> {
        let unsupported = |what: String| Err(ImageError::Unsupported(what));
        let channels = match self.mode {
            GRAY => 1,
            RGB => 3,
            CMYK => 4,
            mode => return unsupported(format!("Photoshop color mode {mode}")),
        };
        if !matches!(self.depth, 8 | 16) || usize::from(self.channels) < channels {
            let depth = self.depth;
            return unsupported(format!("Photoshop file with {depth} bits per channel"));
        }
        if self.image_at == 0 {
            return Err(cut_short());
        }
        let row_len = self.width as usize * usize::from(self.depth / 8);
        let rows = self.height as usize * channels;
        let compression = number(&read_at(&self.file, self.image_at, 2)?);
        let start = self.image_at + 2;
        let mut offsets = Vec::new();
        match compression {
            0 => offsets.extend((0..=rows as u64).map(|row| start + row * row_len as u64)),
            1 => {
                // One length for each row of every channel, all before the rows.
                let size = if self.is_large { 4 } else { 2 };
                let all = usize::from(self.channels) * self.height as usize * size;
                let table = read_at(&self.file, start, all)?;
                let mut at = start + all as u64;
                offsets.push(at);
                for len in table.chunks_exact(size).take(rows) {
                    at += number(len);
                    offsets.push(at);
                }
            }
            other => return unsupported(format!("Photoshop compression {other}")),
        }
        Ok(Layout {
            channels,
            row_len,
            is_packed: compression == 1,
            offsets,
        })
    }

    /// The flattened image in Display P3, `by` times smaller. Reads a few rows
    /// at a time, so it needs little more memory than the result.
    pub(crate) fn decode(&self, by: u32) -> Result<PixelBuf, ImageError> {
        let layout = self.layout()?;
        let source = self.icc.clone().map_or(Source::Srgb, Source::Icc);
        let converter = Converter::new(&source);
        let mut finisher = Finisher::new(&converter, by);
        let (width, height) = (self.width.div_ceil(by), self.height.div_ceil(by));
        let mut rgb = vec![0; width as usize * height as usize * 3];
        let strip = color::strip_rows(by);
        let out_strip = (strip / by) as usize * width as usize * 3;
        for (top, out) in (0..self.height)
            .step_by(strip as usize)
            .zip(rgb.chunks_mut(out_strip))
        {
            let count = strip.min(self.height - top);
            let data = self.rows(&layout, top as usize, count as usize)?;
            let rows = Rows {
                data: &data,
                stride: self.width as usize * 3,
                channels: 3,
                width: self.width,
                height: count,
            };
            finisher.finish(&rows, out);
        }
        Ok(PixelBuf { width, height, rgb })
    }

    fn rows(&self, layout: &Layout, top: usize, count: usize) -> Result<Vec<u16>, ImageError> {
        let area = self.width as usize * count;
        let mut planes = Vec::with_capacity(area * layout.channels);
        let mut unpacked = Vec::new();
        for channel in 0..layout.channels {
            let first = channel * self.height as usize + top;
            let offsets = &layout.offsets[first..=first + count];
            let len = offsets[count] - offsets[0];
            let bytes = read_at(&self.file, offsets[0], len as usize)?;
            for row in offsets.windows(2) {
                let [from, to] = [row[0], row[1]].map(|at| (at - offsets[0]) as usize);
                let mut row = &bytes[from..to];
                if layout.is_packed {
                    unpack(row, layout.row_len, &mut unpacked)?;
                    row = &unpacked;
                }
                if self.depth == 8 {
                    planes.extend(row.iter().map(|&b| u16::from(b) * 257));
                } else {
                    let pairs = row.as_chunks::<2>().0;
                    planes.extend(pairs.iter().map(|&pair| u16::from_be_bytes(pair)));
                }
            }
        }
        let value = |channel: usize, i: usize| planes[channel * area + i];
        let mut rgb = Vec::with_capacity(area * 3);
        for i in 0..area {
            rgb.extend([0, 1, 2].map(|c| match self.mode {
                GRAY => value(0, i),
                RGB => value(c, i),
                // Stored inverted: 65535 is no ink.
                _ => (u32::from(value(c, i)) * u32::from(value(3, i)) / 65535) as u16,
            }));
        }
        Ok(rgb)
    }
}

/// Undoes PackBits compression of one row.
fn unpack(packed: &[u8], row_len: usize, out: &mut Vec<u8>) -> Result<(), ImageError> {
    out.clear();
    let mut rest = packed;
    let mut take = |len: usize| -> Result<&[u8], ImageError> {
        let (taken, after) = rest.split_at_checked(len).ok_or_else(cut_short)?;
        rest = after;
        Ok(taken)
    };
    while out.len() < row_len {
        match take(1)?[0] as i8 {
            -128 => {}
            n @ 0.. => out.extend(take(n as usize + 1)?),
            n => {
                let value = take(1)?[0];
                out.extend(std::iter::repeat_n(
                    value,
                    1 + usize::from(n.unsigned_abs()),
                ));
            }
        }
    }
    out.truncate(row_len);
    Ok(())
}
