//! The culling application.

use culler_app::app::{Config, run};
use culler_app::unsaved::system_message;

fn main() -> eframe::Result {
    run(Config::from_environment(system_message()))
}
