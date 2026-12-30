//! A look inside TIFF files for signs of a RAW photo, for those that LibRaw
//! does not accept.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

/// What the directories of a TIFF file list.
#[derive(Debug, Default)]
pub(crate) struct Contents {
    has_make: bool,
    /// Size of the largest image made of sensor data.
    pub raw_size: Option<(u32, u32)>,
    /// Place and length of each JPEG.
    pub jpegs: Vec<(u64, usize)>,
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
    for _ in 0..MAX_DIRECTORIES {
        let Some(at) = waiting.pop() else { break };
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

    let (mut width, mut height, mut photometric) = (0, 0, 0);
    // Either pair of tags can point to a JPEG.
    let (mut jpeg, mut strip) = ((None, None), (None, None));
    for entry in entries.as_chunks::<12>().0 {
        let tag = reader.number(&entry[..2]);
        contents.has_make |= tag == 271;
        let Ok(values) = reader.values(entry) else {
            continue;
        };
        let first = values.first().copied();
        let only = first.filter(|_| values.len() == 1);
        match tag {
            256 => width = first.unwrap_or(0),
            257 => height = first.unwrap_or(0),
            262 => photometric = first.unwrap_or(0),
            273 => strip.0 = only,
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
        }
        return Ok(());
    }
    for (at, len) in [jpeg, strip] {
        if let (Some(at), Some(len)) = (at, len)
            && (4..=MAX_JPEG).contains(&(len as usize))
            && reader.bytes(at.into(), 3)? == [0xFF, 0xD8, 0xFF]
        {
            contents.jpegs.push((at.into(), len as usize));
        }
    }
    Ok(())
}
