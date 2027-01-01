//! Large blocks of memory come straight from the system and go back to it as
//! soon as they are freed.
//!
//! The allocator of macOS keeps freed blocks for later, up to more than a
//! gigabyte after a few photos, and the system charges the process for them.

use std::alloc::{GlobalAlloc, Layout, System};
#[cfg(unix)]
use std::ptr;

/// Smaller ones are many, and asking the system for each would take time.
const LARGE: usize = 1 << 20;
/// Of memory, on every system this runs on: more need not be aligned.
const PAGE: usize = 4096;

/// Zeros for a large image. The system prepares each page only when it is first
/// written to, which adds up to a tenth of the time that a JPEG takes. Here,
/// several threads share that.
pub(crate) fn zeroed(len: usize) -> Vec<u8> {
    /// For less, starting threads is not worth it.
    const SHARE: usize = 16 << 20;
    const THREADS: usize = 8;
    let mut bytes = vec![0; len];
    if len > SHARE {
        let share = len.div_ceil(THREADS).max(SHARE);
        std::thread::scope(|scope| {
            for part in bytes.chunks_mut(share) {
                scope.spawn(move || {
                    for byte in part.iter_mut().step_by(PAGE) {
                        // Else it would be left out, as it changes nothing.
                        *std::hint::black_box(byte) = 0;
                    }
                });
            }
        });
    }
    bytes
}

/// Room for bytes that take memory only as far as they are written, in whole
/// pages, and give it back once they are freed. macOS's allocator would keep that
/// of blocks smaller than `LARGE`.
pub fn returnable() -> Vec<u8> {
    Vec::with_capacity(LARGE)
}

/// The memory that `len` such bytes take.
pub fn returnable_size(len: usize) -> usize {
    /// Of a Mac with Apple's processor. Others have smaller pages.
    const LARGEST_PAGE: usize = 16384;
    len.next_multiple_of(LARGEST_PAGE)
}

struct Pages;

#[global_allocator]
static PAGES: Pages = Pages;

fn is_large(layout: Layout) -> bool {
    layout.size() >= LARGE && layout.align() <= PAGE
}

// SAFETY: each block comes from and goes to the same place, since that depends
// on its layout alone. `realloc` is the default one, which allocates and copies.
unsafe impl GlobalAlloc for Pages {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !is_large(layout) {
            // SAFETY: as for the caller.
            return unsafe { System.alloc(layout) };
        }
        #[cfg(windows)]
        return crate::windows::map(layout.size());
        #[cfg(unix)]
        {
            let access = libc::PROT_READ | libc::PROT_WRITE;
            let kind = libc::MAP_PRIVATE | libc::MAP_ANON;
            // SAFETY: a new mapping touches no memory that is in use.
            let block = unsafe { libc::mmap(ptr::null_mut(), layout.size(), access, kind, -1, 0) };
            if block == libc::MAP_FAILED {
                return ptr::null_mut();
            }
            block.cast()
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if is_large(layout) {
            // SAFETY: as for the caller. New pages are zero.
            return unsafe { self.alloc(layout) };
        }
        // SAFETY: as for the caller.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if is_large(layout) {
            // SAFETY: `alloc` mapped it with this size.
            #[cfg(unix)]
            unsafe {
                libc::munmap(block.cast(), layout.size())
            };
            // SAFETY: as above.
            #[cfg(windows)]
            unsafe {
                crate::windows::unmap(block)
            };
        } else {
            // SAFETY: as for the caller.
            unsafe { System.dealloc(block, layout) };
        }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller sees to it that the size is valid.
        let new = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        if !is_large(layout) && !is_large(new) {
            // SAFETY: as for the caller.
            return unsafe { System.realloc(block, layout, size) };
        }
        // SAFETY: both blocks are as large as their layouts say, and apart.
        unsafe {
            let moved = self.alloc(new);
            if !moved.is_null() {
                std::ptr::copy_nonoverlapping(block, moved, layout.size().min(size));
                self.dealloc(block, layout);
            }
            moved
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_keeps_its_content_when_it_grows_and_shrinks() {
        let mut bytes: Vec<u8> = (0..1000).map(|n| n as u8).collect();
        let is_same = |bytes: &[u8]| {
            bytes[..1000]
                .iter()
                .zip(0..)
                .all(|(&a, n): (_, u32)| a == n as u8)
        };
        for size in [LARGE - 1, LARGE, 5 * LARGE + 3, LARGE + 1, 2000] {
            bytes.resize(size, 7);
            bytes.shrink_to_fit();
            assert!(is_same(&bytes) && bytes[1000..].iter().all(|&byte| byte == 7));
        }
        assert!(vec![0_u8; 3 * LARGE].iter().all(|&byte| byte == 0));
    }

    /// Else the app would seem to need it for as long as it runs.
    #[cfg(target_os = "macos")]
    #[test]
    fn freed_memory_goes_back_to_the_system() {
        const SIZE: usize = 200_000_000;
        let taken = || {
            let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v0>::zeroed();
            // SAFETY: the buffer has the type that goes with the version.
            unsafe {
                let buffer = usage.as_mut_ptr().cast();
                libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V0, buffer);
                usage.assume_init().ri_phys_footprint
            }
        };
        let block = std::hint::black_box(vec![1_u8; SIZE]);
        let before = taken();
        drop(block);
        assert!(taken() + SIZE as u64 / 2 < before);
    }
}
