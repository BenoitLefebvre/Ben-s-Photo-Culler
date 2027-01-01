//! The helper process: it decodes one file at a time, so that a crash in a C
//! library, or a file that takes forever, cannot take the app down.

use crate::decode::{Budget, Stop};
use crate::protocol::{
    MAX_REPLY, Reply, Request, SPENT, TOO_LARGE_STATUS, read_request, write_reply,
};
use crate::sensor::{Extent, Kept};
use crate::{ImageError, decode, meta, sensor, sharpness};
use std::ffi::{CStr, c_int, c_void};
#[cfg(unix)]
use std::fs::File;
use std::io::{self, BufWriter};
#[cfg(unix)]
use std::os::fd::AsFd;
#[cfg(unix)]
use std::os::unix::process::parent_id;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Set to let tests make the helper misbehave.
const TEST_COMMANDS: &str = "CULLER_DECODER_TEST_COMMANDS";

/// Answers requests from standard input on standard output until the input
/// closes. This is the whole of the `culler-decoder` program.
pub fn helper_main() -> ! {
    #[cfg(windows)]
    crate::windows::crash_quietly();
    watch();
    let allow_test_commands = std::env::var_os(TEST_COMMANDS).is_some();
    let mut input = io::stdin().lock();
    let Ok(output) = private_output() else {
        std::process::exit(1)
    };
    let mut output = BufWriter::new(output);
    let mut kept = None;
    // Only for test commands.
    let mut kept_path = PathBuf::new();
    // A broken stream means the app is gone, as does its end.
    while let Ok(Some((id, request))) = read_request(&mut input) {
        let allow_large = matches!(
            request,
            Request::Image {
                allow_large: true,
                ..
            } | Request::Sharpness {
                allow_large: true,
                ..
            } | Request::Sensor {
                allow_large: true,
                ..
            }
        );
        ALLOW_LARGE.store(allow_large, Ordering::Relaxed);
        if allow_test_commands {
            run_test_command(&request, &kept_path);
            if let Request::Keep { path, .. } = &request {
                kept_path.clone_from(path);
            }
        }
        let reply = answer(&request, &mut kept);
        let id = if is_spent() { id | SPENT } else { id };
        if write_reply(&mut output, id, &reply).is_err() {
            break;
        }
    }
    std::process::exit(0)
}

/// Whether the current request may take a lot of memory.
static ALLOW_LARGE: AtomicBool = AtomicBool::new(false);

/// Ends this process soon after the app has gone, even in the middle of a file
/// that never ends, and before a file that was underestimated takes all memory.
fn watch() {
    /// Well above what `Budget` allows, since that goes by estimates.
    const MAX: u64 = 1_000_000_000;
    const MAX_LARGE: u64 = 4_500_000_000;
    // On Windows, `Helper::start` has the system see to this.
    #[cfg(unix)]
    let parent = parent_id();
    let watch = move || {
        let status = loop {
            #[cfg(unix)]
            if parent_id() != parent {
                break 0;
            }
            let max = if ALLOW_LARGE.load(Ordering::Relaxed) {
                MAX_LARGE
            } else {
                MAX
            };
            if footprint().is_some_and(|bytes| bytes > max) {
                break TOO_LARGE_STATUS;
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        // SAFETY: ends the process at once. A normal exit would clean up C
        // libraries while another thread is still using them.
        #[cfg(unix)]
        unsafe {
            libc::_exit(status)
        }
        #[cfg(windows)]
        crate::windows::end_now(status)
    };
    // Without it, the end of the input still ends the process in most cases.
    let _ = std::thread::Builder::new()
        .name("watch".into())
        .spawn(watch);
}

/// Whether this process should not take another photo, because of the memory it
/// has. The image about to be sent counts, and so does what C libraries have freed
/// if their allocator keeps it, which it should not: see `Helper::start`.
fn is_spent() -> bool {
    /// No photo starts with more than this.
    const MAX_AT_START: u64 = 500_000_000;
    // Writing the reply can take this much more.
    footprint().is_some_and(|bytes| bytes > MAX_AT_START - MAX_REPLY as u64)
}

/// The memory that the system charges this process for.
#[cfg(target_os = "macos")]
fn footprint() -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v0>::zeroed();
    // SAFETY: the buffer has the type that goes with the requested version, and
    // all zeros is a valid value for it.
    unsafe {
        let buffer = usage.as_mut_ptr().cast();
        let result = libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V0, buffer);
        (result == 0).then(|| usage.assume_init().ri_phys_footprint)
    }
}

#[cfg(target_os = "linux")]
use crate::linux::footprint;
#[cfg(windows)]
use crate::windows::{footprint, private_output};

/// Moves standard output elsewhere, for replies only. What libraries print
/// then goes to standard error and cannot get between them.
#[cfg(unix)]
fn private_output() -> io::Result<File> {
    let private = io::stdout().as_fd().try_clone_to_owned()?;
    // SAFETY: both descriptors are standard ones that nothing here closes.
    if unsafe { libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(private.into())
}

/// How many threads OpenMP is to use, if the user has an opinion.
const THREADS: &str = "OMP_NUM_THREADS";

/// Lets LibRaw unpack a photo for a thumbnail with half of the processors. Two of
/// those are read at once while the user goes through photos, whose quick images
/// would have to wait. All are used for larger images, which the user waits for. A
/// number that the user has set is left alone.
fn limit_threads(request: &Request) {
    /// Thumbnails have 512 pixels, and up to three times as many with a crop.
    const MOST: u32 = 1536;
    if std::env::var_os(THREADS).is_some() {
        return;
    }
    let Some(omp) = OpenMp::find() else { return };
    static ALL: OnceLock<c_int> = OnceLock::new();
    let all = *ALL.get_or_init(|| omp.threads());
    let is_small = match request {
        Request::Sensor {
            extent: Extent::Whole { min_edge } | Extent::WholeFor { min_edge, .. },
            ..
        } => *min_edge <= MOST,
        _ => false,
    };
    // The number stays for the requests that follow, so it is set for each.
    omp.set_threads(if is_small { (all / 2).max(1) } else { all });
}

/// The library for threads that LibRaw was built with, if it was. Nothing else here
/// uses it, so it is looked up instead of linked.
struct OpenMp {
    get: unsafe extern "C" fn() -> c_int,
    set: unsafe extern "C" fn(c_int),
}

impl OpenMp {
    fn find() -> Option<Self> {
        let find = |name: &CStr| {
            #[cfg(windows)]
            return crate::windows::openmp_function(name);
            // SAFETY: the name ends with a zero byte.
            #[cfg(unix)]
            {
                let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
                (!found.is_null()).then_some(found)
            }
        };
        let (get, set) = (find(c"omp_get_max_threads")?, find(c"omp_set_num_threads")?);
        // SAFETY: these are the types that the OpenMP standard gives them.
        unsafe {
            Some(Self {
                get: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> c_int>(get),
                set: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(c_int)>(set),
            })
        }
    }

    fn threads(&self) -> c_int {
        // SAFETY: takes nothing and may be called at any time.
        unsafe { (self.get)() }
    }

    /// For what this thread does from now on.
    fn set_threads(&self, count: c_int) {
        // SAFETY: the count is at least 1, and this is not called inside of a
        // parallel part.
        unsafe { (self.set)(count) }
    }
}

fn answer(request: &Request, kept: &mut Option<Kept>) -> Reply {
    limit_threads(request);
    match request {
        Request::Image {
            path,
            want,
            allow_large,
            modest,
        } => {
            let budget = Budget {
                allow_large: *allow_large,
                modest: *modest,
            };
            match decode::image(path, *want, &budget) {
                Ok(image) => Reply::Image(image),
                Err(Stop::Failed(err)) => Reply::Failed(err),
                Err(Stop::Large(bytes)) => Reply::Large(bytes),
            }
        }
        Request::Metadata(path) => {
            meta::metadata(path).map_or_else(Reply::Failed, |m| Reply::Metadata(Box::new(m)))
        }
        Request::Sharpness {
            path,
            allow_large,
            modest,
        } => {
            let budget = Budget {
                allow_large: *allow_large,
                modest: *modest,
            };
            match sharpness::of_photo(path, &budget) {
                Ok(sharpness) => Reply::Sharpness(sharpness),
                Err(Stop::Failed(err)) => Reply::Failed(err),
                Err(Stop::Large(bytes)) => Reply::Large(bytes),
            }
        }
        Request::Sensor {
            path,
            extent,
            allow_large,
        } => {
            let budget = Budget {
                allow_large: *allow_large,
                modest: u64::MAX,
            };
            match sensor::sensor(path, *extent, &budget) {
                Ok(sensor) => Reply::Sensor(Box::new(sensor)),
                Err(Stop::Failed(err)) => Reply::Failed(err),
                Err(Stop::Large(bytes)) => Reply::Large(bytes),
            }
        }
        Request::Ping => Reply::Pong,
        Request::Keep { path, stamp } => {
            // Before the next one takes its memory.
            *kept = None;
            match Kept::new(path, stamp) {
                Ok(Some(new)) => Reply::Sensor(Box::new(kept.insert(new).about.clone())),
                Ok(None) => Reply::Changed,
                Err(err) => Reply::Failed(err),
            }
        }
        Request::Piece(_) | Request::Shift => {
            let nothing = || ImageError::Decoder("no photo is kept".into());
            let kept = kept.as_mut().ok_or_else(nothing);
            let found = kept.and_then(|kept| match request {
                Request::Piece(piece) => kept.piece(piece),
                _ => kept.with_shift(),
            });
            match found {
                Ok(sensor) => Reply::Sensor(Box::new(sensor)),
                Err(err) => Reply::Failed(err),
            }
        }
    }
}

/// Takes memory as a C library does, and frees it unless it `leaks`.
fn take(bytes: usize, leaks: bool) {
    // SAFETY: the block is written to only if there is one, and within its size.
    // It is freed at most once, and not used after that.
    unsafe {
        let block = libc::malloc(bytes);
        if !block.is_null() {
            libc::memset(block, 1, bytes);
        }
        let block = std::hint::black_box(block);
        if !leaks {
            libc::free(block);
        }
    }
}

fn run_test_command(request: &Request, kept_path: &std::path::Path) {
    if let Request::Piece(piece) = request {
        if kept_path.ends_with("piece-abort.test-command") {
            std::process::abort();
        }
        if kept_path.ends_with("piece-fill.test-command") && piece.by == 1 {
            take(1_500_000_000, true);
            std::thread::sleep(Duration::from_secs(1));
        }
        if kept_path.ends_with("piece-hang.test-command") {
            std::thread::sleep(Duration::from_secs(3600));
        }
        return;
    }
    let (Request::Image { path, .. }
    | Request::Metadata(path)
    | Request::Sensor { path, .. }
    | Request::Sharpness { path, .. }
    | Request::Keep { path, .. }) = request
    else {
        return;
    };
    if path.ends_with("abort.test-command") {
        std::process::abort();
    }
    if path.ends_with("hang.test-command") {
        std::thread::sleep(Duration::from_secs(3600));
    }
    if path.ends_with("fill.test-command") {
        take(1_500_000_000, true);
        std::thread::sleep(Duration::from_secs(1));
    }
    if path.ends_with("free.test-command") {
        take(600_000_000, false);
    }
    if path.ends_with("again.test-command") {
        take(600_000_000, false);
        take(600_000_000, true);
    }
    if path.ends_with("slow.test-command") {
        let memory = vec![1_u8; 400_000_000];
        std::thread::sleep(Duration::from_millis(500));
        drop(std::hint::black_box(memory));
    }
    if path.ends_with("print.test-command") {
        println!("something that a library might print");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Frame, Want};

    #[test]
    fn thumbnails_are_unpacked_with_half_of_the_threads() {
        assert!(
            std::env::var_os(THREADS).is_none(),
            "cannot be tested with {THREADS}"
        );
        let path = PathBuf::from("/nothing.raf");
        // So that LibRaw and what it needs are loaded.
        assert!(crate::raw::RawFile::open(&path).is_err());
        let omp = OpenMp::find().expect("LibRaw must be built with OpenMP, as Homebrew's is");
        let all = omp.threads();
        let half = (all / 2).max(1);
        let sensor = |extent| Request::Sensor {
            path: path.clone(),
            extent,
            allow_large: false,
        };
        let multipliers = [1.0; 3];
        let whole = |min_edge| {
            sensor(Extent::WholeFor {
                min_edge,
                multipliers,
                aligns: false,
            })
        };
        let part = Frame {
            left: 0,
            top: 0,
            width: 600,
            height: 400,
        };
        let image = Request::Image {
            path: path.clone(),
            want: Want::Full,
            allow_large: false,
            modest: u64::MAX,
        };
        // In this order, since each number would stay for the next request.
        for (request, expected) in [
            (whole(512), half),
            (image, all),
            (whole(512), half),
            (whole(2560), all),
            (sensor(Extent::Whole { min_edge: 1094 }), half),
            (
                sensor(Extent::Part {
                    part,
                    multipliers,
                    aligns: true,
                }),
                all,
            ),
        ] {
            // There is no such file, but the number is set before it is opened.
            answer(&request, &mut None);
            assert_eq!(omp.threads(), expected, "{request:?}");
        }
    }
}
