//! The EXIF block of a photo file, read entry by entry. For what the EXIF
//! library leaves out: the notes of camera makers, and texts in two parts.

use crate::decode::Kind;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::rc::Rc;

/// More than any camera writes. Damaged files can claim anything.
const MAX_ENTRIES: usize = 1000;
const MAX_VALUE: usize = 1 << 16;
const MAX_BOX: u64 = 1 << 20;
const MAX_SEGMENTS: usize = 100;
const MAX_BOXES: usize = 100;

/// Reads bytes at a place, if there are that many.
type Read = Rc<dyn Fn(u64, usize) -> Option<Vec<u8>>>;

/// A block in the form of a TIFF file, or the notes inside one. Places are
/// counted from its start.
pub(crate) struct Block {
    read: Read,
    /// Where it starts.
    base: u64,
    is_big_endian: bool,
    /// The first directory.
    pub directory: u64,
    /// The block has nothing but the notes.
    pub is_notes_only: bool,
}

pub(crate) struct Entry {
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

    /// The part from `base` on, as a block with another byte order. It has only
    /// notes, whose place is given by `directory`.
    pub(crate) fn little_endian_part(&self, base: u64, directory: &[u8]) -> Option<Self> {
        let mut part = Self {
            read: Rc::clone(&self.read),
            base: self.base.checked_add(base)?,
            is_big_endian: false,
            directory: 0,
            is_notes_only: true,
        };
        part.directory = part.number(directory).into();
        Some(part)
    }

    pub(crate) fn bytes(&self, at: u64, len: usize) -> Option<Vec<u8>> {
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

    pub(crate) fn find(&self, directory: u64, tag: u32) -> Option<Entry> {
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
    pub(crate) fn place(&self, entry: &Entry) -> u64 {
        self.number(&entry.value).into()
    }

    /// The bytes of a text, of plain bytes or of 16-bit numbers.
    pub(crate) fn value(&self, entry: &Entry) -> Option<Vec<u8>> {
        let size = match entry.kind {
            1 | 2 | 7 => 1,
            3 => 2,
            _ => return None,
        };
        let len = usize::try_from(entry.count).ok()?.checked_mul(size)?;
        match len {
            0..=4 => Some(entry.value[..len].to_vec()),
            5..=MAX_VALUE => self.bytes(self.place(entry), len),
            _ => None,
        }
    }

    /// The 16-bit numbers of an entry.
    pub(crate) fn shorts(&self, entry: &Entry) -> Option<Vec<u16>> {
        let bytes = self.value(entry)?;
        let pairs = bytes.as_chunks::<2>().0.iter();
        Some(pairs.map(|pair| self.number(pair) as u16).collect())
    }

    /// A single number of 16 or 32 bits.
    pub(crate) fn single(&self, entry: &Entry) -> Option<u32> {
        match (entry.kind, entry.count) {
            (3, 1) => Some(self.number(&entry.value[..2])),
            (4, 1) => Some(self.number(&entry.value)),
            _ => None,
        }
    }
}

/// What is wanted from a file. Only Canon CR3 files keep the two apart.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// The block whose first directory describes the photo.
    Main,
    /// The block that holds the maker's notes.
    Notes,
}

pub(crate) fn find(path: &Path, kind: Option<&Kind>, part: Part) -> Option<Block> {
    match kind {
        Some(Kind::Heif(heif)) => return Block::open(in_memory(heif.exif()?), false),
        Some(Kind::Psd(psd)) => return Block::open(in_memory(psd.exif.clone()?), false),
        _ => {}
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
        ] => Block::open(in_memory(cr3_block(&file, part)?), part == Part::Notes),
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

fn cr3_block(file: &File, part: Part) -> Option<Vec<u8>> {
    const CANON: [u8; 16] = [
        0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a,
        0x48,
    ];
    let end = file.metadata().ok()?.len();
    let movie = find_box(file, (0, end), b"moov", &[])?;
    let (at, end) = find_box(file, movie, b"uuid", &CANON)?;
    let name = match part {
        Part::Main => b"CMT1",
        Part::Notes => b"CMT3",
    };
    let (at, end) = find_box(file, (at, end), name, &[])?;
    let len = Some(end - at).filter(|&len| len <= MAX_BOX)?;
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
