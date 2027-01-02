//! Which arrangement the grid has, and the shapes of the photos that rows of pictures
//! need. A shape may become known, or change with a crop, while the photo is on screen.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;

use culler_core::{PhotoId, step};
use eframe::egui::{Context, Popup};

use super::Layout;
use super::rows::{Rows, USUAL};
use crate::app::{Cell, CullerApp};
use crate::library::{Look, Size};

/// How much a picture may differ from the shape its photo should have, as cameras round
/// the size of previews.
const TOLERANCE: f32 = 0.01;

/// Where the cells are along the direction in which they are scrolled.
#[derive(Debug, Clone)]
pub enum Arrangement {
    Equal(Layout),
    Tight(Arc<Rows>),
}

impl From<Layout> for Arrangement {
    fn from(layout: Layout) -> Self {
        Self::Equal(layout)
    }
}

impl PartialEq for Arrangement {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Equal(one), Self::Equal(other)) => one == other,
            (Self::Tight(one), Self::Tight(other)) => Arc::ptr_eq(one, other),
            _ => false,
        }
    }
}

impl Arrangement {
    pub fn is_tight(&self) -> bool {
        matches!(self, Self::Tight(_))
    }

    pub fn gap(&self) -> f32 {
        match self {
            Self::Equal(layout) => layout.gap,
            Self::Tight(_) => super::rows::GAP,
        }
    }

    pub fn row_top(&self, index: usize) -> f32 {
        match self {
            Self::Equal(layout) => layout.row_top(index),
            Self::Tight(rows) => rows.rect(index).top(),
        }
    }

    pub fn cell_height(&self, index: usize) -> f32 {
        match self {
            Self::Equal(layout) => layout.cell.y,
            Self::Tight(rows) => rows.rect(index).height(),
        }
    }

    pub fn height(&self, count: usize) -> f32 {
        match self {
            Self::Equal(layout) => layout.height(count),
            Self::Tight(rows) => rows.height(),
        }
    }

    pub fn cells(
        &self,
        top: f32,
        bottom: f32,
        more: usize,
        count: usize,
    ) -> std::ops::Range<usize> {
        match self {
            Self::Equal(layout) => layout.cells(top, bottom, more, count),
            Self::Tight(rows) => rows.cells(top, bottom, more),
        }
    }

    /// The cells on screen, and those of about one screen before and after.
    pub fn cells_around(&self, top: f32, bottom: f32, count: usize) -> std::ops::Range<usize> {
        let screen = bottom - top;
        match self {
            Self::Equal(layout) => {
                let more = (screen / layout.row_height()).ceil() as usize;
                layout.cells(top, bottom, more, count)
            }
            Self::Tight(rows) => rows.cells((top - screen).max(0.0), bottom + screen, 0),
        }
    }
}

/// What rows of pictures are laid out for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Form {
    Rows { width: f32, wanted: f32 },
    Strip { height: f32, most: f32 },
}

/// For the numbers of photos. The usual one takes most of the time with thousands.
#[derive(Default)]
struct Quick(u64);

impl Hasher for Quick {
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u32(byte.into());
        }
    }

    fn write_u32(&mut self, number: u32) {
        let mixed = (self.0 ^ u64::from(number)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = mixed ^ (mixed >> 32);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

type ByPhoto<T> = HashMap<PhotoId, T, BuildHasherDefault<Quick>>;

#[derive(Default)]
pub struct Shapes {
    /// Those that the rows of now were laid out with.
    used: ByPhoto<f32>,
    /// Where a picture is not of the shape that its photo should have: that shape, and
    /// the one of the picture.
    drawn: HashMap<PhotoId, ((u32, u32), f32)>,
    /// Some may have changed.
    is_stale: bool,
    form: Option<Form>,
    folders: usize,
    photos: Vec<PhotoId>,
    rows: Arc<Rows>,
    /// How often rows were laid out.
    count: usize,
}

impl Shapes {
    pub fn may_have_changed(&mut self) {
        self.is_stale = true;
    }
}

impl CullerApp {
    /// How often rows of pictures were laid out. For tests.
    #[doc(hidden)]
    pub fn arranged(&self) -> usize {
        self.grid.shapes.count
    }

    /// See `Textures::held`. For tests.
    #[doc(hidden)]
    pub fn held_textures(&self) -> (usize, usize) {
        self.textures.held()
    }

    /// What each texture is of. For tests.
    #[doc(hidden)]
    pub fn told_textures(&self, ids: &[PhotoId]) -> Vec<String> {
        let library = &self.library;
        let large = Size::Large;
        let of = |&id: &PhotoId| {
            format!(
                "{id:?} awaits {} put off {} failed {} {} developed {} {} busy {}",
                library.awaits_developed(id, large),
                library.is_put_off(id),
                library.has_failed(id, large, Look::Edited),
                library.has_failed(id, large, Look::Developed),
                library.is_developed(id, large),
                library.is_developed(id, Size::Grid),
                library.is_busy(),
            )
        };
        let mut told = self.textures.told();
        told.extend(ids.iter().map(of));
        told.extend(library.errors().iter().map(|error| format!("{error:?}")));
        told
    }

    fn shape_now(&self, id: PhotoId) -> Option<f32> {
        let size = self.library.shown_size(id);
        if let Some((_, shape)) = (self.grid.shapes.drawn.get(&id)).filter(|(of, _)| *of == size) {
            return Some(*shape);
        }
        let (width, height) = size;
        (width > 0 && height > 0).then(|| width as f32 / height as f32)
    }

    /// The shape that the place of a photo was laid out for.
    pub(super) fn shape_of_place(&self, id: PhotoId) -> f32 {
        self.grid.shapes.used.get(&id).copied().unwrap_or(USUAL)
    }

    /// To be called with the size of each picture drawn. The photo may say something
    /// else about its shape, or nothing.
    pub(super) fn note_shape(&mut self, ctx: &Context, id: PhotoId, size: [usize; 2]) {
        let [width, height] = size.map(|side| side.max(1) as f32);
        let shape = width / height;
        let tolerance = TOLERANCE.max(1.0 / width).max(1.0 / height);
        let is_near = |other: f32| (shape / other - 1.0).abs() <= tolerance;
        if is_near(self.shape_of_place(id)) || self.shape_now(id).is_some_and(is_near) {
            return;
        }
        // Else it is from before a new crop.
        let look = self.look;
        if self.library.current_image(id, Size::Grid, look).is_some() {
            let of = self.library.shown_size(id);
            self.grid.shapes.drawn.insert(id, (of, shape));
            self.grid.shapes.is_stale = true;
            ctx.request_repaint();
        }
    }

    /// Whether pictures may change their places: not while something is pressed, dragged
    /// or aimed at, nor behind a menu.
    fn may_move_pictures(&self, ctx: &Context) -> bool {
        Self::is_at_rest(ctx) && !self.drag.is_on() && !Popup::is_any_open(ctx)
    }

    /// Takes over the shapes that have become known. Returns whether any is another one.
    fn update_shapes(&mut self) -> bool {
        self.grid.shapes.is_stale = false;
        let photos = self.selection.visible().iter();
        let now = photos.map(|&id| (id, self.shape_now(id).unwrap_or(USUAL)));
        // Without those of hidden photos, which may become known without this.
        let now: ByPhoto<_> = now.collect();
        let used = &self.grid.shapes.used;
        let has_changed = now.iter().any(|(id, shape)| used.get(id) != Some(shape));
        self.grid.shapes.used = now;
        has_changed
    }

    /// The rows for `form`, which are laid out again only if something has changed.
    pub(super) fn arrange_pictures(&mut self, form: Form, ctx: &Context) -> Arc<Rows> {
        let is_other =
            self.grid.shapes.is_stale && self.may_move_pictures(ctx) && self.update_shapes();
        if is_other {
            self.grid.shapes.form = None;
        }
        self.lay_out(form)
    }

    fn lay_out(&mut self, form: Form) -> Arc<Rows> {
        let folders = match form {
            Form::Rows { .. } => self.tiles.len(),
            Form::Strip { .. } => 0,
        };
        let photos = self.selection.visible();
        let known = &self.grid.shapes;
        if known.form == Some(form) && known.folders == folders && known.photos == photos {
            return Arc::clone(&known.rows);
        }
        // Those that are new take a place anyway, so what is known of them counts.
        let shapes: Vec<_> = photos
            .iter()
            .map(|id| match known.used.get(id) {
                Some(shape) => *shape,
                None => self.shape_now(*id).unwrap_or(USUAL),
            })
            .collect();
        let rows = Arc::new(match form {
            Form::Rows { width, wanted } => Rows::new(width, wanted, folders, &shapes),
            Form::Strip { height, most } => Rows::strip(height, most, &shapes),
        });
        let photos = photos.to_vec();
        let state = &mut self.grid.shapes;
        state.used.extend(photos.iter().copied().zip(shapes));
        state.count += 1;
        (state.form, state.folders, state.photos) = (Some(form), folders, photos);
        state.rows = Arc::clone(&rows);
        self.grid.course = None;
        rows
    }

    /// Where an arrow key goes from the cell `from` in the gallery.
    pub(crate) fn step_in_grid(
        &mut self,
        from: usize,
        count: usize,
        dx: isize,
        dy: isize,
    ) -> usize {
        let is_tight = (self.grid.layout.as_ref()).is_some_and(Arrangement::is_tight);
        let form = self.grid.shapes.form.filter(|_| is_tight && dy != 0);
        let Some(form) = form else {
            self.grid.course = None;
            return step(from, count, dx, dy, self.grid.columns());
        };
        // The list may have changed since they were drawn.
        let rows = self.lay_out(form);
        let course = self.grid.course.take();
        let course = course.filter(|(cell, _)| Some(cell) == self.focused_cell().as_ref());
        let x = course.map_or_else(|| rows.middle(from), |(_, x)| x);
        let to = rows.beside(from, dy, x);
        let folders = self.tiles.len();
        let cell = match to.checked_sub(folders) {
            None => Cell::Folder(self.tiles[to].clone()),
            Some(at) => Cell::Photo(self.selection.visible()[at]),
        };
        self.grid.course = Some((cell, x));
        to.saturating_add_signed(dx).min(count - 1)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use culler_xmp::Crop;

    use super::*;
    use crate::app::tests::config_in;

    #[test]
    #[ignore = "measures, for a release build"]
    fn ten_thousand_cropped_photos_get_their_places_quickly() {
        let folder = tempfile::tempdir().unwrap();
        for n in 0..10_000 {
            std::fs::write(folder.path().join(format!("p{n:05}.jpg")), "").unwrap();
        }
        let config = config_in(folder.path());
        let mut app = CullerApp::new(&Context::default(), config);
        app.library.open(folder.path().to_owned(), false);
        let start = Instant::now();
        while app.library.photos().len() < 10_000 {
            assert!(start.elapsed() < Duration::from_secs(60));
            app.library.poll();
            std::thread::sleep(Duration::from_millis(1));
        }
        let ids: Vec<_> = (app.library.photos().iter())
            .map(|photo| photo.id)
            .collect();
        app.selection.set_visible(ids.clone());
        let form = Form::Rows {
            width: 1000.0,
            wanted: 91.0,
        };
        let mut all = Vec::new();
        for round in 0..20 {
            // Each has another crop than before.
            for (n, &id) in ids.iter().enumerate() {
                let crop = Crop {
                    left: 0.1,
                    top: 0.1,
                    right: 0.5 + ((n + round) % 7) as f32 / 20.0,
                    bottom: 0.9,
                    angle: 3.0,
                };
                let orientation = [1, 6, 8][n % 3];
                app.library
                    .pretend(id, (6000, 4000), orientation, Some(crop));
            }
            let start = Instant::now();
            assert!(app.update_shapes());
            app.grid.shapes.form = None;
            app.lay_out(form);
            all.push(start.elapsed());
        }
        all.sort();
        println!("{:?}, {:?}, {:?}", all[0], all[10], all[19]);
        assert!(all[10] < Duration::from_millis(2));
    }
}
