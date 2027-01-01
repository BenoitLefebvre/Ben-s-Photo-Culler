//! The messages between the app and its helper process.
//!
//! A request is its length (u32), its number (u64), what is wanted (u8), the
//! smallest long edge (u32), whether the image may be large (u8), what else that
//! kind of request needs, and the path.
//! A reply is its length (u32), the number of the request it answers (u64),
//! perhaps with `SPENT`, and its content; the pixels of an image or of sensor
//! data come after that, uncounted, because their number follows from its size.
//! All numbers are little-endian.
//!
//! Neither side trusts the other: every length is checked against a limit
//! before anything is read into memory.

use crate::pages;
use crate::sensor::{Extent, FileStamp, Piece};
use crate::{
    ColorMode, ColorShift, Curve, Decoded, FocusArea, Frame, ImageError, Metadata, PixelBuf,
    Sensor, SensorBuf, Sharpness, Want,
};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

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
        /// The most bytes to take if `allow_large` is not set.
        modest: u64,
        /// Decode it even if that takes a lot of memory.
        allow_large: bool,
    },
    Metadata(PathBuf),
    Sharpness {
        path: PathBuf,
        /// These two as for an image.
        modest: u64,
        allow_large: bool,
    },
    Sensor {
        path: PathBuf,
        extent: Extent,
        /// Read it even if that takes a lot of memory.
        allow_large: bool,
    },
    /// Only to see whether the helper works.
    Ping,
    /// Keep the sensor data of a RAW photo, for `Piece`. Answered by what is known
    /// about it, without pixels.
    Keep {
        path: PathBuf,
        stamp: FileStamp,
    },
    /// A piece of the photo that is kept.
    Piece(Piece),
    /// How far the lens shifts colors in the photo that is kept. Answered like `Keep`.
    Shift,
}

#[derive(Debug)]
pub(crate) enum Reply {
    Image(Decoded),
    Metadata(Box<Metadata>),
    Sensor(Box<Sensor>),
    Sharpness(Sharpness),
    Failed(ImageError),
    Pong,
    /// Decoding would take about so many bytes, and the request did not allow that.
    Large(u64),
    /// The file is not the one that was meant.
    Changed,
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
            ..
        } => match want {
            Want::Preview { min_edge } => (0, *min_edge, *allow_large, path.as_path()),
            Want::Full => (1, 0, *allow_large, path.as_path()),
        },
        Request::Metadata(path) => (2, 0, false, path.as_path()),
        Request::Ping => (3, 0, false, nowhere),
        Request::Keep { path, .. } => (9, 0, false, path.as_path()),
        Request::Piece(piece) => (10, piece.by, false, nowhere),
        Request::Shift => (11, 0, false, nowhere),
        Request::Sensor {
            path,
            extent,
            allow_large,
        } => match extent {
            Extent::Whole { min_edge } => (4, *min_edge, *allow_large, path.as_path()),
            Extent::Part { .. } => (5, 0, *allow_large, path.as_path()),
            Extent::WholeFor { min_edge, .. } => (6, *min_edge, *allow_large, path.as_path()),
            Extent::Nothing => (7, 0, *allow_large, path.as_path()),
        },
        Request::Sharpness {
            path, allow_large, ..
        } => (8, 0, *allow_large, path.as_path()),
    };
    let mut body = id.to_le_bytes().to_vec();
    body.push(code);
    body.extend(min_edge.to_le_bytes());
    body.push(allow_large.into());
    match request {
        Request::Image { modest, .. } | Request::Sharpness { modest, .. } => {
            body.extend(modest.to_le_bytes());
        }
        Request::Sensor {
            extent:
                Extent::Part {
                    part,
                    multipliers,
                    aligns,
                },
            ..
        } => {
            put_frame(&mut body, part);
            put_three(&mut body, multipliers);
            body.push((*aligns).into());
        }
        Request::Keep { stamp, .. } => {
            body.extend(stamp.size.to_le_bytes());
            let (is_before, time) = match stamp.modified.duration_since(UNIX_EPOCH) {
                Ok(since) => (false, since),
                Err(before) => (true, before.duration()),
            };
            body.push(is_before.into());
            body.extend(time.as_secs().to_le_bytes());
            body.extend(time.subsec_nanos().to_le_bytes());
        }
        Request::Piece(piece) => {
            put_frame(&mut body, &piece.frame);
            put_three(&mut body, &piece.multipliers);
            put_shift(&mut body, &piece.shift);
        }
        Request::Sensor {
            extent:
                Extent::WholeFor {
                    multipliers,
                    aligns,
                    ..
                },
            ..
        } => {
            put_three(&mut body, multipliers);
            body.push((*aligns).into());
        }
        _ => {}
    }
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
    let modest = match code {
        0 | 1 | 8 => f.u64()?,
        _ => 0,
    };
    let extent = match code {
        5 => Extent::Part {
            part: f.frame()?,
            multipliers: f.three()?,
            aligns: f.u8()? == 1,
        },
        6 => Extent::WholeFor {
            min_edge,
            multipliers: f.three()?,
            aligns: f.u8()? == 1,
        },
        7 => Extent::Nothing,
        _ => Extent::Whole { min_edge },
    };
    if code == 10 {
        let piece = Piece {
            by: min_edge,
            frame: f.frame()?,
            multipliers: f.three()?,
            shift: f.shift()?,
        };
        f.end()?;
        return Ok(Some((id, Request::Piece(piece))));
    }
    let stamp = if code == 9 { Some(f.stamp()?) } else { None };
    let path = path_from_bytes(f.0);
    if let Some(stamp) = stamp {
        return Ok(Some((id, Request::Keep { path, stamp })));
    }
    let image = |want| Request::Image {
        path: path.clone(),
        want,
        allow_large,
        modest,
    };
    let request = match code {
        0 => image(Want::Preview { min_edge }),
        1 => image(Want::Full),
        2 => Request::Metadata(path),
        3 => Request::Ping,
        11 => Request::Shift,
        4..=7 => Request::Sensor {
            path,
            extent,
            allow_large,
        },
        8 => Request::Sharpness {
            path,
            modest,
            allow_large,
        },
        _ => return Err(malformed("request")),
    };
    Ok(Some((id, request)))
}

pub(crate) fn write_reply(to: &mut impl Write, id: u64, reply: &Reply) -> io::Result<()> {
    let mut body = id.to_le_bytes().to_vec();
    let mut pixels: &[u8] = &[];
    let mut samples: &[u16] = &[];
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
        Reply::Large(bytes) => {
            body.push(4);
            body.extend(bytes.to_le_bytes());
        }
        Reply::Sharpness(sharpness) => {
            let place = SHARPNESS.iter().position(|known| known == sharpness);
            body.extend([6, place.expect("every answer is listed") as u8]);
        }
        Reply::Changed => body.push(7),
        Reply::Sensor(sensor) => {
            let rgb = &sensor.pixels.rgb;
            if sensor_samples(sensor) != Some(rgb.len()) {
                return Err(malformed("sensor data"));
            }
            body.push(5);
            put_sensor(&mut body, sensor);
            samples = rgb;
        }
    }
    write_block(to, &body)?;
    to.write_all(pixels)?;
    write_samples(to, samples)?;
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
            let mut rgb = pages::zeroed(len as usize);
            from.read_exact(&mut rgb)?;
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
        3 => {
            f.end()?;
            Reply::Pong
        }
        4 => {
            let bytes = f.u64()?;
            f.end()?;
            Reply::Large(bytes)
        }
        5 => {
            let mut sensor = f.sensor()?;
            f.end()?;
            let count = sensor_samples(&sensor).ok_or_else(|| malformed("reply"))?;
            sensor.pixels.rgb = read_samples(from, count)?;
            Reply::Sensor(Box::new(sensor))
        }
        6 => {
            let sharpness = SHARPNESS.get(usize::from(f.u8()?));
            f.end()?;
            Reply::Sharpness(*sharpness.ok_or_else(|| malformed("reply"))?)
        }
        7 => {
            f.end()?;
            Reply::Changed
        }
        _ => return Err(malformed("reply")),
    };
    Ok((id, reply))
}

/// How many samples sensor data of this size has, if its size makes sense.
fn sensor_samples(sensor: &Sensor) -> Option<usize> {
    let SensorBuf { width, height, .. } = sensor.pixels;
    let ((left, top), full_size) = (sensor.origin, sensor.full_size);
    let by = sensor.reduced;
    if by == 0 {
        return ((width, height, left, top) == (0, 0, 0, 0)).then_some(0);
    }
    let part = Frame {
        left,
        top,
        width: width.checked_mul(by)?,
        height: height.checked_mul(by)?,
    };
    let squares = if by == 1 { 2 } else { by };
    if !squares.is_multiple_of(2)
        || !part.is_inside(full_size)
        || !left.is_multiple_of(squares)
        || !top.is_multiple_of(squares)
    {
        return None;
    }
    let count = (u64::from(width) * u64::from(height)).checked_mul(3)?;
    (1..=MAX_PIXEL_BYTES / 2)
        .contains(&count)
        .then_some(count as usize)
}

/// How many samples are turned into bytes, or back, at one time. There can be
/// hundreds of megabytes, so no second copy is made.
const SAMPLES_AT_ONCE: usize = 32 << 10;

fn write_samples(to: &mut impl Write, samples: &[u16]) -> io::Result<()> {
    let mut bytes = Vec::new();
    for part in samples.chunks(SAMPLES_AT_ONCE) {
        bytes.clear();
        bytes.extend(part.iter().flat_map(|v| v.to_le_bytes()));
        to.write_all(&bytes)?;
    }
    Ok(())
}

fn read_samples(from: &mut impl Read, count: usize) -> io::Result<Vec<u16>> {
    let mut samples = Vec::new();
    samples.try_reserve_exact(count)?;
    let mut bytes = vec![0; count.min(SAMPLES_AT_ONCE) * 2];
    while samples.len() < count {
        let part = &mut bytes[..(count - samples.len()).min(SAMPLES_AT_ONCE) * 2];
        from.read_exact(part)?;
        let pairs = part.as_chunks::<2>().0;
        samples.extend(pairs.iter().map(|&pair| u16::from_le_bytes(pair)));
    }
    Ok(samples)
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

#[cfg(windows)]
use crate::windows::{path_bytes, path_from_bytes};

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

fn put_frame(out: &mut Vec<u8>, frame: &Frame) {
    for number in [frame.left, frame.top, frame.width, frame.height] {
        out.extend(number.to_le_bytes());
    }
}

fn put_three(out: &mut Vec<u8>, numbers: &[f32; 3]) {
    out.extend(numbers.iter().flat_map(|number| number.to_le_bytes()));
}

fn put_shift(out: &mut Vec<u8>, shift: &ColorShift) {
    for curve in [&shift.red, &shift.blue] {
        put_three(out, &curve.factors);
        out.extend(curve.end.to_le_bytes());
    }
}

/// Everything but the samples.
fn put_sensor(out: &mut Vec<u8>, sensor: &Sensor) {
    for number in [
        sensor.pixels.width,
        sensor.pixels.height,
        sensor.reduced,
        sensor.full_size.0,
        sensor.full_size.1,
        sensor.origin.0,
        sensor.origin.1,
    ] {
        out.extend(number.to_le_bytes());
    }
    out.push(sensor.orientation);
    for number in sensor
        .multipliers
        .iter()
        .chain(sensor.cam_xyz.as_flattened())
    {
        out.extend(number.to_le_bytes());
    }
    put_option(out, sensor.neutral_for, |out, m| put_three(out, &m));
    put_shift(out, &sensor.shift);
    put_option(out, sensor.as_shot, |out, (kelvin, tint)| {
        out.extend(kelvin.to_le_bytes());
        out.extend(tint.to_le_bytes());
    });
    put_bytes(out, sensor.model.as_bytes());
    put_bytes(out, sensor.lens.as_bytes());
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

    fn frame(&mut self) -> io::Result<Frame> {
        Ok(Frame {
            left: self.u32()?,
            top: self.u32()?,
            width: self.u32()?,
            height: self.u32()?,
        })
    }

    fn stamp(&mut self) -> io::Result<FileStamp> {
        let size = self.u64()?;
        let is_before = self.u8()? == 1;
        let (seconds, nanos) = (self.u64()?, self.u32()?);
        let time = Duration::from_secs(seconds).checked_add(Duration::from_nanos(nanos.into()));
        let modified = time.and_then(|time| match is_before {
            true => UNIX_EPOCH.checked_sub(time),
            false => UNIX_EPOCH.checked_add(time),
        });
        Ok(FileStamp {
            size,
            modified: modified.ok_or_else(|| malformed("time"))?,
        })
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

    fn three(&mut self) -> io::Result<[f32; 3]> {
        Ok([self.f32()?, self.f32()?, self.f32()?])
    }

    fn shift(&mut self) -> io::Result<ColorShift> {
        let mut curve = || -> io::Result<Curve> {
            Ok(Curve {
                factors: self.three()?,
                end: self.f32()?,
            })
        };
        let (red, blue) = (curve()?, curve()?);
        let shift = ColorShift { red, blue };
        match shift.is_sound() {
            true => Ok(shift),
            false => Err(malformed("color shift")),
        }
    }

    /// Everything but the samples.
    fn sensor(&mut self) -> io::Result<Sensor> {
        let pixels = SensorBuf {
            width: self.u32()?,
            height: self.u32()?,
            rgb: Vec::new(),
        };
        let reduced = self.u32()?;
        let full_size = (self.u32()?, self.u32()?);
        let origin = (self.u32()?, self.u32()?);
        let orientation = self.u8()?;
        if !(1..=8).contains(&orientation) {
            return Err(malformed("reply"));
        }
        let multipliers = self.three()?;
        let cam_xyz = [self.three()?, self.three()?, self.three()?];
        let neutral_for = self.option(Self::three)?;
        let shift = self.shift()?;
        let is_usable = |m: &[f32; 3]| m.iter().all(|m| m.is_finite() && *m > 0.0);
        if !is_usable(&multipliers)
            || neutral_for.is_some_and(|m| !is_usable(&m))
            || !cam_xyz.as_flattened().iter().all(|v| v.is_finite())
        {
            return Err(malformed("colors"));
        }
        Ok(Sensor {
            pixels,
            origin,
            reduced,
            full_size,
            orientation,
            multipliers,
            neutral_for,
            shift,
            cam_xyz,
            as_shot: self.option(|f| Ok((f.f32()?, f.f32()?)))?,
            model: self.text()?,
            lens: self.text()?,
        })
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

    const SHIFT: ColorShift = ColorShift {
        red: Curve {
            factors: [4.0, 0.5, -3.0],
            end: 0.9,
        },
        blue: Curve {
            factors: [-2.0, 0.25, 1.5],
            end: 0.8,
        },
    };

    #[test]
    fn requests_arrive_as_sent() {
        let requests = [
            Request::Image {
                path: "/a/Été d'or.cr3".into(),
                want: Want::Preview { min_edge: 512 },
                modest: 25_000_000,
                allow_large: false,
            },
            Request::Image {
                path: "b".into(),
                want: Want::Full,
                modest: u64::MAX,
                allow_large: true,
            },
            Request::Metadata("c".into()),
            Request::Sensor {
                path: "d".into(),
                extent: Extent::Whole { min_edge: 2560 },
                allow_large: true,
            },
            Request::Sensor {
                path: "é".into(),
                extent: Extent::Part {
                    part: Frame {
                        left: 2,
                        top: 70_000,
                        width: 5120,
                        height: 1,
                    },
                    multipliers: [2.1, 1.0, 1.4],
                    aligns: true,
                },
                allow_large: false,
            },
            Request::Sensor {
                path: "e".into(),
                extent: Extent::WholeFor {
                    min_edge: 512,
                    multipliers: [1.9, 1.0, 0.7],
                    aligns: false,
                },
                allow_large: false,
            },
            Request::Sensor {
                path: "f".into(),
                extent: Extent::Nothing,
                allow_large: false,
            },
            Request::Ping,
            Request::Sharpness {
                path: "d".into(),
                modest: 30_000_000,
                allow_large: false,
            },
            Request::Sharpness {
                path: "e".into(),
                modest: u64::MAX,
                allow_large: true,
            },
            Request::Keep {
                path: "g".into(),
                stamp: FileStamp {
                    size: 1 << 40,
                    modified: UNIX_EPOCH + Duration::new(1_800_000_000, 123_456_789),
                },
            },
            Request::Keep {
                path: "h".into(),
                stamp: FileStamp {
                    size: 0,
                    modified: UNIX_EPOCH - Duration::new(5, 7),
                },
            },
            Request::Piece(Piece {
                by: 2,
                frame: Frame {
                    left: 2,
                    top: 70_000,
                    width: 1024,
                    height: 4,
                },
                multipliers: [1.9, 1.0, 1.5],
                shift: SHIFT,
            }),
            Request::Shift,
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

    /// A new kind has to be added here.
    #[test]
    fn no_number_stands_for_two_kinds_of_message() {
        let path = || PathBuf::from("a");
        let image = |want| Request::Image {
            path: path(),
            want,
            modest: 0,
            allow_large: false,
        };
        let sensor = |extent| Request::Sensor {
            path: path(),
            extent,
            allow_large: false,
        };
        let frame = Frame {
            left: 0,
            top: 0,
            width: 2,
            height: 2,
        };
        let multipliers = [1.0; 3];
        let requests = [
            image(Want::Preview { min_edge: 1 }),
            image(Want::Full),
            Request::Metadata(path()),
            Request::Ping,
            sensor(Extent::Whole { min_edge: 1 }),
            sensor(Extent::Part {
                part: frame,
                multipliers,
                aligns: false,
            }),
            sensor(Extent::WholeFor {
                min_edge: 1,
                multipliers,
                aligns: false,
            }),
            sensor(Extent::Nothing),
            Request::Sharpness {
                path: path(),
                modest: 0,
                allow_large: false,
            },
            Request::Keep {
                path: path(),
                stamp: FileStamp {
                    size: 1,
                    modified: UNIX_EPOCH,
                },
            },
            Request::Piece(Piece {
                by: 1,
                frame,
                multipliers,
                shift: ColorShift::default(),
            }),
            Request::Shift,
        ];
        // After the length and the number of the message.
        const KIND: usize = 12;
        for (number, request) in (0..).zip(&requests) {
            match request {
                Request::Image { .. } | Request::Metadata(_) | Request::Ping => {}
                Request::Sensor { .. } | Request::Sharpness { .. } => {}
                Request::Keep { .. } | Request::Piece(_) | Request::Shift => {}
            }
            let mut bytes = Vec::new();
            write_request(&mut bytes, 7, request).unwrap();
            assert_eq!(bytes[KIND], number, "{request:?}");
        }
        let replies = [
            Reply::Image(self::image()),
            Reply::Metadata(Box::new(metadata())),
            Reply::Failed(ImageError::NoPreview),
            Reply::Pong,
            Reply::Large(1),
            Reply::Sensor(Box::new(self::sensor(2, 2))),
            Reply::Sharpness(Sharpness::Sharp),
            Reply::Changed,
        ];
        for (number, reply) in (0..).zip(&replies) {
            match reply {
                Reply::Image(_) | Reply::Metadata(_) | Reply::Failed(_) | Reply::Pong => {}
                Reply::Large(_) | Reply::Sensor(_) | Reply::Sharpness(_) | Reply::Changed => {}
            }
            assert_eq!(sent(reply)[KIND], number, "{reply:?}");
        }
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
            read_reply(&mut &sent(&Reply::Large(9))[..]),
            Ok((7, Reply::Large(9)))
        ));
        assert!(matches!(
            read_reply(&mut &sent(&Reply::Changed)[..]),
            Ok((7, Reply::Changed))
        ));
    }

    /// Sensor data of a photo of this size, not reduced.
    fn sensor(width: u32, height: u32) -> Sensor {
        let count = width as usize * height as usize * 3;
        Sensor {
            pixels: SensorBuf {
                width,
                height,
                rgb: (0..count).map(|i| (i * 7919) as u16).collect(),
            },
            origin: (0, 0),
            reduced: 1,
            full_size: (width, height),
            orientation: 8,
            multipliers: [1.9, 1.0, 1.5],
            neutral_for: Some([1.7, 1.0, 1.6]),
            shift: SHIFT,
            cam_xyz: [[0.9, -0.2, -0.1], [-0.4, 1.2, 0.2], [0.0, 0.1, 0.6]],
            as_shot: Some((5200.0, 4.5)),
            model: "Caméra".into(),
            lens: "Lens".into(),
        }
    }

    #[track_caller]
    fn assert_arrives(sensor: Sensor) {
        let mut bytes = sent(&Reply::Sensor(Box::new(sensor.clone())));
        // Nothing of the next message is taken.
        bytes.extend(sent(&Reply::Pong));
        let mut from = &bytes[..];
        let Ok((7, Reply::Sensor(got))) = read_reply(&mut from) else {
            panic!("expected sensor data");
        };
        assert!(*got == sensor);
        assert!(matches!(read_reply(&mut from), Ok((7, Reply::Pong))));
    }

    #[test]
    fn sensor_data_arrives_as_sent() {
        assert_arrives(sensor(5, 3));
        assert_arrives(Sensor {
            reduced: 4,
            full_size: (21, 15),
            as_shot: None,
            ..sensor(5, 3)
        });
        assert_arrives(Sensor {
            origin: (100, 6),
            full_size: (105, 9),
            ..sensor(5, 3)
        });
        // A part of a reduced photo.
        assert_arrives(Sensor {
            origin: (100, 6),
            reduced: 2,
            full_size: (111, 13),
            ..sensor(5, 3)
        });
        // Longer than is sent at once.
        assert_arrives(sensor(301, 211));
    }

    #[test]
    fn sensor_data_may_have_no_pixels_if_it_says_so() {
        let nothing = Sensor {
            pixels: SensorBuf::default(),
            reduced: 0,
            neutral_for: None,
            ..sensor(5, 3)
        };
        assert_arrives(nothing.clone());
        let wrong = Sensor {
            reduced: 0,
            ..sensor(5, 3)
        };
        let reply = Reply::Sensor(Box::new(wrong));
        assert!(write_reply(&mut Vec::new(), 7, &reply).is_err());
    }

    #[test]
    fn the_pixels_of_sensor_data_may_exceed_the_reply_limit() {
        let large = sensor(4000, 3000);
        assert!(large.pixels.rgb.len() * 2 > MAX_REPLY);
        assert_arrives(large);
    }

    #[test]
    fn sensor_data_of_a_wrong_size_is_refused() {
        let good = sensor(4, 4);
        let mut short = good.clone();
        short.pixels.rgb.pop();
        let odd = Sensor {
            reduced: 3,
            full_size: (12, 12),
            ..good.clone()
        };
        for wrong in [short, odd] {
            let reply = Reply::Sensor(Box::new(wrong));
            assert!(write_reply(&mut Vec::new(), 7, &reply).is_err());
        }
        let bytes = sent(&Reply::Sensor(Box::new(good)));
        let refused = |changes: &[(usize, u32)]| {
            let mut bytes = bytes.clone();
            for &(number, value) in changes {
                let at = 13 + number * 4;
                bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
            let err = read_reply(&mut &bytes[..]).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{changes:?}");
        };
        // More than the photo has, and one that does not go with it.
        refused(&[(1, 5)]);
        refused(&[(2, 2)]);
        refused(&[(2, 0)]);
        // A part that reaches out of the photo or starts at an odd place.
        refused(&[(5, 2)]);
        refused(&[(6, 2)]);
        refused(&[(5, u32::MAX - 1)]);
        refused(&[(5, 1), (0, 2)]);
        // The same with squares of 2 x 2, or of 4 x 4 at an odd place for them.
        refused(&[(2, 2), (0, 2), (1, 2), (5, 2), (3, 5), (4, 5)]);
        refused(&[(2, 4), (0, 1), (1, 1), (5, 2), (3, 8), (4, 8)]);
        // Consistent, but nothing or more than any image.
        refused(&[(0, 0), (3, 0)]);
        refused(&[(0, 20_000), (3, 20_000), (1, 20_000), (4, 20_000)]);
        refused(&[(0, u32::MAX), (3, u32::MAX), (1, u32::MAX), (4, u32::MAX)]);
    }

    #[test]
    fn sensor_data_without_usable_colors_is_refused() {
        let mut colors = Vec::new();
        for wrong in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            for channel in 0..3 {
                let mut sensor = sensor(2, 2);
                sensor.multipliers[channel] = wrong;
                colors.push(sensor.clone());
                sensor.multipliers[channel] = 1.0;
                let mut neutral_for = [1.0; 3];
                neutral_for[channel] = wrong;
                sensor.neutral_for = Some(neutral_for);
                colors.push(sensor);
            }
        }
        for wrong in [f32::NAN, f32::NEG_INFINITY] {
            let mut sensor = sensor(2, 2);
            sensor.cam_xyz[2][1] = wrong;
            colors.push(sensor);
        }
        // Nor would a shift of more than is ever measured make sense.
        for wrong in [f32::NAN, f32::INFINITY, 5.0] {
            let mut sensor = sensor(2, 2);
            sensor.shift.blue.factors = [wrong, 0.0, 0.0];
            colors.push(sensor);
        }
        for sensor in colors {
            let bytes = sent(&Reply::Sensor(Box::new(sensor)));
            let err = read_reply(&mut &bytes[..]).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }
    }

    /// Only sensor data and images have pixels beyond the counted part.
    #[test]
    fn other_replies_keep_their_limit() {
        let mut bytes = (MAX_REPLY as u32 + 1).to_le_bytes().to_vec();
        bytes.extend(7u64.to_le_bytes());
        for code in 0..8 {
            bytes.truncate(12);
            bytes.push(code);
            let err = read_reply(&mut (&bytes[..]).chain(io::repeat(0))).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }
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
            Reply::Sensor(Box::new(sensor(3, 2))),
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
