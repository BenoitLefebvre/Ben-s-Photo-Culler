//! A look inside TIFF files for signs of a RAW photo, for those that LibRaw
//! does not accept.

use crate::embedded::MAX_BLOCK;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

/// What the directories of a TIFF file list.
#[derive(Debug, Default)]
pub(crate) struct Contents {
    has_make: bool,
    /// Size of the largest image made of sensor data.
    pub raw_size: Option<(u32, u32)>,
    /// Place and length of each JPEG, in no order.
    pub jpegs: Vec<(u64, usize)>,
    /// Place and length of the color profile and XMP of the first image.
    pub icc: Option<(u64, u64)>,
    pub xmp: Option<(u64, u64)>,
    /// Place and length of the first IPTC block.
    pub iptc: Option<(u64, u64)>,
    /// How the first image that says so stores its colors.
    pub photometric: Option<u32>,
    /// The largest image made of sensor data has one color only.
    pub is_monochrome: bool,
}

impl Contents {
    /// A camera's file with sensor data, whatever its name.
    pub(crate) fn is_raw(&self) -> bool {
        self.has_make && self.raw_size.is_some()
    }
}

/// More than any camera writes. Damaged files can hold endless loops.
const MAX_DIRECTORIES: usize = 32;
const MAX_ENTRIES: usize = 1000;
const MAX_JPEG: usize = 100 << 20;

struct Reader<'a> {
    file: &'a File,
    is_big_endian: bool,
}

impl Reader<'_> {
    fn bytes(&self, at: u64, len: usize) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; len];
        self.file.read_exact_at(&mut bytes, at)?;
        Ok(bytes)
    }

    fn number(&self, bytes: &[u8]) -> u32 {
        let add = |n: u32, &b: &u8| n << 8 | u32::from(b);
        if self.is_big_endian {
            bytes.iter().fold(0, add)
        } else {
            bytes.iter().rev().fold(0, add)
        }
    }

    /// The opposite of `number`.
    fn bytes_of(&self, number: u32) -> [u8; 4] {
        if self.is_big_endian {
            number.to_be_bytes()
        } else {
            number.to_le_bytes()
        }
    }

    /// The whole numbers in an entry, at most 16.
    fn values(&self, entry: &[u8; 12]) -> io::Result<Vec<u32>> {
        let size = match self.number(&entry[2..4]) {
            1 | 7 => 1,
            3 => 2,
            4 | 13 => 4,
            _ => return Ok(Vec::new()),
        };
        let count = self.number(&entry[4..8]).min(16) as usize;
        let inline = &entry[8..12];
        let far;
        let bytes = if count * size <= 4 {
            &inline[..count * size]
        } else {
            far = self.bytes(self.number(inline).into(), count * size)?;
            &far
        };
        Ok(bytes.chunks_exact(size).map(|b| self.number(b)).collect())
    }
}

pub(crate) fn scan(file: &File) -> io::Result<Contents> {
    let mut header = [0; 8];
    file.read_exact_at(&mut header, 0)?;
    let reader = Reader {
        file,
        is_big_endian: header[0] == b'M',
    };
    let mut contents = Contents::default();
    let mut waiting = vec![reader.number(&header[4..8])];
    let mut seen = Vec::new();
    while let Some(at) = waiting.pop() {
        if seen.len() == MAX_DIRECTORIES {
            break;
        }
        if seen.contains(&at) {
            continue;
        }
        seen.push(at);
        // One damaged directory does not hide the others.
        let _ = scan_directory(&reader, at.into(), &mut contents, &mut waiting);
    }
    Ok(contents)
}

fn scan_directory(
    reader: &Reader,
    at: u64,
    contents: &mut Contents,
    waiting: &mut Vec<u32>,
) -> io::Result<()> {
    let count = reader.number(&reader.bytes(at, 2)?) as usize;
    if at == 0 || count > MAX_ENTRIES {
        return Ok(());
    }
    let entries = reader.bytes(at + 2, count * 12)?;
    let next = reader.bytes(at + 2 + count as u64 * 12, 4);
    waiting.extend(next.ok().map(|n| reader.number(&n)).filter(|&n| n != 0));

    let (mut width, mut height, mut photometric, mut samples) = (0, 0, 0, 0);
    // Either pair of tags can point to a JPEG.
    let (mut jpeg, mut strip) = ((None, None), (None, None));
    for entry in entries.as_chunks::<12>().0 {
        let tag = reader.number(&entry[..2]);
        contents.has_make |= tag == 271;
        let kind = reader.number(&entry[2..4]);
        // Bytes of either type.
        let is_block = matches!(kind, 1 | 7);
        let len = reader.number(&entry[4..8]);
        // Many programs call these bytes 32-bit numbers.
        if tag == 33723 && (is_block || kind == 4) {
            let size = if is_block { 1 } else { 4 };
            let place = reader.number(&entry[8..12]).into();
            contents.iptc.get_or_insert((place, u64::from(len) * size));
        }
        if is_block && len > 4 {
            let place = (reader.number(&entry[8..12]).into(), len.into());
            match tag {
                700 => _ = contents.xmp.get_or_insert(place),
                34675 => _ = contents.icc.get_or_insert(place),
                _ => {}
            }
        }
        let Ok(values) = reader.values(entry) else {
            continue;
        };
        let first = values.first().copied();
        let only = first.filter(|_| values.len() == 1);
        match tag {
            256 => width = first.unwrap_or(0),
            257 => height = first.unwrap_or(0),
            262 => {
                photometric = first.unwrap_or(0);
                contents.photometric.get_or_insert(photometric);
            }
            273 => strip.0 = only,
            277 => samples = first.unwrap_or(0),
            279 => strip.1 = only,
            330 => waiting.extend(values),
            513 => jpeg.0 = first,
            514 => jpeg.1 = first,
            _ => {}
        }
    }
    // A color filter array, or its linear form in DNG files.
    if matches!(photometric, 32803 | 34892) {
        let area = |(w, h): (u32, u32)| u64::from(w) * u64::from(h);
        let size = (width, height);
        if area(size) > contents.raw_size.map_or(0, area) {
            contents.raw_size = Some(size);
            contents.is_monochrome = photometric == 34892 && samples == 1;
        }
        return Ok(());
    }
    for (at, len) in [jpeg, strip] {
        if let (Some(at), Some(len)) = (at, len)
            && (4..=MAX_JPEG).contains(&(len as usize))
            && reader.bytes(at.into(), 3)? == [0xFF, 0xD8, 0xFF]
        {
            let (at, len) = (u64::from(at), len as usize);
            match contents.jpegs.iter_mut().find(|known| known.0 == at) {
                Some(known) => known.1 = known.1.max(len),
                None => contents.jpegs.push((at, len)),
            }
        }
    }
    Ok(())
}

/// Copies the directories that hold EXIF, with their values, into a small file
/// of its own. In the original they can be behind gigabytes of pixels.
pub(crate) fn exif_only(file: &File) -> Option<Vec<u8>> {
    let mut start = [0; 8];
    file.read_exact_at(&mut start, 0).ok()?;
    let reader = Reader {
        file,
        is_big_endian: start[0] == b'M',
    };
    let mut copy = Copy {
        reader: &reader,
        out: start.to_vec(),
        directories: Vec::new(),
    };
    let first = copy.directory(reader.number(&start[4..8]), 0).ok()?;
    let mut out = copy.out;
    out[4..8].copy_from_slice(&reader.bytes_of(first));
    Some(out)
}

/// A small file in the making.
struct Copy<'a> {
    reader: &'a Reader<'a>,
    out: Vec<u8>,
    /// Those begun so far. Each is copied once, for the first that names it.
    directories: Vec<u32>,
}

impl Copy<'_> {
    /// Copies a directory with its values and gives its new place.
    fn directory(&mut self, at: u32, depth: u32) -> io::Result<u32> {
        /// Longer values are not shown anyway.
        const MAX_VALUE: u64 = 1 << 16;
        let reader = self.reader;
        let is_enough = self.directories.len() == MAX_DIRECTORIES;
        if at == 0 || depth > 2 || is_enough || self.directories.contains(&at) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.directories.push(at);
        let count = reader.number(&reader.bytes(at.into(), 2)?) as usize;
        if count > MAX_ENTRIES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let entries = reader.bytes(u64::from(at) + 2, count * 12)?;
        let mut copied = Vec::new();
        for entry in entries.as_chunks::<12>().0 {
            let mut entry = *entry;
            let size = match reader.number(&entry[2..4]) {
                1 | 2 | 6 | 7 => 1,
                3 | 8 => 2,
                4 | 9 | 11 | 13 => 4,
                5 | 10 | 12 => 8,
                _ => continue,
            };
            let len = u64::from(reader.number(&entry[4..8])) * size;
            let value = reader.number(&entry[8..12]);
            // EXIF, GPS and interoperability.
            let place = if matches!(reader.number(&entry[..2]), 34665 | 34853 | 40965) {
                let Ok(place) = self.directory(value, depth + 1) else {
                    continue;
                };
                place
            } else if len > 4 {
                let Some(bytes) = (len <= MAX_VALUE
                    && self.out.len() as u64 + len <= MAX_BLOCK as u64)
                    .then(|| reader.bytes(value.into(), len as usize).ok())
                    .flatten()
                else {
                    continue;
                };
                let place = self.out.len() as u32;
                self.out.extend(bytes);
                self.out.resize(self.out.len().next_multiple_of(2), 0);
                place
            } else {
                copied.push(entry);
                continue;
            };
            entry[8..12].copy_from_slice(&reader.bytes_of(place));
            copied.push(entry);
        }
        let place = self.out.len() as u32;
        let count = reader.bytes_of(copied.len() as u32);
        self.out.extend(if reader.is_big_endian {
            &count[2..]
        } else {
            &count[..2]
        });
        self.out.extend(copied.as_flattened());
        self.out.extend([0; 4]); // no further directory
        Ok(place)
    }
}
