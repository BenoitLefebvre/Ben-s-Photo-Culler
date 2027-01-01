//! The app's side of a RAW photo that stays in memory while it is looked at
//! closely, in a helper process of its own.

use crate::client::{Ending, Failure, Helper, Starter, describe, wrong_reply};
use crate::protocol::{Reply, Request, TOO_LARGE_STATUS, check_request};
use crate::sensor::{FileStamp, Piece, check_piece};
use crate::{ColorShift, DecoderPool, Frame, ImageError, Sensor};
use std::io;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// A piece reads no file, so it is quick or it hangs.
const PIECE_LIMIT: Duration = Duration::from_secs(10);
/// How often the helper may crash. It is started again until then.
const MAX_CRASHES: u32 = 2;

/// The sensor data of one RAW photo, kept unpacked in a helper of its own, which
/// gives pieces of it quickly. About 2.2 bytes for each pixel of the photo.
///
/// Making one does nothing yet. [`Self::keep`] and [`Self::piece`] block, so they
/// are for worker threads. Everything else returns at once. The helper ends with
/// [`Self::end`], or when this is dropped.
pub struct KeptRaw {
    starter: Starter,
    keep_limit: Duration,
    piece_limit: Duration,
    stamp: FileStamp,
    /// Where the photo is now.
    path: Mutex<PathBuf>,
    /// Locked for as long as the helper works.
    link: Mutex<Link>,
    ending: Ending,
}

#[derive(Default)]
struct Link {
    /// With what it said about the photo it keeps.
    helper: Option<(Helper, Sensor)>,
    crashes: u32,
}

/// Why there is no answer from a [`KeptRaw`].
#[derive(Debug)]
pub enum KeepError {
    /// It was ended, so nobody waits for the answer.
    Ended,
    /// The file is not, or no longer, as it was said to be.
    Changed,
    Failed(ImageError),
}

impl From<ImageError> for KeepError {
    fn from(err: ImageError) -> Self {
        KeepError::Failed(err)
    }
}

impl KeptRaw {
    /// Uses the helper program of the pool, but none of its places. `stamp` is how
    /// the file was when the app looked at it last.
    pub fn new(pool: &DecoderPool, path: PathBuf, stamp: FileStamp) -> KeptRaw {
        let (starter, time_limit) = pool.for_kept();
        KeptRaw {
            starter,
            keep_limit: time_limit,
            piece_limit: time_limit.min(PIECE_LIMIT),
            stamp,
            path: Mutex::new(path),
            link: Mutex::default(),
            ending: Ending::default(),
        }
    }

    /// Which file this is of. Its pieces are not for any other.
    pub fn stamp(&self) -> FileStamp {
        self.stamp
    }

    /// Tells where the photo is after it was moved. It is read again only if the
    /// helper crashes.
    pub fn moved_to(&self, path: PathBuf) {
        *self.path.lock().unwrap_or_else(PoisonError::into_inner) = path;
    }

    /// Ends the helper at once. Whoever waits for an answer gets
    /// [`KeepError::Ended`] within 0.1 seconds, and no helper is started again.
    pub fn end(&self) {
        self.ending.end();
    }

    /// Unpacks the photo if that is not done yet, and says about it what
    /// [`DecoderPool::sensor_colors`] says.
    ///
    /// Only crashes are counted. After any other failure, each call starts a helper
    /// again, since a drive may have come back: whoever asks must remember what
    /// failed.
    pub fn keep(&self) -> Result<Sensor, KeepError> {
        self.work(|_, about, _| Ok(about.clone()))
    }

    /// A part of the photo for this white balance: every pixel, with its colors
    /// filled in along edges, if `by` is 1, or averages of `by` x `by`. `frame` is
    /// in sensor pixels and must start on even numbers and consist of whole
    /// squares; see also [`crate::MAX_PIECE`]. Unpacks the photo if necessary.
    ///
    /// `shift` is what the lens has shifted, which is taken away: the one of
    /// [`Self::color_shift`], or nothing.
    pub fn piece(
        &self,
        frame: Frame,
        by: u32,
        multipliers: [f32; 3],
        shift: &ColorShift,
    ) -> Result<Sensor, KeepError> {
        self.pieces(&[frame], by, multipliers, shift)?
            .pop()
            .ok_or_else(|| wrong_reply().into())
    }

    /// Several, one after the other.
    pub fn pieces(
        &self,
        frames: &[Frame],
        by: u32,
        multipliers: [f32; 3],
        shift: &ColorShift,
    ) -> Result<Vec<Sensor>, KeepError> {
        self.work(|helper, about, ending| {
            let mut pieces = Vec::new();
            for &frame in frames {
                let piece = Piece {
                    by,
                    frame,
                    multipliers,
                    shift: *shift,
                };
                check_piece(&piece, about.full_size).map_err(Trouble::Final)?;
                let request = Request::Piece(piece);
                match ask(helper, &request, self.piece_limit, ending)? {
                    Reply::Sensor(sensor) if is_answer(&sensor, about, &piece) => {
                        pieces.push(*sensor);
                    }
                    Reply::Failed(err) => return Err(Trouble::Final(err)),
                    _ => return Err(Trouble::Crash(wrong_reply())),
                }
            }
            Ok(pieces)
        })
    }

    /// How far the lens shifts colors, measured in all of the photo. The same as
    /// [`DecoderPool::sensor_for`] finds, which takes a moment less if it is at hand.
    pub fn color_shift(&self) -> Result<ColorShift, KeepError> {
        self.work(|helper, about, ending| {
            match ask(helper, &Request::Shift, self.piece_limit, ending)? {
                Reply::Sensor(found)
                    if found.reduced == 0 && found.full_size == about.full_size =>
                {
                    Ok(found.shift)
                }
                Reply::Failed(err) => Err(Trouble::Final(err)),
                _ => Err(Trouble::Crash(wrong_reply())),
            }
        })
    }

    /// Does something with a helper that keeps the photo, and once more if that
    /// one crashes.
    fn work<T>(
        &self,
        job: impl Fn(&mut Helper, &Sensor, &Ending) -> Result<T, Trouble>,
    ) -> Result<T, KeepError> {
        let mut link = self.link.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if self.ending.has_ended() {
                return Err(KeepError::Ended);
            }
            if link.crashes >= MAX_CRASHES {
                let why = "it has crashed too often with this photo";
                return Err(ImageError::Crashed(why.into()).into());
            }
            let result = match &mut link.helper {
                Some((helper, about)) => job(helper, about, &self.ending),
                None => match self.start() {
                    Ok(new) => {
                        link.helper = Some(new);
                        continue;
                    }
                    Err(trouble) => Err(trouble),
                },
            };
            let trouble = match result {
                Ok(result) => return Ok(result),
                Err(trouble) => trouble,
            };
            if self.ending.has_ended() {
                return Err(KeepError::Ended);
            }
            match trouble {
                Trouble::Final(err) => return Err(err.into()),
                Trouble::Ended(err) => {
                    link.helper = None;
                    return Err(err.into());
                }
                Trouble::Changed => return Err(KeepError::Changed),
                Trouble::Crash(err) => {
                    link.helper = None;
                    link.crashes += 1;
                    if link.crashes >= MAX_CRASHES {
                        return Err(err.into());
                    }
                }
            }
        }
    }

    /// Starts a helper and has it unpack the photo.
    fn start(&self) -> Result<(Helper, Sensor), Trouble> {
        let path = self.path.lock().unwrap_or_else(PoisonError::into_inner);
        let request = Request::Keep {
            path: path.clone(),
            stamp: self.stamp,
        };
        drop(path);
        check_request(&request).map_err(|err| Trouble::Final(err.into()))?;
        let start = self.starter.start(Some(&self.ending));
        let mut helper = start.map_err(Trouble::Final)?;
        match ask(&mut helper, &request, self.keep_limit, &self.ending) {
            Ok(Reply::Sensor(about)) if about.reduced == 0 => Ok((helper, *about)),
            Ok(Reply::Failed(err)) => Err(Trouble::Final(err)),
            Ok(Reply::Changed) => Err(Trouble::Changed),
            Ok(_) => Err(Trouble::Crash(wrong_reply())),
            // A drive that does not answer will not do so the next time either.
            Err(Trouble::Crash(ImageError::Io(err))) => Err(Trouble::Final(err.into())),
            Err(trouble) => Err(trouble),
        }
    }
}

enum Trouble {
    /// Asking again would not help.
    Final(ImageError),
    /// The same, and the helper is gone.
    Ended(ImageError),
    Changed,
    /// The helper is of no more use, but another may be.
    Crash(ImageError),
}

fn ask(
    helper: &mut Helper,
    request: &Request,
    time_limit: Duration,
    ending: &Ending,
) -> Result<Reply, Trouble> {
    let failure = match helper.ask(request, time_limit, Some(ending)) {
        Ok(reply) => return Ok(reply),
        Err(failure) => failure,
    };
    if ending.has_ended() {
        // What it says is not used.
        return Err(Trouble::Crash(wrong_reply()));
    }
    let status = helper.end_status(&failure);
    let why = describe(&failure, status);
    Err(match failure {
        Failure::TooLong => Trouble::Crash(io::Error::new(io::ErrorKind::TimedOut, why).into()),
        _ if status.and_then(|s| s.code()) == Some(TOO_LARGE_STATUS) => Trouble::Ended(
            ImageError::Unsupported("the photo is too large to open".into()),
        ),
        _ => Trouble::Crash(ImageError::Crashed(why)),
    })
}

/// Whether this is the piece that was asked for, of the photo that is kept.
fn is_answer(sensor: &Sensor, about: &Sensor, piece: &Piece) -> bool {
    let Piece { by, frame, .. } = *piece;
    sensor.reduced == by
        && sensor.shift == piece.shift
        && sensor.full_size == about.full_size
        && sensor.origin == (frame.left, frame.top)
        && (sensor.pixels.width, sensor.pixels.height) == (frame.width / by, frame.height / by)
}
