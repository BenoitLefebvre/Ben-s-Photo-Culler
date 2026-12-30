//! Color profiles and XMP inside PNG and WebP files. They are read here and not
//! by the image decoders, which would unpack them at any size.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Cursor, Read, Seek, SeekFrom};
use std::os::unix::fs::FileExt;

/// Far more than any real color profile or other embedded block. Larger ones
/// are ignored.
pub(crate) const MAX_BLOCK: usize = 16 << 20;
/// More than any real file has. Damaged ones can have millions.
const MAX_CHUNKS: usize = 10_000;

#[derive(Debug, Default)]
pub(crate) struct Embedded {
    pub icc: Option<Vec<u8>>,
    pub xmp: Option<Vec<u8>>,
}

/// Reads a block, unless it is too large or goes past the end of the file.
pub(crate) fn read_block(file: &File, at: u64, len: u64) -> Option<Vec<u8>> {
    let end = at.checked_add(len)?;
    if len > MAX_BLOCK as u64 || end > file.metadata().ok()?.len() {
        return None;
    }
    let mut bytes = vec![0; len as usize];
    file.read_exact_at(&mut bytes, at).ok()?;
    Some(bytes)
}

fn unpack(bytes: &[u8]) -> Option<Vec<u8>> {
    fdeflate::decompress_to_vec_bounded(bytes, MAX_BLOCK).ok()
}

/// Splits after the first zero, which ends a text.
fn after_text(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = bytes.iter().position(|&b| b == 0)?;
    Some((&bytes[..end], &bytes[end + 1..]))
}

/// A PNG file as it would be without its embedded blocks.
pub(crate) struct PlainPng {
    /// The chunks to keep from before the pixels.
    start: Cursor<Vec<u8>>,
    rest: BufReader<File>,
}

pub(crate) fn png(file: File) -> io::Result<(PlainPng, Embedded)> {
    /// The palette, the largest of those that the decoder needs, has less.
    const MAX_KEPT: u64 = 1 << 10;
    let mut start = vec![0; 8];
    file.read_exact_at(&mut start, 0)?;
    let mut found = Embedded::default();
    let mut at = 8;
    for _ in 0..MAX_CHUNKS {
        let mut header = [0; 8];
        if file.read_exact_at(&mut header, at).is_err() {
            break;
        }
        let ([a, b, c, d], kind) = (*header.first_chunk().expect("8 bytes"), &header[4..]);
        let len = u64::from(u32::from_be_bytes([a, b, c, d]));
        let data = || read_block(&file, at + 8, len);
        match kind {
            b"IDAT" => break,
            b"iCCP" => found.icc = data().and_then(|data| png_profile(&data)),
            b"iTXt" if found.xmp.is_none() => {
                found.xmp = data().and_then(|data| png_xmp(&data));
            }
            b"IHDR" | b"PLTE" | b"tRNS"
                if len <= MAX_KEPT && start.len() + MAX_KEPT as usize <= MAX_BLOCK =>
            {
                let whole = read_block(&file, at, len + 12);
                start.extend(whole.ok_or(io::ErrorKind::UnexpectedEof)?);
            }
            _ => {}
        }
        at += len + 12;
    }
    let mut rest = BufReader::new(file);
    rest.seek(SeekFrom::Start(at))?;
    let start = Cursor::new(start);
    Ok((PlainPng { start, rest }, found))
}

/// Name, zero, method, compressed profile.
fn png_profile(data: &[u8]) -> Option<Vec<u8>> {
    let (_, rest) = after_text(data)?;
    unpack(rest.strip_prefix(&[0])?)
}

/// Keyword, zero, compressed or not, method, language, zero, translated
/// keyword, zero, text.
fn png_xmp(data: &[u8]) -> Option<Vec<u8>> {
    let (b"XML:com.adobe.xmp", rest) = after_text(data)? else {
        return None;
    };
    let (flags, rest) = rest.split_at_checked(2)?;
    let (_, text) = after_text(after_text(rest)?.1)?;
    match flags[0] {
        0 => Some(text.to_vec()),
        _ => unpack(text),
    }
}

impl Read for PlainPng {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.start.read(buf)? {
            0 => self.rest.read(buf),
            len => Ok(len),
        }
    }
}

impl BufRead for PlainPng {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.start.position() < self.start.get_ref().len() as u64 {
            self.start.fill_buf()
        } else {
            self.rest.fill_buf()
        }
    }

    fn consume(&mut self, len: usize) {
        if self.start.position() < self.start.get_ref().len() as u64 {
            self.start.consume(len);
        } else {
            self.rest.consume(len);
        }
    }
}

/// The PNG decoder asks for this but never uses it.
impl Seek for PlainPng {
    fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

pub(crate) fn webp(file: &File) -> Embedded {
    let mut found = Embedded::default();
    let mut at = 12;
    for _ in 0..MAX_CHUNKS {
        let mut header = [0; 8];
        if file.read_exact_at(&mut header, at).is_err() {
            break;
        }
        let (kind, len) = header.split_at(4);
        let len = len.iter().rev().fold(0, |n, &b| n << 8 | u64::from(b));
        match kind {
            b"ICCP" => found.icc = read_block(file, at + 8, len),
            b"XMP " => found.xmp = read_block(file, at + 8, len),
            _ => {}
        }
        at += 8 + len.next_multiple_of(2);
    }
    found
}

/// The size of the first image in a GIF, which can differ from that of the
/// whole. `None` if there is none.
pub(crate) fn gif_frame(file: File) -> Option<(u32, u32)> {
    let mut file = BufReader::new(file);
    let mut header = [0; 13];
    file.read_exact(&mut header).ok()?;
    let table_len = |flags: u8| match flags & 0x80 {
        0 => 0,
        _ => 3 << ((flags & 7) + 1),
    };
    file.seek_relative(table_len(header[10])).ok()?;
    loop {
        let mut byte = [0];
        file.read_exact(&mut byte).ok()?;
        match byte[0] {
            0x2C => {
                let mut frame = [0; 8];
                file.read_exact(&mut frame).ok()?;
                let number = |at: usize| u16::from_le_bytes([frame[at], frame[at + 1]]).into();
                return Some((number(4), number(6)));
            }
            // An extension: its kind, then blocks up to an empty one.
            0x21 => {
                file.seek_relative(1).ok()?;
                loop {
                    file.read_exact(&mut byte).ok()?;
                    if byte[0] == 0 {
                        break;
                    }
                    file.seek_relative(byte[0].into()).ok()?;
                }
            }
            _ => return None,
        }
    }
}
