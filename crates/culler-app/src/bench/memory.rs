//! How much memory the app and its helpers take.

use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::Memory;
use crate::platform;

/// Often enough to see a large photo being decoded.
const INTERVAL: Duration = Duration::from_millis(20);

/// Looks at the memory from time to time, on a thread of its own.
pub(super) struct Sampler {
    end: Sender<()>,
    thread: JoinHandle<Option<Memory>>,
}

impl Sampler {
    pub fn start() -> Self {
        let (end, ended) = channel();
        let thread = thread::spawn(move || {
            let mut most = None;
            loop {
                let now = sample();
                let total = |memory: &Option<Memory>| memory.as_ref().map(|memory| memory.total);
                if total(&now) > total(&most) {
                    most = now;
                }
                if ended.recv_timeout(INTERVAL) != Err(RecvTimeoutError::Timeout) {
                    return most;
                }
            }
        });
        Self { end, thread }
    }

    /// The most there was at one moment. `None` if this system does not tell.
    pub fn finish(self) -> Option<Memory> {
        drop(self.end);
        self.thread.join().ok()?
    }
}

pub(crate) fn sample() -> Option<Memory> {
    let app = platform::memory_of(std::process::id())?;
    // The app starts no other programs than its helpers.
    let helpers = platform::child_processes().into_iter();
    let helpers = helpers.filter_map(platform::memory_of).sum();
    Some(Memory {
        total: app + helpers,
        app,
        helpers,
    })
}
