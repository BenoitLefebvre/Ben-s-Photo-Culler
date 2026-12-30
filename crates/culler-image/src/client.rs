//! The app's side: a pool of helper processes.

use crate::protocol::{Reply, Request, read_reply, write_request};
use crate::{Decoded, ImageError, Metadata, Want};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How many full-size images may be decoded at once. Each can take gigabytes.
const MAX_FULL: usize = 2;
const TIME_LIMIT: Duration = Duration::from_secs(60);

/// Decodes photos in helper processes, which are started when first needed and
/// replaced when they crash or take too long.
///
/// Each helper works on one file at a time and may use every core for it.
pub struct DecoderPool {
    program: PathBuf,
    time_limit: Duration,
    /// One place for each worker; empty if its helper is not running.
    idle: Shared<Vec<Option<Helper>>>,
    full_permits: Shared<usize>,
}

impl DecoderPool {
    /// `helper` is the `culler-decoder` program.
    pub fn new(helper: PathBuf, workers: usize) -> Self {
        Self {
            program: helper,
            time_limit: TIME_LIMIT,
            idle: Shared::new((0..workers.max(1)).map(|_| None).collect()),
            full_permits: Shared::new(MAX_FULL),
        }
    }

    /// Changes how long one request may take, normally 60 seconds.
    pub fn with_time_limit(mut self, limit: Duration) -> Self {
        self.time_limit = limit;
        self
    }

    /// Decodes a photo. Blocks, so call it from worker threads.
    pub fn image(&self, path: &Path, want: Want) -> Result<Decoded, ImageError> {
        // Taken before a worker, so that waiting here keeps none from others.
        let _permit = (want == Want::Full).then(|| self.full_permit());
        match self.ask(&Request::Image(path.into(), want))? {
            Reply::Image(image) => Ok(image),
            Reply::Failed(err) => Err(err),
            Reply::Metadata(_) => Err(wrong_reply()),
        }
    }

    /// Reads a photo's metadata. Blocks, so call it from worker threads.
    pub fn metadata(&self, path: &Path) -> Result<Metadata, ImageError> {
        match self.ask(&Request::Metadata(path.into()))? {
            Reply::Metadata(metadata) => Ok(*metadata),
            Reply::Failed(err) => Err(err),
            Reply::Image(_) => Err(wrong_reply()),
        }
    }

    fn full_permit(&self) -> impl Drop {
        let mut permits = self.full_permits.wait_until(|permits| *permits > 0);
        *permits -= 1;
        OnDrop(|| self.full_permits.change(|permits| *permits += 1))
    }

    fn ask(&self, request: &Request) -> Result<Reply, ImageError> {
        let mut place = self
            .idle
            .wait_until(|idle| !idle.is_empty())
            .pop()
            .expect("waited for a free worker");
        let result = self.ask_helper(&mut place, request);
        self.idle.change(|idle| idle.push(place));
        result
    }

    /// Leaves `place` empty if its helper cannot be used again.
    fn ask_helper(
        &self,
        place: &mut Option<Helper>,
        request: &Request,
    ) -> Result<Reply, ImageError> {
        // A helper may have died since its last request, for example because
        // memory ran out. That is not this file's fault, so try a new one.
        if let Some(helper) = place {
            match helper.ask(request, self.time_limit) {
                Ok(reply) => return Ok(reply),
                Err(Failure::NotSent(_)) => *place = None,
                Err(failure) => {
                    *place = None;
                    return Err(failure.into());
                }
            }
        }
        let helper = place.insert(Helper::start(&self.program)?);
        helper.ask(request, self.time_limit).map_err(|failure| {
            *place = None;
            failure.into()
        })
    }
}

fn wrong_reply() -> ImageError {
    ImageError::Corrupt("the decoder answered a different question".into())
}

enum Failure {
    NotSent(io::Error),
    /// The helper crashed or sent nonsense.
    NoReply(io::Error),
    TooLong,
}

impl From<Failure> for ImageError {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::NotSent(err) if err.kind() == io::ErrorKind::InvalidFilename => Self::Io(err),
            Failure::NotSent(err) | Failure::NoReply(err) => {
                Self::Corrupt(format!("the decoder failed on this file ({err})"))
            }
            Failure::TooLong => Self::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                "decoding took too long",
            )),
        }
    }
}

struct Helper {
    /// Present until dropped.
    child: Option<Child>,
    requests: ChildStdin,
    replies: Receiver<io::Result<(u64, Reply)>>,
    last_id: u64,
}

impl Helper {
    fn start(program: &Path) -> io::Result<Self> {
        // A program started while another's pipes are being set up could
        // inherit them, and would then hide the end of that stream.
        static STARTING: Mutex<()> = Mutex::new(());
        let starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
        let mut child = Command::new(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        drop(starting);
        let requests = child.stdin.take().expect("stdin is piped");
        let mut output = child.stdout.take().expect("stdout is piped");
        // A thread reads the replies, because reading a pipe has no time
        // limit. It holds one reply at most, and ends with the helper.
        let (sender, replies) = sync_channel(0);
        std::thread::spawn(move || {
            loop {
                let reply = read_reply(&mut output);
                let is_last = reply.is_err();
                if sender.send(reply).is_err() || is_last {
                    break;
                }
            }
        });
        Ok(Self {
            child: Some(child),
            requests,
            replies,
            last_id: 0,
        })
    }

    fn ask(&mut self, request: &Request, time_limit: Duration) -> Result<Reply, Failure> {
        self.last_id += 1;
        write_request(&mut self.requests, self.last_id, request).map_err(Failure::NotSent)?;
        match self.replies.recv_timeout(time_limit) {
            Ok(Ok((id, reply))) if id == self.last_id => Ok(reply),
            Ok(Ok(_)) => Err(Failure::NoReply(io::ErrorKind::InvalidData.into())),
            Ok(Err(err)) => Err(Failure::NoReply(err)),
            Err(RecvTimeoutError::Timeout) => Err(Failure::TooLong),
            Err(RecvTimeoutError::Disconnected) => {
                Err(Failure::NoReply(io::ErrorKind::UnexpectedEof.into()))
            }
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let _ = child.kill();
        // A process stuck on a dead drive takes a while to go, even when
        // killed. Do not make the caller wait for it.
        std::thread::spawn(move || child.wait());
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
