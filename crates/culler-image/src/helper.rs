//! The helper process: it decodes one file at a time, so that a crash in a C
//! library, or a file that takes forever, cannot take the app down.

use crate::decode::{Budget, Stop};
use crate::protocol::{Reply, Request, read_request, write_reply};
use crate::{decode, meta};
use std::fs::File;
use std::io::{self, BufWriter};
use std::os::fd::AsFd;
use std::os::unix::process::parent_id;
use std::time::Duration;

/// Set to let tests make the helper misbehave.
const TEST_COMMANDS: &str = "CULLER_DECODER_TEST_COMMANDS";

/// Answers requests from standard input on standard output until the input
/// closes. This is the whole of the `culler-decoder` program.
pub fn helper_main() -> ! {
    leave_with_parent();
    let allow_test_commands = std::env::var_os(TEST_COMMANDS).is_some();
    let mut input = io::stdin().lock();
    let Ok(output) = private_output() else {
        std::process::exit(1)
    };
    let mut output = BufWriter::new(output);
    // A broken stream means the app is gone, as does its end.
    while let Ok(Some((id, request))) = read_request(&mut input) {
        if allow_test_commands {
            run_test_command(&request);
        }
        if write_reply(&mut output, id, &answer(&request)).is_err() {
            break;
        }
    }
    std::process::exit(0)
}

/// Ends this process soon after the app has gone, even in the middle of a file
/// that never ends.
fn leave_with_parent() {
    let parent = parent_id();
    let watch = move || {
        while parent_id() == parent {
            std::thread::sleep(Duration::from_millis(500));
        }
        // SAFETY: ends the process at once. A normal exit would clean up C
        // libraries while another thread is still using them.
        unsafe { libc::_exit(0) }
    };
    // Without it, the end of the input still ends the process in most cases.
    let _ = std::thread::Builder::new()
        .name("parent watch".into())
        .spawn(watch);
}

/// Moves standard output elsewhere, for replies only. What libraries print
/// then goes to standard error and cannot get between them.
fn private_output() -> io::Result<File> {
    let private = io::stdout().as_fd().try_clone_to_owned()?;
    // SAFETY: both descriptors are standard ones that nothing here closes.
    if unsafe { libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(private.into())
}

fn answer(request: &Request) -> Reply {
    match request {
        Request::Image {
            path,
            want,
            allow_large,
        } => {
            let budget = Budget {
                allow_large: *allow_large,
            };
            match decode::image(path, *want, &budget) {
                Ok(image) => Reply::Image(image),
                Err(Stop::Failed(err)) => Reply::Failed(err),
                Err(Stop::Large) => Reply::Large,
            }
        }
        Request::Metadata(path) => {
            meta::metadata(path).map_or_else(Reply::Failed, |m| Reply::Metadata(Box::new(m)))
        }
        Request::Ping => Reply::Pong,
    }
}

fn run_test_command(request: &Request) {
    let (Request::Image { path, .. } | Request::Metadata(path)) = request else {
        return;
    };
    if path.ends_with("abort.test-command") {
        std::process::abort();
    }
    if path.ends_with("hang.test-command") {
        std::thread::sleep(Duration::from_secs(3600));
    }
    if path.ends_with("print.test-command") {
        println!("something that a library might print");
    }
}
