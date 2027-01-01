//! Measures how fast the app is with a folder of photos. See `USAGE`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use culler_app::bench;

const USAGE: &str = "\
Measures how fast the app shows the photos of a folder.

Usage: culler-bench [--json] <folder>

It takes a minute at most, only reads the folder, and leaves out subfolders.";

fn main() -> ExitCode {
    let mut is_json = false;
    let mut folders = Vec::new();
    for argument in std::env::args_os().skip(1) {
        match argument.to_str() {
            Some("--json") => is_json = true,
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            Some(other) if other.starts_with('-') => {
                eprintln!("There is no option {other}.\n\n{USAGE}");
                return ExitCode::from(2);
            }
            _ => folders.push(PathBuf::from(argument)),
        }
    }
    let [folder] = &folders[..] else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match run(folder, is_json) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(problem) => {
            eprintln!("{problem}");
            ExitCode::FAILURE
        }
    }
}

fn run(folder: &Path, is_json: bool) -> Result<String, String> {
    let folder = std::path::absolute(folder).map_err(|error| error.to_string())?;
    let report = bench::measure(&folder, bench::config()?, bench::LIMIT)?;
    match is_json {
        true => serde_json::to_string_pretty(&report).map_err(|error| error.to_string()),
        false => Ok(report.to_string()),
    }
}
