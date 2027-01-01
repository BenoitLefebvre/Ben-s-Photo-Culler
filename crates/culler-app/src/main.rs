//! The culling application.

// Without a window of the console behind that of the app.
#![cfg_attr(windows, windows_subsystem = "windows")]

use culler_app::app::{Config, run};
use culler_app::unsaved::system_message;

fn main() -> eframe::Result {
    culler_app::words::use_names_of_system();
    let config = Config::from_environment(system_message());
    // Also where a script can read it, such as the check of a package.
    if let Some(problem) = &config.problem {
        eprintln!("{problem}");
    }
    run(config)
}
