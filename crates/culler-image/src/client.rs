//! The app's side: a pool of helper processes.

use crate::protocol::{
    Reply, Request, SPENT, TOO_LARGE_STATUS, check_request, read_reply, write_request,
};
use crate::sensor::Extent;
use crate::{Decoded, Frame, ImageError, Metadata, Sensor, Sharpness, Want};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How many large images may be decoded at once. Each can take gigabytes.
const MAX_LARGE: usize = 2;
const TIME_LIMIT: Duration = Duration::from_secs(60);
/// How long a new helper may take to answer at all.
const START_LIMIT: Duration = Duration::from_secs(5);
/// Names the folder that libheif loads plug-ins from.
const PLUG_INS: &str = "LIBHEIF_PLUGIN_PATH";
/// How the threads of LLVM's OpenMP library wait for each other.
const LOCK_KIND: &str = "KMP_LOCK_KIND";

/// Decodes photos in helper processes, which are started when first needed and
/// replaced when they crash or take too long.
///
/// Each helper works on one file at a time and may use every core for it.
pub struct DecoderPool {
    starter: Starter,
    time_limit: Duration,
    /// One place for each worker; empty if its helper is not running.
    idle: Shared<Vec<Option<Helper>>>,
    /// For full-size images, and for others that take much memory.
    large_permits: Shared<usize>,
}

/// What [`DecoderPool::modest_image`] gives.
#[derive(Debug, PartialEq)]
pub enum Modest {
    Image(Decoded),
    /// Decoding takes about so many bytes. Beyond `LARGE_IMAGE`, only `image` does
    /// it.
    Needs(u64),
}

/// What [`DecoderPool::modest_sharpness`] gives.
#[derive(Debug, PartialEq)]
pub enum Measured {
    Sharpness(Sharpness),
    /// As for an image.
    Needs(u64),
}

impl DecoderPool {
    /// `helper` is the `culler-decoder` program.
    pub fn new(helper: PathBuf, workers: usize) -> Self {
        Self {
            starter: Starter {
                program: helper,
                time_limit: START_LIMIT,
            },
            time_limit: TIME_LIMIT,
            idle: Shared::new((0..workers.max(1)).map(|_| None).collect()),
            large_permits: Shared::new(MAX_LARGE),
        }
    }

    /// Changes how long one request may take, normally 60 seconds.
    pub fn with_time_limit(mut self, limit: Duration) -> Self {
        self.time_limit = limit;
        self
    }

    /// Changes how long a new helper may take to answer, normally 5 seconds.
    #[doc(hidden)]
    pub fn with_start_limit(mut self, limit: Duration) -> Self {
        self.starter.time_limit = limit;
        self
    }

    /// What starts helpers, and how long one request may take.
    pub(crate) fn for_kept(&self) -> (Starter, Duration) {
        (self.starter.clone(), self.time_limit)
    }

    /// Decodes a photo. Blocks, so call it from worker threads.
    pub fn image(&self, path: &Path, want: Want) -> Result<Decoded, ImageError> {
        if want != Want::Full
            && let Modest::Image(image) = self.modest_image(path, want, u64::MAX)?
        {
            return Ok(image);
        }
        // No worker is held while waiting here, so others can go on.
        let _permit = self.large_permit();
        match self.try_image(path, want, true, u64::MAX)? {
            Modest::Image(image) => Ok(image),
            Modest::Needs(_) => Err(wrong_reply()),
        }
    }

    /// Like `image`, but does not decode if that would take more than `most` bytes,
    /// or so much that it could have to wait for others.
    pub fn modest_image(&self, path: &Path, want: Want, most: u64) -> Result<Modest, ImageError> {
        self.try_image(path, want, false, most)
    }

    fn try_image(
        &self,
        path: &Path,
        want: Want,
        allow_large: bool,
        modest: u64,
    ) -> Result<Modest, ImageError> {
        let request = Request::Image {
            path: path.into(),
            want,
            allow_large,
            modest,
        };
        match self.ask(&request)? {
            Reply::Image(image) => Ok(Modest::Image(image)),
            Reply::Large(bytes) => Ok(Modest::Needs(bytes)),
            Reply::Failed(err) => Err(err),
            _ => Err(wrong_reply()),
        }
    }

    /// Reads a photo's metadata. Blocks, so call it from worker threads.
    pub fn metadata(&self, path: &Path) -> Result<Metadata, ImageError> {
        match self.ask(&Request::Metadata(path.into()))? {
            Reply::Metadata(metadata) => Ok(*metadata),
            Reply::Failed(err) => Err(err),
            _ => Err(wrong_reply()),
        }
    }

    /// Measures how sharp the photo is where the camera focused. Blocks, so call
    /// it from worker threads.
    pub fn sharpness(&self, path: &Path) -> Result<Sharpness, ImageError> {
        if let Measured::Sharpness(sharpness) = self.modest_sharpness(path, u64::MAX)? {
            return Ok(sharpness);
        }
        let _permit = self.large_permit();
        match self.try_sharpness(path, true, u64::MAX)? {
            Measured::Sharpness(sharpness) => Ok(sharpness),
            Measured::Needs(_) => Err(wrong_reply()),
        }
    }

    /// Like `sharpness`, but within `most` bytes, as `modest_image`.
    pub fn modest_sharpness(&self, path: &Path, most: u64) -> Result<Measured, ImageError> {
        self.try_sharpness(path, false, most)
    }

    fn try_sharpness(
        &self,
        path: &Path,
        allow_large: bool,
        modest: u64,
    ) -> Result<Measured, ImageError> {
        let request = Request::Sharpness {
            path: path.into(),
            allow_large,
            modest,
        };
        match self.ask(&request)? {
            Reply::Sharpness(sharpness) => Ok(Measured::Sharpness(sharpness)),
            Reply::Large(bytes) => Ok(Measured::Needs(bytes)),
            Reply::Failed(err) => Err(err),
            _ => Err(wrong_reply()),
        }
    }

    /// Reads what the sensor of a RAW photo measured. `min_edge` is for the
    /// long edge of the whole photo, before any crop: the data is reduced by
    /// the largest even number that keeps it, and at least by 2. Blocks, so
    /// call it from worker threads.
    ///
    /// `Unsupported` for everything that is not a RAW photo with the usual
    /// mosaic of 2 x 2 colors, or whose colors are not known.
    ///
    /// Only the largest photos wait for one of the permits for large images.
    /// Most RAW files take none, so the caller must see to it that no more
    /// than two are read at once.
    pub fn sensor(&self, path: &Path, min_edge: u32) -> Result<Sensor, ImageError> {
        self.read_sensor(path, Extent::Whole { min_edge })
    }

    /// The same, but clipped highlights are made neutral for the white balance
    /// that the photo will get, before they are averaged with what is around
    /// them. Without that, small dark things on clipped white get its tint.
    ///
    /// All colors of a pixel are at the same place, and if it `aligns` also without
    /// what the lens has shifted: see [`Sensor::shift`].
    pub fn sensor_for(
        &self,
        path: &Path,
        min_edge: u32,
        multipliers: [f32; 3],
        aligns: bool,
    ) -> Result<Sensor, ImageError> {
        let extent = Extent::WholeFor {
            min_edge,
            multipliers,
            aligns,
        };
        self.read_sensor(path, extent)
    }

    /// Everything that `sensor` says except for the pixels, which takes only a
    /// moment. Whether there is a usual mosaic turns out when they are read.
    pub fn sensor_colors(&self, path: &Path) -> Result<Sensor, ImageError> {
        self.read_sensor(path, Extent::Nothing)
    }

    /// The same as `sensor_for` for every sensor pixel in a part of the photo,
    /// unrotated and counted from its corner. The colors that each pixel lacks are
    /// filled in.
    ///
    /// Fails if the part is not inside the photo, does not start on even
    /// numbers, or has more than [`crate::MAX_SENSOR_PART`] pixels.
    pub fn sensor_part(
        &self,
        path: &Path,
        part: Frame,
        multipliers: [f32; 3],
        aligns: bool,
    ) -> Result<Sensor, ImageError> {
        let extent = Extent::Part {
            part,
            multipliers,
            aligns,
        };
        self.read_sensor(path, extent)
    }

    fn read_sensor(&self, path: &Path, extent: Extent) -> Result<Sensor, ImageError> {
        if let Some(sensor) = self.try_sensor(path, extent, false)? {
            return Ok(sensor);
        }
        // No worker is held while waiting here, so others can go on.
        let _permit = self.large_permit();
        let sensor = self.try_sensor(path, extent, true)?;
        sensor.ok_or_else(wrong_reply)
    }

    /// `None` if it needs the permission for large images.
    fn try_sensor(
        &self,
        path: &Path,
        extent: Extent,
        allow_large: bool,
    ) -> Result<Option<Sensor>, ImageError> {
        let request = Request::Sensor {
            path: path.into(),
            extent,
            allow_large,
        };
        match self.ask(&request)? {
            Reply::Sensor(sensor) if extent.is_answer(&sensor) => Ok(Some(*sensor)),
            Reply::Large(_) => Ok(None),
            Reply::Failed(err) => Err(err),
            _ => Err(wrong_reply()),
        }
    }

    fn large_permit(&self) -> impl Drop {
        let mut permits = self.large_permits.wait_until(|permits| *permits > 0);
        *permits -= 1;
        OnDrop(|| self.large_permits.change(|permits| *permits += 1))
    }

    fn ask(&self, request: &Request) -> Result<Reply, ImageError> {
        check_request(request)?;
        let mut worker = Worker {
            helper: self
                .idle
                .wait_until(|idle| !idle.is_empty())
                .pop()
                .flatten(),
            pool: self,
        };
        // Starts over once if the helper was gone before it got the request,
        // for example because memory ran out while it was idle.
        let first = self.ask_worker(&mut worker, request)?;
        let reply = match first {
            Some(reply) => Some(reply),
            None => self.ask_worker(&mut worker, request)?,
        };
        reply.ok_or_else(|| ImageError::Decoder("it stops before it gets a request".into()))
    }

    /// `None` if the request did not reach the helper.
    fn ask_worker(
        &self,
        worker: &mut Worker,
        request: &Request,
    ) -> Result<Option<Reply>, ImageError> {
        let mut helper = match worker.helper.take() {
            Some(helper) => helper,
            None => self.starter.start(None)?,
        };
        let failure = match helper.ask(request, self.time_limit, None) {
            Ok(reply) => {
                if !helper.is_spent {
                    worker.helper = Some(helper);
                }
                return Ok(Some(reply));
            }
            Err(failure) => failure,
        };
        // Every helper has answered before, so this is about the file.
        let status = helper.end_status(&failure);
        let why = describe(&failure, status);
        match failure {
            Failure::NotSent(_) => Ok(None),
            Failure::TooLong => Err(io::Error::new(io::ErrorKind::TimedOut, why).into()),
            Failure::NoReply(_) if status.and_then(|s| s.code()) == Some(TOO_LARGE_STATUS) => Err(
                ImageError::Unsupported("the photo is too large to open".into()),
            ),
            Failure::NoReply(_) => Err(ImageError::Crashed(why)),
        }
    }
}

/// Starts helpers.
#[derive(Clone)]
pub(crate) struct Starter {
    program: PathBuf,
    /// How long a new helper may take to answer at all.
    time_limit: Duration,
}

impl Starter {
    /// Starts a helper and sees whether it works. `ending` can end it from now on.
    pub fn start(&self, ending: Option<&Ending>) -> Result<Helper, ImageError> {
        let mut helper = Helper::start(&self.program).map_err(|err| {
            let program = self.program.display();
            ImageError::Decoder(format!("cannot start {program}: {err}"))
        })?;
        if let Some(ending) = ending {
            ending.watch_over(&helper);
        }
        match helper.ask(&Request::Ping, self.time_limit, ending) {
            Ok(Reply::Pong) => Ok(helper),
            Ok(_) => Err(wrong_reply()),
            Err(Failure::TooLong) => Err(ImageError::Decoder("it does not answer".into())),
            Err(failure) => {
                let status = helper.end_status(&failure);
                Err(ImageError::Decoder(describe(&failure, status)))
            }
        }
    }
}

/// Ends a helper from another thread, without waiting for what it does.
#[derive(Default)]
pub(crate) struct Ending {
    has_ended: AtomicBool,
    process: Mutex<Option<Process>>,
}

impl Ending {
    pub fn end(&self) {
        self.has_ended.store(true, Ordering::SeqCst);
        self.process().take();
    }

    pub fn has_ended(&self) -> bool {
        self.has_ended.load(Ordering::SeqCst)
    }

    fn watch_over(&self, helper: &Helper) {
        *self.process() = Some(helper.process.clone());
        // If the end came before this, it has not seen the process.
        if self.has_ended() {
            self.process().take();
        }
    }

    fn process(&self) -> MutexGuard<'_, Option<Process>> {
        self.process.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) fn wrong_reply() -> ImageError {
    ImageError::Decoder("it answered a different question".into())
}

/// One of the pool's places, given back when dropped.
struct Worker<'a> {
    /// Empty if no helper is running in this place.
    helper: Option<Helper>,
    pool: &'a DecoderPool,
}

impl Drop for Worker<'_> {
    fn drop(&mut self) {
        let helper = self.helper.take();
        self.pool.idle.change(|idle| idle.push(helper));
    }
}

pub(crate) enum Failure {
    NotSent(io::Error),
    /// The helper crashed or sent nonsense.
    NoReply(io::Error),
    TooLong,
}

/// A process that is killed as soon as one of its handles is dropped.
#[derive(Clone)]
struct Process {
    /// Present until then.
    child: Arc<Mutex<Option<Child>>>,
}

impl Process {
    fn new(child: Child) -> Process {
        Process {
            child: Arc::new(Mutex::new(Some(child))),
        }
    }

    /// Never held for long.
    fn child(&self) -> MutexGuard<'_, Option<Child>> {
        self.child.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let Some(mut child) = self.child().take() else {
            return;
        };
        let _ = child.kill();
        // A process stuck on a dead drive takes a while to go, even when
        // killed. Do not make the caller wait for it.
        let _ = std::thread::Builder::new()
            .name("decoder end".into())
            .spawn(move || child.wait());
    }
}

pub(crate) struct Helper {
    process: Process,
    requests: ChildStdin,
    replies: Receiver<io::Result<(u64, Reply)>>,
    last_id: u64,
    /// It asked to be replaced.
    is_spent: bool,
}

impl Helper {
    fn start(program: &Path) -> io::Result<Self> {
        // A program started while another's pipes are being set up could
        // inherit them, and would then hide the end of that stream.
        static STARTING: Mutex<()> = Mutex::new(());
        let starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
        let mut command = Command::new(program);
        // macOS sets what the bundle's Info.plist says only if it starts the
        // app itself.
        if program
            .parent()
            .is_some_and(|dir| dir.ends_with("Contents/MacOS"))
            && std::env::var_os(PLUG_INS).is_none()
        {
            command.env(PLUG_INS, "/var/empty");
        }
        // LibRaw unpacks Fujifilm's compressed files with OpenMP, and its threads read
        // the file in turn. By default they queue up for that. With more threads than
        // processors, as for two files at once, the next in the queue is often not
        // running, and the others burn time until it is. With this, whoever comes
        // first goes on. It changes speed only, so a library that does not know it
        // does no harm.
        if std::env::var_os(LOCK_KIND).is_none() {
            command.env(LOCK_KIND, "tas");
        }
        // The C library of Linux would keep more and more of what LibRaw frees. From
        // this size on, it asks the system for each block and gives it back.
        #[cfg(target_os = "linux")]
        command.env("MALLOC_MMAP_THRESHOLD_", "1048576");
        #[cfg(windows)]
        crate::windows::without_window(&mut command);
        let mut child = command
            // LibRaw takes and frees more than a gigabyte for a large photo.
            // macOS's allocator would keep that. Nothing depends on this: a
            // helper that keeps too much is replaced.
            .env("MallocLargeCache", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        drop(starting);
        #[cfg(windows)]
        crate::windows::end_with_us(&child);
        let requests = child.stdin.take().expect("stdin is piped");
        let mut output = child.stdout.take().expect("stdout is piped");
        let process = Process::new(child);
        // A thread reads the replies, because reading a pipe has no time
        // limit. It holds one reply at most, and ends with the helper.
        let (sender, replies) = sync_channel(0);
        std::thread::Builder::new()
            .name("decoder replies".into())
            .spawn(move || {
                loop {
                    let reply = read_reply(&mut output);
                    let is_last = reply.is_err();
                    if sender.send(reply).is_err() || is_last {
                        break;
                    }
                }
            })?;
        Ok(Self {
            process,
            requests,
            replies,
            last_id: 0,
            is_spent: false,
        })
    }

    /// Gives up once `ending` has ended the helper, even if its process hangs on.
    pub fn ask(
        &mut self,
        request: &Request,
        time_limit: Duration,
        ending: Option<&Ending>,
    ) -> Result<Reply, Failure> {
        self.last_id += 1;
        write_request(&mut self.requests, self.last_id, request).map_err(Failure::NotSent)?;
        match self.reply(time_limit, ending) {
            Ok(Ok((id, reply))) if id & !SPENT == self.last_id => {
                self.is_spent = id & SPENT != 0;
                Ok(reply)
            }
            Ok(Ok(_)) => Err(Failure::NoReply(io::ErrorKind::InvalidData.into())),
            Ok(Err(err)) => Err(Failure::NoReply(err)),
            Err(RecvTimeoutError::Timeout) => Err(Failure::TooLong),
            Err(RecvTimeoutError::Disconnected) => {
                Err(Failure::NoReply(io::ErrorKind::UnexpectedEof.into()))
            }
        }
    }

    fn reply(
        &self,
        time_limit: Duration,
        ending: Option<&Ending>,
    ) -> Result<io::Result<(u64, Reply)>, RecvTimeoutError> {
        const LOOK_AFTER: Duration = Duration::from_millis(20);
        let Some(ending) = ending else {
            return self.replies.recv_timeout(time_limit);
        };
        let start = Instant::now();
        loop {
            let left = time_limit.saturating_sub(start.elapsed());
            let reply = self.replies.recv_timeout(left.min(LOOK_AFTER));
            let is_over = ending.has_ended() || left <= LOOK_AFTER;
            if is_over || !matches!(reply, Err(RecvTimeoutError::Timeout)) {
                return reply;
            }
        }
    }

    /// How the process ended, if it did.
    pub fn end_status(&mut self, failure: &Failure) -> Option<ExitStatus> {
        let (Failure::NotSent(err) | Failure::NoReply(err)) = failure else {
            return None;
        };
        if err.kind() == io::ErrorKind::InvalidData {
            return None;
        }
        // The stream ends a moment before the process does.
        for _ in 0..50 {
            if let Ok(Some(status)) = self.process.child().as_mut()?.try_wait() {
                return Some(status);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }
}

pub(crate) fn describe(failure: &Failure, status: Option<ExitStatus>) -> String {
    match (failure, status) {
        (Failure::TooLong, _) => "decoding took too long".into(),
        (_, Some(status)) => format!("it stopped with {status}"),
        (Failure::NotSent(err) | Failure::NoReply(err), None) => match err.kind() {
            io::ErrorKind::InvalidData => "it sent an answer that makes no sense".into(),
            _ => format!("it stopped answering ({err})"),
        },
    }
}

/// A value that threads can wait on.
struct Shared<T> {
    value: Mutex<T>,
    changed: Condvar,
}

impl<T> Shared<T> {
    fn new(value: T) -> Self {
        Self {
            value: Mutex::new(value),
            changed: Condvar::new(),
        }
    }

    fn wait_until(&self, is_ready: impl Fn(&T) -> bool) -> MutexGuard<'_, T> {
        let value = self.value.lock().unwrap_or_else(PoisonError::into_inner);
        self.changed
            .wait_while(value, |value| !is_ready(value))
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut T)) {
        change(&mut self.value.lock().unwrap_or_else(PoisonError::into_inner));
        self.changed.notify_one();
    }
}

struct OnDrop<F: Fn()>(F);

impl<F: Fn()> Drop for OnDrop<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}
