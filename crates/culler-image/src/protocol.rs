//! The messages between the app and its helper process.
//!
//! A request is its length (u32), its number (u64), what is wanted (u8 and
//! u32) and the path. A reply is its length (u32), the number of the request
//! it answers (u64) and its content; the pixels of an image come after that,
//! uncounted, because their number follows from the size of the image. All
//! numbers are little-endian.
//!
//! Neither side trusts the other: every length is checked against a limit
//! before anything is read into memory.

use crate::{Decoded, ImageError, Metadata, PixelBuf, Want};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// Longer than any path a system accepts.
const MAX_REQUEST: usize = 8 << 10;
/// Metadata, with an XMP packet of at most 16 MB.
const MAX_REPLY: usize = 64 << 20;
/// Matches the largest image that is decoded.
const MAX_PIXEL_BYTES: u64 = 1_200_000_000;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Request {
    Image(PathBuf, Want),
    Metadata(PathBuf),
}

#[derive(Debug)]
pub(crate) enum Reply {
    Image(Decoded),
    Metadata(Box<Metadata>),
    Failed(ImageError),
}

fn malformed(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("malformed {what}"))
}

pub(crate) fn write_request(to: &mut impl Write, id: u64, request: &Request) -> io::Result<()> {
    let (code, min_edge, path) = match request {
        Request::Image(path, Want::Preview { min_edge }) => (0, *min_edge, path),
        Request::Image(path, Want::Full) => (1, 0, path),
        Request::Metadata(path) => (2, 0, path),
    };
    let mut body = id.to_le_bytes().to_vec();
    body.push(code);
    body.extend(min_edge.to_le_bytes());
    body.extend(path_bytes(path));
    if body.len() > MAX_REQUEST {
        return Err(io::ErrorKind::InvalidFilename.into());
    }
    write_block(to, &body)?;
    to.flush()
}

/// The next request, or `None` once the other side has closed the stream.
pub(crate) fn read_request(from: &mut impl Read) -> io::Result<Option<(u64, Request)>> {
    let Some(body) = read_block(from, MAX_REQUEST)? else {
        return Ok(None);
    };
    let mut f = Fields(&body);
    let id = f.u64()?;
    let code = f.u8()?;
    let min_edge = f.u32()?;
    let path = path_from_bytes(f.0);
    let request = match code {
        0 => Request::Image(path, Want::Preview { min_edge }),
        1 => Request::Image(path, Want::Full),
        2 => Request::Metadata(path),
        _ => return Err(malformed("request")),
    };
    Ok(Some((id, request)))
}

pub(crate) fn write_reply(to: &mut impl Write, id: u64, reply: &Reply) -> io::Result<()> {
    let mut body = id.to_le_bytes().to_vec();
    let mut pixels: &[u8] = &[];
    match reply {
        Reply::Image(image) => {
            body.push(0);
            for number in [
                image.pixels.width,
                image.pixels.height,
                image.full_size.0,
                image.full_size.1,
            ] {
                body.extend(number.to_le_bytes());
            }
            body.push(image.orientation);
            body.push(image.from_preview.into());
            put_option(&mut body, image.as_shot_kelvin, |out, v| {
                out.extend(v.to_le_bytes());
            });
            pixels = &image.pixels.rgb;
        }
        Reply::Metadata(metadata) => {
            body.push(1);
            put_metadata(&mut body, metadata);
        }
        Reply::Failed(err) => {
            body.push(2);
            put_error(&mut body, err);
        }
    }
    write_block(to, &body)?;
    to.write_all(pixels)?;
    to.flush()
}

pub(crate) fn read_reply(from: &mut impl Read) -> io::Result<(u64, Reply)> {
    let body = read_block(from, MAX_REPLY)?.ok_or(io::ErrorKind::UnexpectedEof)?;
    let mut f = Fields(&body);
    let id = f.u64()?;
    let reply = match f.u8()? {
        0 => {
            let (width, height) = (f.u32()?, f.u32()?);
            let full_size = (f.u32()?, f.u32()?);
            let orientation = f.u8()?;
            let from_preview = f.u8()? == 1;
            let as_shot_kelvin = f.option(Fields::f32)?;
            f.end()?;
            if !(1..=8).contains(&orientation) {
                return Err(malformed("reply"));
            }
            let len = (u64::from(width) * u64::from(height))
                .checked_mul(3)
                .filter(|&len| len <= MAX_PIXEL_BYTES)
                .ok_or_else(|| malformed("reply"))?;
            let rgb = read_exactly(from, len as usize)?;
            Reply::Image(Decoded {
                pixels: PixelBuf { width, height, rgb },
                full_size,
                orientation,
                as_shot_kelvin,
                from_preview,
            })
        }
        1 => {
            let metadata = f.metadata()?;
            f.end()?;
            Reply::Metadata(Box::new(metadata))
        }
        2 => {
            let err = f.error()?;
            f.end()?;
            Reply::Failed(err)
        }
        _ => return Err(malformed("reply")),
    };
    Ok((id, reply))
}

fn write_block(to: &mut impl Write, body: &[u8]) -> io::Result<()> {
    let len = u32::try_from(body.len()).map_err(|_| malformed("message"))?;
    to.write_all(&len.to_le_bytes())?;
    to.write_all(body)
}

/// A length and that many bytes. `None` if the stream ends before the length.
fn read_block(from: &mut impl Read, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut len = Vec::new();
    from.take(4).read_to_end(&mut len)?;
    if len.is_empty() {
        return Ok(None);
    }
    let len: [u8; 4] = len.try_into().map_err(|_| io::ErrorKind::UnexpectedEof)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > limit {
        return Err(malformed("message length"));
    }
    read_exactly(from, len).map(Some)
}

fn read_exactly(from: &mut impl Read, len: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len)?;
    from.take(len as u64).read_to_end(&mut bytes)?;
    if bytes.len() < len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(bytes)
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> &[u8] {
    std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str())
}

#[cfg(unix)]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    let text: &std::ffi::OsStr = std::os::unix::ffi::OsStrExt::from_bytes(bytes);
    text.into()
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend((bytes.len() as u32).to_le_bytes());
    out.extend(bytes);
}

fn put_option<T>(out: &mut Vec<u8>, value: Option<T>, put: impl Fn(&mut Vec<u8>, T)) {
    out.push(value.is_some().into());
    if let Some(value) = value {
        put(out, value);
    }
}

fn put_metadata(out: &mut Vec<u8>, m: &Metadata) {
    put_option(out, m.captured, |out, v| out.extend(v.to_le_bytes()));
    put_bytes(out, m.camera.as_bytes());
    put_bytes(out, m.lens.as_bytes());
    for number in [m.iso, m.shutter, m.aperture, m.focal, m.exposure_bias] {
        put_option(out, number, |out, v| out.extend(v.to_le_bytes()));
    }
    put_option(out, m.flash, |out, v| out.push(v.into()));
    put_option(out, m.white_balance.as_deref(), |out, v| {
        put_bytes(out, v.as_bytes());
    });
    put_option(out, m.gps, |out, (latitude, longitude)| {
        out.extend(latitude.to_le_bytes());
        out.extend(longitude.to_le_bytes());
    });
    out.extend(m.dimensions.0.to_le_bytes());
    out.extend(m.dimensions.1.to_le_bytes());
    out.extend((m.tags.len() as u32).to_le_bytes());
    for (name, value) in &m.tags {
        put_bytes(out, name.as_bytes());
        put_bytes(out, value.as_bytes());
    }
    put_option(out, m.embedded_xmp.as_deref(), put_bytes);
}

fn put_error(out: &mut Vec<u8>, err: &ImageError) {
    let (code, number, text) = match err {
        ImageError::Unsupported(why) => (0, 0, why.clone()),
        ImageError::Corrupt(why) => (1, 0, why.clone()),
        // The system's error number keeps the kind of error intact.
        ImageError::Io(err) => (2, err.raw_os_error().unwrap_or(0), err.to_string()),
        ImageError::NoPreview => (3, 0, String::new()),
    };
    out.push(code);
    out.extend(number.to_le_bytes());
    put_bytes(out, text.as_bytes());
}

/// Reads values from the front of a message.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, len: usize) -> io::Result<&'a [u8]> {
        let (taken, rest) = self
            .0
            .split_at_checked(len)
            .ok_or_else(|| malformed("message"))?;
        self.0 = rest;
        Ok(taken)
    }

    fn array<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("took N bytes"))
    }

    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    fn u32(&mut self) -> io::Result<u32> {
        self.array().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> io::Result<u64> {
        self.array().map(u64::from_le_bytes)
    }

    fn i32(&mut self) -> io::Result<i32> {
        self.array().map(i32::from_le_bytes)
    }

    fn i64(&mut self) -> io::Result<i64> {
        self.array().map(i64::from_le_bytes)
    }

    fn f32(&mut self) -> io::Result<f32> {
        self.array().map(f32::from_le_bytes)
    }

    fn f64(&mut self) -> io::Result<f64> {
        self.array().map(f64::from_le_bytes)
    }

    fn bytes(&mut self) -> io::Result<Vec<u8>> {
        let len = self.u32()? as usize;
        Ok(self.take(len)?.to_vec())
    }

    fn text(&mut self) -> io::Result<String> {
        String::from_utf8(self.bytes()?).map_err(|_| malformed("text"))
    }

    fn option<T>(&mut self, get: impl Fn(&mut Self) -> io::Result<T>) -> io::Result<Option<T>> {
        match self.u8()? {
            0 => Ok(None),
            1 => get(self).map(Some),
            _ => Err(malformed("message")),
        }
    }

    fn end(&self) -> io::Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(malformed("message"))
        }
    }

    fn metadata(&mut self) -> io::Result<Metadata> {
        Ok(Metadata {
            captured: self.option(Self::i64)?,
            camera: self.text()?,
            lens: self.text()?,
            iso: self.option(Self::f32)?,
            shutter: self.option(Self::f32)?,
            aperture: self.option(Self::f32)?,
            focal: self.option(Self::f32)?,
            exposure_bias: self.option(Self::f32)?,
            flash: self.option(|f| Ok(f.u8()? == 1))?,
            white_balance: self.option(Self::text)?,
            gps: self.option(|f| Ok((f.f64()?, f.f64()?)))?,
            dimensions: (self.u32()?, self.u32()?),
            tags: {
                let count = self.u32()?;
                (0..count)
                    .map(|_| Ok((self.text()?, self.text()?)))
                    .collect::<io::Result<_>>()?
            },
            embedded_xmp: self.option(Self::bytes)?,
        })
    }

    fn error(&mut self) -> io::Result<ImageError> {
        let (code, number, text) = (self.u8()?, self.i32()?, self.text()?);
        Ok(match code {
            0 => ImageError::Unsupported(text),
            1 => ImageError::Corrupt(text),
            2 if number != 0 => ImageError::Io(io::Error::from_raw_os_error(number)),
            2 => ImageError::Io(io::Error::other(text)),
            3 => ImageError::NoPreview,
            _ => return Err(malformed("message")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(reply: &Reply) -> Vec<u8> {
        let mut bytes = Vec::new();
        write_reply(&mut bytes, 7, reply).unwrap();
        bytes
    }

    fn image() -> Decoded {
        Decoded {
            pixels: PixelBuf {
                width: 2,
                height: 1,
                rgb: vec![1, 2, 3, 4, 5, 6],
            },
            full_size: (200, 100),
            orientation: 6,
            as_shot_kelvin: Some(5200.0),
            from_preview: true,
        }
    }

    fn metadata() -> Metadata {
        Metadata {
            captured: Some(-5),
            camera: "Caméra".into(),
            lens: "Lens".into(),
            iso: Some(100.0),
            shutter: Some(0.01),
            aperture: Some(2.8),
            focal: None,
            exposure_bias: Some(-0.3),
            flash: Some(false),
            white_balance: Some("Auto".into()),
            gps: Some((45.5, -73.6)),
            dimensions: (8192, 5464),
            tags: vec![("A".into(), "1".into()), ("B".into(), String::new())],
            embedded_xmp: Some(vec![0, 1, 2]),
        }
    }

    #[test]
    fn requests_arrive_as_sent() {
        let requests = [
            Request::Image("/a/Été d'or.cr3".into(), Want::Preview { min_edge: 512 }),
            Request::Image("b".into(), Want::Full),
            Request::Metadata("c".into()),
        ];
        let mut bytes = Vec::new();
        for (id, request) in (1..).zip(&requests) {
            write_request(&mut bytes, id, request).unwrap();
        }
        let mut from = bytes.as_slice();
        for (id, request) in (1..).zip(requests) {
            assert_eq!(read_request(&mut from).unwrap(), Some((id, request)));
        }
        assert_eq!(read_request(&mut from).unwrap(), None);

        let long = Request::Metadata("x".repeat(MAX_REQUEST).into());
        assert!(write_request(&mut Vec::new(), 1, &long).is_err());
    }

    #[test]
    fn replies_arrive_as_sent() {
        let Ok((7, Reply::Image(got))) = read_reply(&mut &sent(&Reply::Image(image()))[..]) else {
            panic!("expected an image");
        };
        assert_eq!(got, image());
        let reply = Reply::Metadata(Box::new(metadata()));
        let Ok((7, Reply::Metadata(got))) = read_reply(&mut &sent(&reply)[..]) else {
            panic!("expected metadata");
        };
        assert_eq!(*got, metadata());
        for err in [
            ImageError::Unsupported("u".into()),
            ImageError::Corrupt("c".into()),
            ImageError::Io(io::Error::other("o")),
            ImageError::NoPreview,
        ] {
            let text = format!("{err:?}");
            let Ok((7, Reply::Failed(got))) = read_reply(&mut &sent(&Reply::Failed(err))[..])
            else {
                panic!("expected an error");
            };
            assert_eq!(format!("{got:?}"), text);
        }
    }

    #[test]
    fn damaged_replies_are_errors() {
        for reply in [
            Reply::Image(image()),
            Reply::Metadata(Box::new(metadata())),
            Reply::Failed(ImageError::Corrupt("c".into())),
        ] {
            let bytes = sent(&reply);
            for len in 0..bytes.len() {
                assert!(read_reply(&mut &bytes[..len]).is_err(), "cut at {len}");
            }
        }
        // Dimensions of an image too large to be real: nothing is reserved.
        let mut bytes = sent(&Reply::Image(image()));
        bytes[13..21].fill(0xFF);
        let err = read_reply(&mut &bytes[..]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
