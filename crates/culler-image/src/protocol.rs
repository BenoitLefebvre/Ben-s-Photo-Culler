//! The messages between the app and its helper process.
//!
//! A request is its length (u32), its number (u64), what is wanted (u8), the
//! smallest long edge (u32), whether the image may be large (u8) and the path.
//! A reply is its length (u32), the number of the request it answers (u64),
//! perhaps with `SPENT`, and its content; the pixels of an image come after
//! that, uncounted, because their number follows from the size of the image.
//! All numbers are little-endian.
//!
//! Neither side trusts the other: every length is checked against a limit
//! before anything is read into memory.

use crate::{ColorMode, Decoded, FocusArea, ImageError, Metadata, PixelBuf, Sharpness, Want};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// Longer than any path a system accepts.
const MAX_REQUEST: usize = 8 << 10;
/// Metadata, with an XMP packet of at most 16 MB.
pub(crate) const MAX_REPLY: usize = 64 << 20;
/// Matches the largest image that is decoded.
const MAX_PIXEL_BYTES: u64 = 1_200_000_000;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Request {
    Image {
        path: PathBuf,
        want: Want,
        /// Decode it even if that takes a lot of memory.
        allow_large: bool,
    },
    Metadata(PathBuf),
    Sharpness {
        path: PathBuf,
        /// As for an image.
        allow_large: bool,
    },
    /// Only to see whether the helper works.
    Ping,
}

#[derive(Debug)]
pub(crate) enum Reply {
    Image(Decoded),
    Metadata(Box<Metadata>),
    Sharpness(Sharpness),
    Failed(ImageError),
    Pong,
    /// The image is large, and the request did not allow that.
    Large,
}

fn malformed(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("malformed {what}"))
}

/// Added to the number in a reply if the helper should be replaced by a new one.
pub(crate) const SPENT: u64 = 1 << 63;
/// The helper's exit status when a photo took far more memory than expected.
pub(crate) const TOO_LARGE_STATUS: i32 = 77;

/// Fails if the request is too long to send.
pub(crate) fn check_request(request: &Request) -> io::Result<()> {
    write_request(&mut io::sink(), 0, request)
}

pub(crate) fn write_request(to: &mut impl Write, id: u64, request: &Request) -> io::Result<()> {
    let nowhere = Path::new("");
    let (code, min_edge, allow_large, path) = match request {
        Request::Image {
            path,
            want,
            allow_large,
        } => match want {
            Want::Preview { min_edge } => (0, *min_edge, *allow_large, path.as_path()),
            Want::Full => (1, 0, *allow_large, path.as_path()),
        },
        Request::Metadata(path) => (2, 0, false, path.as_path()),
        Request::Ping => (3, 0, false, nowhere),
        Request::Sharpness { path, allow_large } => (4, 0, *allow_large, path.as_path()),
    };
    let mut body = id.to_le_bytes().to_vec();
    body.push(code);
    body.extend(min_edge.to_le_bytes());
    body.push(allow_large.into());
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
    let allow_large = f.u8()? == 1;
    let path = path_from_bytes(f.0);
    let image = |want| Request::Image {
        path: path.clone(),
        want,
        allow_large,
    };
    let request = match code {
        0 => image(Want::Preview { min_edge }),
        1 => image(Want::Full),
        2 => Request::Metadata(path),
        3 => Request::Ping,
        4 => Request::Sharpness { path, allow_large },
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
            for number in [image.as_shot_kelvin, image.as_shot_tint] {
                put_option(&mut body, number, |out, v| out.extend(v.to_le_bytes()));
            }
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
        Reply::Pong => body.push(3),
        Reply::Large => body.push(4),
        Reply::Sharpness(sharpness) => {
            let place = SHARPNESS.iter().position(|known| known == sharpness);
            body.extend([5, place.expect("every answer is listed") as u8]);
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
            let as_shot_tint = f.option(Fields::f32)?;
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
                as_shot_tint,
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
        3 | 4 => {
            f.end()?;
            if body[8] == 3 {
                Reply::Pong
            } else {
                Reply::Large
            }
        }
        5 => {
            let sharpness = SHARPNESS.get(usize::from(f.u8()?));
            f.end()?;
            Reply::Sharpness(*sharpness.ok_or_else(|| malformed("reply"))?)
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
    put_option(out, m.captured_nanos, |out, v| out.extend(v.to_le_bytes()));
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
    out.push(m.orientation);
    out.extend((m.tags.len() as u32).to_le_bytes());
    for (name, value) in &m.tags {
        put_bytes(out, name.as_bytes());
        put_bytes(out, value.as_bytes());
    }
    put_option(out, m.embedded_xmp.as_deref(), put_bytes);
    put_option(out, m.color_mode, |out, mode| {
        let place = COLOR_MODES.iter().position(|&known| known == mode);
        out.push(place.expect("every mode is listed") as u8);
    });
    out.extend((m.keywords.len() as u32).to_le_bytes());
    for keyword in &m.keywords {
        put_bytes(out, keyword.as_bytes());
    }
    put_option(out, m.copyright.as_deref(), |out, v| {
        put_bytes(out, v.as_bytes());
    });
    out.extend((m.focus.len() as u32).to_le_bytes());
    for area in &m.focus {
        for number in [area.x, area.y, area.width, area.height] {
            out.extend(number.to_le_bytes());
        }
    }
}

/// A mode's place in this list stands for it in messages.
const COLOR_MODES: [ColorMode; 6] = [
    ColorMode::Rgb,
    ColorMode::Grayscale,
    ColorMode::Cmyk,
    ColorMode::Lab,
    ColorMode::Indexed,
    ColorMode::Other,
];

/// The same for the answers about sharpness.
const SHARPNESS: [Sharpness; 3] = [Sharpness::Sharp, Sharpness::Blurred, Sharpness::NotSure];

/// Kinds of I/O errors that can arise without the system giving a number. A
/// kind's place in this list stands for it in messages.
const IO_KINDS: [io::ErrorKind; 14] = [
    io::ErrorKind::Other,
    io::ErrorKind::NotFound,
    io::ErrorKind::PermissionDenied,
    io::ErrorKind::ConnectionReset,
    io::ErrorKind::ConnectionAborted,
    io::ErrorKind::NotConnected,
    io::ErrorKind::BrokenPipe,
    io::ErrorKind::WouldBlock,
    io::ErrorKind::InvalidInput,
    io::ErrorKind::InvalidData,
    io::ErrorKind::TimedOut,
    io::ErrorKind::Interrupted,
    io::ErrorKind::UnexpectedEof,
    io::ErrorKind::OutOfMemory,
];

fn put_error(out: &mut Vec<u8>, err: &ImageError) {
    let (code, number, text) = match err {
        ImageError::Unsupported(why) => (0, 0, why.clone()),
        ImageError::Corrupt(why) => (1, 0, why.clone()),
        ImageError::Io(err) => match err.raw_os_error() {
            Some(number) => (2, number, String::new()),
            None => {
                let place = IO_KINDS.iter().position(|&kind| kind == err.kind());
                (3, place.unwrap_or(0) as i32, err.to_string())
            }
        },
        ImageError::NoPreview => (4, 0, String::new()),
        ImageError::Decoder(why) => (5, 0, why.clone()),
        ImageError::Crashed(why) => (6, 0, why.clone()),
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
            captured_nanos: self.option(Self::u32)?,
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
            orientation: self.u8()?,
            tags: {
                let count = self.u32()?;
                (0..count)
                    .map(|_| Ok((self.text()?, self.text()?)))
                    .collect::<io::Result<_>>()?
            },
            embedded_xmp: self.option(Self::bytes)?,
            color_mode: self.option(|f| {
                let mode = COLOR_MODES.get(usize::from(f.u8()?));
                mode.copied().ok_or_else(|| malformed("message"))
            })?,
            keywords: {
                let count = self.u32()?;
                (0..count).map(|_| self.text()).collect::<io::Result<_>>()?
            },
            copyright: self.option(Self::text)?,
            focus: {
                let count = self.u32()?;
                (0..count)
                    .map(|_| {
                        Ok(FocusArea {
                            x: self.f32()?,
                            y: self.f32()?,
                            width: self.f32()?,
                            height: self.f32()?,
                        })
                    })
                    .collect::<io::Result<_>>()?
            },
        })
    }

    fn error(&mut self) -> io::Result<ImageError> {
        let (code, number, text) = (self.u8()?, self.i32()?, self.text()?);
        Ok(match code {
            0 => ImageError::Unsupported(text),
            1 => ImageError::Corrupt(text),
            2 => ImageError::Io(io::Error::from_raw_os_error(number)),
            3 => {
                let kind = usize::try_from(number).ok().and_then(|n| IO_KINDS.get(n));
                let kind = *kind.ok_or_else(|| malformed("message"))?;
                ImageError::Io(io::Error::new(kind, text))
            }
            4 => ImageError::NoPreview,
            5 => ImageError::Decoder(text),
            6 => ImageError::Crashed(text),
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
            as_shot_tint: Some(-3.5),
            from_preview: true,
        }
    }

    fn area(x: f32) -> FocusArea {
        FocusArea {
            x,
            y: 0.75,
            width: 0.1,
            height: 0.2,
        }
    }

    fn metadata() -> Metadata {
        Metadata {
            captured: Some(-5),
            captured_nanos: Some(380_000_000),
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
            orientation: 6,
            tags: vec![("A".into(), "1".into()), ("B".into(), String::new())],
            embedded_xmp: Some(vec![0, 1, 2]),
            color_mode: Some(ColorMode::Other),
            keywords: vec!["Été".into(), "b".into()],
            copyright: Some("© C".into()),
            focus: vec![FocusArea::default(), area(0.25), area(1.0)],
        }
    }

    #[test]
    fn requests_arrive_as_sent() {
        let requests = [
            Request::Image {
                path: "/a/Été d'or.cr3".into(),
                want: Want::Preview { min_edge: 512 },
                allow_large: false,
            },
            Request::Image {
                path: "b".into(),
                want: Want::Full,
                allow_large: true,
            },
            Request::Metadata("c".into()),
            Request::Ping,
            Request::Sharpness {
                path: "d".into(),
                allow_large: false,
            },
            Request::Sharpness {
                path: "e".into(),
                allow_large: true,
            },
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
        assert!(check_request(&long).is_err());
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
        assert!(matches!(
            read_reply(&mut &sent(&Reply::Pong)[..]),
            Ok((7, Reply::Pong))
        ));
        assert!(matches!(
            read_reply(&mut &sent(&Reply::Large)[..]),
            Ok((7, Reply::Large))
        ));
    }

    #[test]
    fn every_color_mode_arrives_as_sent() {
        use ColorMode::{Cmyk, Grayscale, Indexed, Lab, Other, Rgb};
        for mode in [Rgb, Grayscale, Cmyk, Lab, Indexed, Other].map(Some) {
            let sent_one = Metadata {
                color_mode: mode,
                ..metadata()
            };
            let reply = Reply::Metadata(Box::new(sent_one));
            let Ok((7, Reply::Metadata(got))) = read_reply(&mut &sent(&reply)[..]) else {
                panic!("expected metadata");
            };
            assert_eq!(got.color_mode, mode);
        }
    }

    #[test]
    fn every_answer_about_sharpness_arrives_as_sent() {
        for sharpness in [Sharpness::Sharp, Sharpness::Blurred, Sharpness::NotSure] {
            let got = read_reply(&mut &sent(&Reply::Sharpness(sharpness))[..]);
            assert!(matches!(got, Ok((7, Reply::Sharpness(got))) if got == sharpness));
        }
        let mut bytes = sent(&Reply::Sharpness(Sharpness::Sharp));
        *bytes.last_mut().unwrap() = 3;
        assert!(read_reply(&mut &bytes[..]).is_err());
    }

    #[test]
    fn errors_arrive_as_sent() {
        let mut errors = vec![
            ImageError::Unsupported("u".into()),
            ImageError::Corrupt("c".into()),
            ImageError::Io(io::Error::from_raw_os_error(2)),
            ImageError::NoPreview,
            ImageError::Decoder("d".into()),
            ImageError::Crashed("x".into()),
        ];
        errors.extend(IO_KINDS.map(|kind| ImageError::Io(io::Error::new(kind, "text"))));
        for err in errors {
            let text = format!("{err:?}");
            let got = read_reply(&mut &sent(&Reply::Failed(err))[..]);
            let Ok((7, Reply::Failed(got))) = got else {
                panic!("expected an error, got {got:?}");
            };
            assert_eq!(format!("{got:?}"), text);
        }
        // Without text of its own, a kind keeps at least itself.
        let err = ImageError::Io(io::ErrorKind::OutOfMemory.into());
        let got = read_reply(&mut &sent(&Reply::Failed(err))[..]);
        let Ok((7, Reply::Failed(ImageError::Io(got)))) = got else {
            panic!("expected an I/O error, got {got:?}");
        };
        assert_eq!(got.kind(), io::ErrorKind::OutOfMemory);
    }

    #[test]
    fn damaged_replies_are_errors() {
        for reply in [
            Reply::Image(image()),
            Reply::Metadata(Box::new(metadata())),
            Reply::Failed(ImageError::Corrupt("c".into())),
            Reply::Sharpness(Sharpness::Blurred),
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
