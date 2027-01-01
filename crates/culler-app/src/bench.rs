//! Measures how fast the app is with a folder, without a window.
//!
//! It uses [`Library`](crate::library::Library) and the helper processes as the
//! window does. Nothing here can write to the folder: see `view`.

mod memory;
mod report;
mod view;

use std::path::Path;
use std::time::{Duration, Instant};

use culler_core::PhotoId;

use crate::app;
use crate::library::{LibraryConfig, Size};
use memory::Sampler;
#[cfg(test)]
pub(crate) use memory::sample;
pub use report::{FirstImages, Memory, Report, Times};
use view::{Found, View};

/// How long one run takes at most.
pub const LIMIT: Duration = Duration::from_secs(60);
/// The part of that which is left for the loupe if the grid is not done.
const LOUPE_SHARE: u32 = 4;
/// How many photos the grid shows at once: a large window with small
/// thumbnails.
const PAGE: usize = 50;
/// How often a photo is opened in the loupe, and how many photos lie between.
/// With this distance, none of them has been loaded ahead for another.
const ROUNDS: usize = 5;
const DISTANCE: usize = 4;

/// What the app itself would use.
pub fn config() -> Result<LibraryConfig, String> {
    let program = std::env::current_exe().map_err(|error| error.to_string())?;
    let decoder = program.with_file_name(app::DECODER);
    match app::missing_decoder(&decoder) {
        Some(problem) => Err(problem),
        None => Ok(LibraryConfig::new(decoder)),
    }
}

/// Opens `folder`, goes through its thumbnails page by page, and looks at some
/// photos in the loupe, for at most `limit`. An error says why the folder or
/// the decoder cannot be used.
pub fn measure(folder: &Path, config: LibraryConfig, limit: Duration) -> Result<Report, String> {
    let memory = Sampler::start();
    let start = Instant::now();
    let end = start + limit;
    let mut view = View::open(folder, config);
    let mut report = Report {
        is_debug_build: cfg!(debug_assertions),
        ..Report::default()
    };
    let is_complete = go_through(&mut view, start, limit, &mut report)?;
    report.stopped_early = !is_complete || Instant::now() >= end;
    report.seconds = seconds(start.elapsed());
    report.memory = memory.finish();
    Ok(report)
}

/// Returns whether there was time for everything.
fn go_through(
    view: &mut View,
    start: Instant,
    limit: Duration,
    report: &mut Report,
) -> Result<bool, String> {
    let end = start + limit;
    if !view.wait(end, |view| view.is_listed())? {
        return Ok(false);
    }
    let listed = Instant::now();
    report.list_seconds = Some(seconds(listed - start));
    let photos = view.photos();
    report.photos = Some(photos.len());

    let mut grid = Grid::new(&photos);
    let grid_end = end - limit / LOUPE_SHARE;
    let has_first = grid.finish_page(view, grid_end)?;
    report.first_images = FirstImages {
        wanted: photos.len().min(PAGE),
        done: grid.shown + grid.failed,
        seconds: (has_first && !photos.is_empty()).then(|| seconds(start.elapsed())),
    };
    grid.finish(view, grid_end)?;
    if grid.shown > 0 {
        let rate = grid.shown as f64 / listed.elapsed().as_secs_f64();
        report.images_per_second = Some(report::round(rate, 10.0));
    }

    let first = &photos[..photos.len().min(PAGE)];
    // Without a single thumbnail there is nothing to open.
    let has_looked = grid.shown == 0 || use_loupe(view, first, end, report)?;
    // With the time that is left, for the memory.
    let is_finished = grid.finish(view, end)?;
    (report.grid_images, report.not_shown) = (grid.shown, grid.failed);
    Ok(has_looked && is_finished)
}

fn seconds(time: Duration) -> f64 {
    report::round(time.as_secs_f64(), 1000.0)
}

/// Goes through the thumbnails, one screen after another.
struct Grid<'a> {
    photos: &'a [PhotoId],
    /// Where the page on screen begins.
    top: usize,
    /// Those on this page that are still to come.
    awaited: Vec<PhotoId>,
    shown: usize,
    failed: usize,
}

impl<'a> Grid<'a> {
    fn new(photos: &'a [PhotoId]) -> Self {
        Self {
            photos,
            top: 0,
            awaited: photos.iter().take(PAGE).copied().collect(),
            shown: 0,
            failed: 0,
        }
    }

    fn page(&self, top: usize) -> &'a [PhotoId] {
        let from = top.min(self.photos.len());
        &self.photos[from..(from + PAGE).min(self.photos.len())]
    }

    /// Returns whether all of this page came in time.
    fn finish_page(&mut self, view: &mut View, until: Instant) -> Result<bool, String> {
        // As in the window: what comes next first, then what was before.
        let before = match self.top {
            0 => &[],
            top => self.page(top - PAGE),
        };
        let near = [self.page(self.top + PAGE), before].concat();
        view.look_at(None, self.page(self.top), &near);
        view.wait(until, |view| {
            self.awaited.retain(|&id| match view.find(id, Size::Grid) {
                Found::Loading => true,
                Found::Ready => {
                    self.shown += 1;
                    false
                }
                Found::Failed => {
                    self.failed += 1;
                    false
                }
            });
            self.awaited.is_empty()
        })
    }

    /// Returns whether there was time for all pages.
    fn finish(&mut self, view: &mut View, until: Instant) -> Result<bool, String> {
        while self.finish_page(view, until)? {
            if self.top + PAGE >= self.photos.len() {
                return Ok(true);
            }
            self.top += PAGE;
            self.awaited = self.page(self.top).to_vec();
        }
        Ok(false)
    }
}

/// Opens photos that nothing was prepared for, and from each of them goes on to
/// the next one, once that is ready. Returns whether there was time for all.
fn use_loupe(
    view: &mut View,
    photos: &[PhotoId],
    end: Instant,
    report: &mut Report,
) -> Result<bool, String> {
    let (mut not_ahead, mut ahead) = (Vec::new(), Vec::new());
    let mut is_in_time = true;
    for at in (0..photos.len()).step_by(DISTANCE).take(ROUNDS) {
        not_ahead.extend(show(view, photos, at, end)?);
        if at + 1 < photos.len() {
            ahead.extend(show(view, photos, at + 1, end)?);
        }
        is_in_time = Instant::now() < end;
        if !is_in_time {
            break;
        }
    }
    report.loupe_not_ahead = Times::of(not_ahead);
    report.loupe_ahead = Times::of(ahead);
    Ok(is_in_time)
}

/// Shows a photo in the loupe, and then waits until its neighbors are ready.
/// Returns how long the photo took, unless it cannot be shown or the time is
/// over.
fn show(
    view: &mut View,
    photos: &[PhotoId],
    at: usize,
    end: Instant,
) -> Result<Option<Duration>, String> {
    let next = photos.get(at + 1);
    let previous = &photos[at.saturating_sub(1)..at];
    let near: Vec<_> = next.into_iter().chain(previous).copied().collect();
    let start = Instant::now();
    view.look_at(Some(photos[at]), &[], &near);
    for &id in &near {
        view.find(id, Size::Large);
    }
    let mut found = Found::Loading;
    view.wait(end, |view| {
        found = view.draw(photos[at], Size::Large);
        found != Found::Loading
    })?;
    let time = start.elapsed();
    view.wait(end, |view| {
        let mut states = near.iter().map(|&id| view.find(id, Size::Large));
        states.all(|state| state != Found::Loading)
    })?;
    Ok((found == Found::Ready).then_some(time))
}
