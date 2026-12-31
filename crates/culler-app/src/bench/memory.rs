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

fn sample() -> Option<Memory> {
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Instant;

    use super::*;
    use crate::library::{DEVELOPING_LIMIT, ImageState, Library, LibraryConfig, Look, Size};

    /// What everything but the images held by the library takes: while all
    /// photos are only decoded, and while those with edits are developed too.
    /// The images may grow to their limits beside it, and textures to 0.4 GB.
    #[test]
    #[ignore = "measures with the photos in CULLER_SAMPLES and the program CULLER_DECODER"]
    fn developing_leaves_room_for_full_caches() {
        let path = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
        let config = LibraryConfig::new(path("CULLER_DECODER"));
        let caches = (config.compressed_limit + DEVELOPING_LIMIT) as u64;
        let mut worst = 0;
        for looks in [&[Look::Original][..], &[Look::Original, Look::Developed]] {
            let mut library = Library::new(config.clone(), Arc::new(|| {}));
            library.open(path("CULLER_SAMPLES"), false);
            let start = Instant::now();
            let mut most: Option<(u64, Memory)> = None;
            loop {
                library.poll();
                let photos = library.photos().iter();
                let photos: Vec<_> = photos
                    .map(|photo| (photo.id, photo.xmp.develop.is_some()))
                    .collect();
                let ids: Vec<_> = photos.iter().map(|(id, _)| *id).collect();
                library.set_priority(ids.first().copied(), &ids, &[]);
                let mut left = photos.is_empty();
                let mut held = library.compressed().1;
                for (id, is_edited) in photos {
                    for look in looks {
                        if *look == Look::Developed && !is_edited {
                            continue;
                        }
                        for size in [Size::Large, Size::Grid] {
                            match library.image(id, size, *look) {
                                ImageState::Ready(image) => held += image.rgb.len(),
                                _ => left = true,
                            }
                        }
                    }
                }
                let now = sample().expect("this system does not tell");
                let other = now.total.saturating_sub(held as u64);
                if most.as_ref().is_none_or(|(most, _)| other > *most) {
                    most = Some((other, now));
                }
                if !left {
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(200), "too slow");
                thread::sleep(Duration::from_millis(5));
            }
            let (other, memory) = most.unwrap();
            println!(
                "{looks:?}: {:.1?}, {} MB beside the images, {memory:?}",
                start.elapsed(),
                other / 1_000_000
            );
            worst = worst.max(other);
        }
        assert!(worst + caches + 400_000_000 < 4_000_000_000);
    }
}
