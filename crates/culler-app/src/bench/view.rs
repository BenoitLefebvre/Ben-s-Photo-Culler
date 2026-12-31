//! The library as somebody uses it who only looks at photos.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, unbounded};
use culler_core::{Filter, PhotoId, Sort, visible};
use eframe::egui;

use crate::library::{ImageState, Library, LibraryConfig, Look, Size};
use crate::textures::Textures;

/// How often to look at the clock if nothing happens.
const CHECK: Duration = Duration::from_millis(50);

/// What has become of an image that was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Found {
    Loading,
    Ready,
    Failed,
}

/// Stands in for the window. The library writes to a folder only when told to
/// change a rating or label. This keeps the library to itself and has nothing
/// that does so, so nor can its users.
pub(super) struct View {
    library: Library,
    wakes: Receiver<()>,
    /// Without a window, this only prepares images for the graphics chip.
    ctx: egui::Context,
    textures: Textures,
}

impl View {
    pub fn open(folder: &Path, config: LibraryConfig) -> Self {
        let (sender, wakes) = unbounded();
        let wake = move || {
            let _ = sender.send(());
        };
        let mut library = Library::new(config, Arc::new(wake));
        library.open(folder.to_owned(), false);
        let ctx = egui::Context::default();
        // One empty frame, for the only thing that a window would tell: that
        // the graphics chip takes images as large as those of the loupe.
        ctx.begin_pass(egui::RawInput {
            max_texture_side: Size::Large.max_edge().map(|edge| edge as usize),
            ..egui::RawInput::default()
        });
        ctx.end_pass().textures_delta.clear();
        Self {
            library,
            wakes,
            ctx,
            textures: Textures::default(),
        }
    }

    /// Takes in finished work until `is_done`, which is asked after each step,
    /// or until the time is over: then it returns false.
    pub fn wait(
        &mut self,
        until: Instant,
        mut is_done: impl FnMut(&mut Self) -> bool,
    ) -> Result<bool, String> {
        loop {
            self.library.poll();
            let library = &self.library;
            if let Some(fault) = library.folder_fault().or(library.decoder_fault()) {
                return Err(fault.to_owned());
            }
            if is_done(self) {
                return Ok(true);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            let _ = self.wakes.recv_timeout(left.min(CHECK));
        }
    }

    pub fn is_listed(&self) -> bool {
        self.library.is_listed()
    }

    /// The photos in the order in which the grid first shows them.
    pub fn photos(&self) -> Vec<PhotoId> {
        let photos = self.library.photos();
        visible(
            photos,
            &Filter::default(),
            Sort::default(),
            &Default::default(),
        )
    }

    /// Says what is on screen, as the grid and the loupe do.
    pub fn look_at(&mut self, focused: Option<PhotoId>, visible: &[PhotoId], near: &[PhotoId]) {
        self.library.set_priority(focused, visible, near);
    }

    /// Asks for an image, if it is not there yet.
    pub fn find(&mut self, id: PhotoId, size: Size) -> Found {
        match self.library.image(id, size, Look::Edited) {
            ImageState::Loading => Found::Loading,
            ImageState::Ready(_) => Found::Ready,
            // It is missing if the photo has been deleted meanwhile.
            ImageState::Failed(_) | ImageState::Missing => Found::Failed,
        }
    }

    /// Like `find`, and prepares the image to be drawn.
    pub fn draw(&mut self, id: PhotoId, size: Size) -> Found {
        self.textures.begin_frame(f32::INFINITY);
        let (textures, library) = (&mut self.textures, &mut self.library);
        let texture = textures.get(&self.ctx, library, id, size, Look::Edited);
        // Nobody else takes what is meant for the graphics chip.
        self.ctx.tex_manager().write().take_delta().clear();
        match texture {
            Some(_) => Found::Ready,
            None => self.find(id, size),
        }
    }
}
