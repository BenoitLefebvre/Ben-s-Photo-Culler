//! The helper process: it decodes one file at a time, so that a crash in a C
//! library, or a file that takes forever, cannot take the app down.

use crate::protocol::{Reply, Request, read_request, write_reply};
use crate::{decode, meta};
use std::io::{self, BufWriter};

/// Set to let tests make the helper crash or hang.
const TEST_COMMANDS: &str = "CULLER_DECODER_TEST_COMMANDS";

/// Answers requests from standard input on standard output until the input
/// closes. This is the whole of the `culler-decoder` program.
pub fn helper_main() -> ! {
    let allow_test_commands = std::env::var_os(TEST_COMMANDS).is_some();
    let mut input = io::stdin().lock();
    let mut output = BufWriter::new(io::stdout().lock());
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

fn answer(request: &Request) -> Reply {
    match request {
        Request::Image(path, want) => {
            decode::image(path, *want).map_or_else(Reply::Failed, Reply::Image)
        }
        Request::Metadata(path) => {
            meta::metadata(path).map_or_else(Reply::Failed, |m| Reply::Metadata(Box::new(m)))
        }
    }
}

fn run_test_command(request: &Request) {
    let (Request::Image(path, _) | Request::Metadata(path)) = request;
    if path.ends_with("abort.test-command") {
        std::process::abort();
    }
    if path.ends_with("hang.test-command") {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}
