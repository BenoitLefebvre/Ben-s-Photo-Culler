//! A stand-in for the decoder, for the tests only: it holds requests back or
//! writes them down, and hands them on to the real decoder. What it is to do
//! is in `stand-in.txt` beside it: the way, the real decoder, and what the way
//! needs. A file `open` beside it lets through what it holds back; if its
//! folder is gone, the test is over and it ends.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio, exit};
use std::thread::sleep;
use std::time::Duration;

const PAUSE: Duration = Duration::from_millis(20);

fn main() {
    let own = std::env::current_exe().expect("the path of the program");
    let folder = own.parent().expect("its folder");
    // A test that is over has taken the folder along.
    let Ok(plan) = fs::read_to_string(folder.join("stand-in.txt")) else {
        exit(0);
    };
    let mut lines = plan.lines();
    let mut next = || lines.next().unwrap_or_default().to_owned();
    let (way, decoder, what) = (next(), next(), next());
    match way.as_str() {
        // The decoder starts late.
        "start" => {
            wait(folder);
            become_decoder(&decoder);
        }
        // Never works, and counts how often it was started.
        "fail" => {
            count(&folder.join("starts"));
            exit(1);
        }
        // Requests of one kind wait. A request is its length (u32), its number
        // (u64) and then what is wanted.
        "kind" => {
            let kind: u8 = what.parse().expect("the kind of request");
            hand_on(&decoder, |input, output| {
                loop {
                    let mut size = [0; 4];
                    if input.read_exact(&mut size).is_err() {
                        return Ok(());
                    }
                    let mut request = vec![0; u32::from_le_bytes(size) as usize];
                    input.read_exact(&mut request)?;
                    if request.get(8) == Some(&kind) {
                        wait(folder);
                    }
                    output.write_all(&size)?;
                    output.write_all(&request)?;
                    output.flush()?;
                }
            });
        }
        // Everything asked is written down, with "late" once the gate is open.
        "record" => {
            if what == "late" {
                wait(folder);
            }
            let mut record = OpenOptions::new()
                .create(true)
                .append(true)
                .open(folder.join("requests"))
                .expect("the file for the requests");
            hand_on(&decoder, |input, output| {
                let mut part = vec![0; 65536];
                loop {
                    let length = input.read(&mut part)?;
                    if length == 0 {
                        return Ok(());
                    }
                    record.write_all(&part[..length])?;
                    output.write_all(&part[..length])?;
                    output.flush()?;
                }
            });
        }
        // Requests that name a photo wait.
        "name" => {
            // Windows is told paths in its own wide letters.
            let name: Vec<u8> = if cfg!(windows) {
                what.encode_utf16().flat_map(u16::to_le_bytes).collect()
            } else {
                what.clone().into_bytes()
            };
            let name = name.as_slice();
            hand_on(&decoder, |input, output| {
                let mut part = vec![0; 65536];
                loop {
                    let length = input.read(&mut part)?;
                    if length == 0 {
                        return Ok(());
                    }
                    if part[..length]
                        .windows(name.len())
                        .any(|bytes| bytes == name)
                    {
                        wait(folder);
                    }
                    output.write_all(&part[..length])?;
                    output.flush()?;
                }
            });
        }
        // Dies whenever a file `broken` is beside it, after showing that it
        // works, and counts that in `tries`.
        "broken" => {
            if !folder.join("broken").exists() {
                become_decoder(&decoder);
            }
            count(&folder.join("tries"));
            let mut child = Command::new(&decoder)
                .stdin(Stdio::piped())
                .spawn()
                .expect("the decoder");
            let mut start = [0; 18];
            let mut input = io::stdin().lock();
            if input.read_exact(&mut start).is_ok() {
                let mut output = child.stdin.take().expect("its input");
                let _ = output.write_all(&start);
                drop(output);
                let _ = child.wait();
                let _ = input.read_exact(&mut [0]);
            }
            exit(1);
        }
        // Takes a while to start.
        "slow" => {
            let seconds = what.parse().expect("the seconds");
            sleep(Duration::from_secs(seconds));
            become_decoder(&decoder);
        }
        // Says that a photo of 1200 x 800 is 800 x 1200.
        "swap" => {
            let mut child = Command::new(&decoder)
                .stdout(Stdio::piped())
                .spawn()
                .expect("the decoder");
            let mut answers = child.stdout.take().expect("its answers");
            let (from, to) = (
                [0xb0, 4, 0, 0, 0x20, 3, 0, 0],
                [0x20, 3, 0, 0, 0xb0, 4, 0, 0],
            );
            let mut output = io::stdout().lock();
            let mut part = vec![0; 65536];
            while let Ok(length @ 1..) = answers.read(&mut part) {
                let part = &mut part[..length];
                if let Some(at) = part.windows(8).position(|bytes| bytes == from) {
                    part[at..at + 8].copy_from_slice(&to);
                }
                if output
                    .write_all(part)
                    .and_then(|()| output.flush())
                    .is_err()
                {
                    break;
                }
            }
            let status = child.wait().expect("the end of the decoder");
            exit(status.code().unwrap_or(1));
        }
        other => panic!("no such way: {other}"),
    }
}

/// One more line in the file at `path`.
fn count(path: &Path) {
    let mut options = OpenOptions::new();
    let file = options.create(true).append(true).open(path);
    let _ = file.and_then(|mut file| file.write_all(b"\n"));
}

/// Until the gate is open. Ends the program if the folder is gone, or its
/// plan: Windows keeps the folder for as long as this program runs in it.
fn wait(folder: &Path) {
    while !folder.join("open").exists() {
        if !folder.join("stand-in.txt").is_file() {
            exit(0);
        }
        sleep(PAUSE);
    }
}

/// The real decoder takes the place of this program, where the system can do
/// that, so that whoever ends this one ends the decoder.
fn become_decoder(decoder: &str) -> ! {
    #[cfg(unix)]
    {
        let error = std::os::unix::process::CommandExt::exec(&mut Command::new(decoder));
        panic!("the decoder did not start: {error}");
    }
    #[cfg(not(unix))]
    {
        let status = Command::new(decoder).status().expect("the decoder");
        exit(status.code().unwrap_or(1));
    }
}

/// Starts the real decoder, which answers by itself, and lets `copy` hand on
/// what is asked of it. The decoder ends when its input does.
fn hand_on(
    decoder: &str,
    mut copy: impl FnMut(&mut dyn Read, &mut dyn Write) -> io::Result<()>,
) -> ! {
    let mut child = Command::new(decoder)
        .stdin(Stdio::piped())
        .spawn()
        .expect("the decoder");
    let mut output = child.stdin.take().expect("its input");
    let _ = copy(&mut io::stdin().lock(), &mut output);
    drop(output);
    let status = child.wait().expect("the end of the decoder");
    exit(status.code().unwrap_or(1));
}
