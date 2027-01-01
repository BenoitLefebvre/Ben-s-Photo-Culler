//! The culling application, as a library so that its parts can be tested.

#![deny(unsafe_code)]
// Until the window shows pieces of photos.
#![allow(dead_code, unused_imports)]

pub mod app;
pub mod bench;
mod cache;
mod clipping;
pub mod command;
pub mod compare;
mod day;
mod exposure;
pub mod files;
pub mod icons;
mod jobs;
pub mod library;
pub mod moved;
mod numbers;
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
