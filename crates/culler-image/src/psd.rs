//! Photoshop files: the flattened image that Photoshop stores after the layers.

use crate::ImageError;
use crate::decode::check_size;

pub(crate) struct Psd<'a> {
    pub width: u32,
    pub height: u32,
    pub icc: Option<&'a [u8]>,
    /// A TIFF structure, as in other EXIF blocks.
    pub exif: Option<&'a [u8]>,
    pub xmp: Option<&'a [u8]>,
    channels: usize,
    depth: u16,
    mode: u16,
    /// PSB, the variant for very large images.
    is_large: bool,
    image: &'a [u8],
}

const GRAY: u16 = 1;
const RGB: u16 = 3;
const CMYK: u16 = 4;

/// Reads big-endian values from the front of a slice.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], ImageError> {
        let (taken, rest) = self.0.split_at_checked(len).ok_or_else(cut_short)?;
        self.0 = rest;
        Ok(taken)
    }

    fn number(&mut self, bytes: usize) -> Result<u64, ImageError> {
        let bytes = self.take(bytes)?;
        Ok(bytes.iter().fold(0, |n, &b| n << 8 | u64::from(b)))
    }

    fn u16(&mut self) -> Result<u16, ImageError> {
        Ok(self.number(2)? as u16)
    }

    fn u32(&mut self) -> Result<u32, ImageError> {
        Ok(self.number(4)? as u32)
    }

    /// A block that starts with its length.
    fn block(&mut self, length_bytes: usize) -> Result<&'a [u8], ImageError> {
        let len = self.number(length_bytes)?;
        self.take(usize::try_from(len).map_err(|_| cut_short())?)
    }
}

fn cut_short() -> ImageError {
    ImageError::Corrupt("the Photoshop file ends too early".into())
}

impl<'a> Psd<'a> {
    pub(crate) fn parse(bytes: &'a [u8]) -> Result<Self, ImageError> {
        let mut r = Reader(bytes);
        r.take(4)?;
        let is_large = r.u16()? == 2;
        r.take(6)?;
        let channels = r.u16()?.into();
        let (height, width) = (r.u32()?, r.u32()?);
        check_size(width, height)?;
        let (depth, mode) = (r.u16()?, r.u16()?);
        r.block(4)?; // color table
        let resources = r.block(4)?;
        r.block(if is_large { 8 } else { 4 })?; // layers
        let mut psd = Self {
            width,
            height,
            icc: None,
            exif: None,
            xmp: None,
            channels,
            depth,
            mode,
            is_large,
            image: r.0,
        };
        // Damaged resources do not make the image unusable.
        let _ = psd.read_resources(resources);
        Ok(psd)
    }

    fn read_resources(&mut self, resources: &'a [u8]) -> Result<(), ImageError> {
        let mut r = Reader(resources);
        while !r.0.is_empty() {
            r.take(4)?;
            let id = r.u16()?;
            // The name and the data are both padded to an even length.
            let name_len = r.number(1)? as usize;
            r.take(name_len | 1)?;
            let data = r.block(4)?;
            r.take((data.len() % 2).min(r.0.len()))?;
            match id {
                1039 => self.icc = Some(data),
                1058 => self.exif = Some(data),
                1060 => self.xmp = Some(data),
                _ => {}
            }
        }
        Ok(())
    }

    /// The flattened image as 16-bit RGB.
    pub(crate) fn rgb(&self) -> Result<Vec<u16>, ImageError> {
        let wanted = match self.mode {
            GRAY => 1,
            RGB => 3,
            CMYK => 4,
            mode => {
                let text = format!("Photoshop color mode {mode}");
                return Err(ImageError::Unsupported(text));
            }
        };
        if !matches!(self.depth, 8 | 16) || self.channels < wanted {
            let text = format!("Photoshop file with {} bits per channel", self.depth);
            return Err(ImageError::Unsupported(text));
        }
        let (width, height) = (self.width as usize, self.height as usize);
        let row_len = width * usize::from(self.depth / 8);
        let mut r = Reader(self.image);
        let is_packed = match r.u16()? {
            0 => false,
            1 => true,
            other => {
                let text = format!("Photoshop compression {other}");
                return Err(ImageError::Unsupported(text));
            }
        };
        let mut row_lens = Vec::new();
        if is_packed {
            // One length for each row of every channel, all before the rows.
            let size = if self.is_large { 4 } else { 2 };
            let table = r.take(self.channels * height * size)?;
            let mut table = Reader(table);
            for _ in 0..wanted * height {
                row_lens.push(table.number(size)? as usize);
            }
        } else if self.image.len() < row_len.saturating_mul(height).saturating_mul(wanted) {
            return Err(cut_short());
        }

        let mut channels = vec![0u16; width * height * wanted];
        let mut unpacked = Vec::new();
        for (row, out) in channels.chunks_exact_mut(width.max(1)).enumerate() {
            let bytes = if is_packed {
                unpack(r.take(row_lens[row])?, row_len, &mut unpacked)?;
                &unpacked
            } else {
                r.take(row_len)?
            };
            if self.depth == 8 {
                for (out, &byte) in out.iter_mut().zip(bytes) {
                    *out = u16::from(byte) * 257;
                }
            } else {
                for (out, pair) in out.iter_mut().zip(bytes.as_chunks::<2>().0.iter()) {
                    *out = u16::from_be_bytes([pair[0], pair[1]]);
                }
            }
        }

        let area = width * height;
        let mut rgb = vec![0; area * 3];
        for (i, out) in rgb.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            for (c, out) in out.iter_mut().enumerate() {
                *out = match self.mode {
                    GRAY => channels[i],
                    RGB => channels[i + c * area],
                    // Stored inverted: 65535 is no ink.
                    _ => {
                        let ink = u32::from(channels[i + c * area]);
                        let black = u32::from(channels[i + 3 * area]);
                        (ink * black / 65535) as u16
                    }
                };
            }
        }
        Ok(rgb)
    }
}

/// Undoes PackBits compression of one row.
fn unpack(packed: &[u8], row_len: usize, out: &mut Vec<u8>) -> Result<(), ImageError> {
    out.clear();
    let mut r = Reader(packed);
    while out.len() < row_len {
        match r.number(1)? as u8 as i8 {
            -128 => {}
            n @ 0.. => out.extend(r.take(n as usize + 1)?),
            n => {
                let value = r.take(1)?[0];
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
