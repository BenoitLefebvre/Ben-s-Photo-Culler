//! The culling application, as a library so that its parts can be tested.

#![deny(unsafe_code)]
// Tests that are left out on Windows leave what they used behind.
#![cfg_attr(all(test, not(target_os = "macos")), allow(unused_imports, dead_code))]

#[cfg(test)]
#[path = "../tests/support/access.rs"]
mod access;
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
mod loading;
pub mod moved;
mod numbers;
mod pieces;
mod platform;
mod presence;
pub mod quit;
pub mod settings;
pub mod sidecars;
mod textures;
mod theme;
mod tiles;
pub mod title_bar;
pub mod tree;
mod ui;
pub mod ui_zoom;
pub mod unsaved;
pub mod update;
mod watch;
mod wheel;
pub mod words;
pub mod zoom;
