//! The culling application, as a library so that its parts can be tested.

#![deny(unsafe_code)]

pub mod app;
pub mod bench;
mod cache;
pub mod command;
mod day;
pub mod files;
pub mod icons;
mod jobs;
pub mod library;
pub mod moved;
mod platform;
mod presence;
pub mod quit;
pub mod settings;
pub mod sidecars;
mod textures;
mod theme;
mod tiles;
pub mod tree;
mod ui;
pub mod unsaved;
mod watch;
mod wheel;
pub mod zoom;
