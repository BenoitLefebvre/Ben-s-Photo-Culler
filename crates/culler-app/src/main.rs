//! The culling application.

fn main() -> eframe::Result {
    culler_app::app::run(culler_app::app::Config::from_environment())
}
