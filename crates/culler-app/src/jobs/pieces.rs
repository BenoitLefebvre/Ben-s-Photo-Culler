//! Photos that are looked at closely: each has its sensor data unpacked in a helper
//! of its own, and pieces are developed from that where the user looks.
//!
//! The window says in each frame what it shows, as a [`Wish`]. One job at a time
//! makes the pieces that are missing for it, and looks at the wish again after each
//! part. So nothing has to be dropped when the user moves on.

use std::collections::{HashMap, HashSet};
use std::io;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use culler_core::PhotoId;
use culler_develop::{
    Brightness, Noise, Params, Whole, aligns_colors, noise_patches, uses_lens_profile, whole,
};
use culler_image::{ColorShift, Frame, KeepError, KeptRaw, PixelBuf, Sensor};
use eframe::egui::Rect;
use memmap2::MmapMut;

use super::render::{Tools, geometry, problem};
use super::{Facts, Job, Look, Problem, Recipe, Size};

/// The side of a piece in its own pixels. Each is one texture.
pub(crate) const SIDE: u32 = 512;
/// How long a photo stays unpacked after it was last asked for, so that zooming out
/// and in again takes no time.
const IDLE: Duration = Duration::from_secs(2);
/// How long nothing is tried for a view for which the system had no memory.
pub(crate) const SHORT_OF_MEMORY: Duration = Duration::from_secs(5);
/// How long the view rests before anything is made around it.
pub(crate) const AT_REST: Duration = Duration::from_millis(150);

/// What the helper of one photo can do. See [`KeptRaw`], which tests replace.
pub(crate) trait Kept: Send + Sync {
    fn keep(&self) -> Result<Sensor, KeepError>;
    fn pieces(
        &self,
        frames: &[Frame],
        by: u32,
        multipliers: [f32; 3],
        shift: &ColorShift,
    ) -> Result<Vec<Sensor>, KeepError>;
    fn color_shift(&self) -> Result<ColorShift, KeepError>;
    fn end(&self);
    fn moved_to(&self, path: PathBuf);
}

impl Kept for KeptRaw {
    fn keep(&self) -> Result<Sensor, KeepError> {
        self.keep()
    }

    fn pieces(
        &self,
        frames: &[Frame],
        by: u32,
        multipliers: [f32; 3],
        shift: &ColorShift,
    ) -> Result<Vec<Sensor>, KeepError> {
        self.pieces(frames, by, multipliers, shift)
    }

    fn color_shift(&self) -> Result<ColorShift, KeepError> {
        self.color_shift()
    }

    fn end(&self) {
        self.end();
    }

    fn moved_to(&self, path: PathBuf) {
        self.moved_to(path);
    }
}

/// Which piece of which photo, with which edits. Never the same for two pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct PieceKey {
    pub photo: PhotoId,
    /// The state of the photo that it shows.
    pub revision: u64,
    /// 1 if it has every pixel, 2 for half as many across and down.
    pub by: u32,
    pub column: u32,
    pub row: u32,
}

/// The pixels of one piece. They go back to the system as soon as they are dropped.
/// On macOS, the usual memory of hundreds of pictures of this size would stay with
/// the app, which then uses it for nothing else: that was 260 MB.
#[derive(Debug)]
pub(crate) struct Pixels {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGB.
    pub rgb: MmapMut,
}

impl Pixels {
    /// Copies them. Fails if the system has no memory left.
    pub fn new(width: u32, height: u32, from: &[u8]) -> io::Result<Self> {
        let mut rgb = MmapMut::map_anon(from.len())?;
        rgb.copy_from_slice(from);
        Ok(Self { width, height, rgb })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Piece {
    pub key: PieceKey,
    /// The size of the whole photo as shown, in such pixels.
    pub size: (u32, u32),
    /// Where the piece is in it.
    pub place: Frame,
    /// With one more pixel on each side where the photo goes on.
    pub image: Arc<Pixels>,
    /// Those with the same number appear together.
    pub group: u64,
}

/// What is on screen of a photo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Wish {
    pub revision: u64,
    pub by: u32,
    /// As fractions of the photo as shown.
    pub visible: Rect,
}

/// Some columns and rows of pieces.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Area {
    columns: Range<u32>,
    rows: Range<u32>,
}

impl Area {
    /// Those in `visible` and `more` around them, of a photo of this `size`.
    pub fn of((width, height): (u32, u32), visible: Rect, more: u32) -> Self {
        let span = |from: f32, to: f32, length: u32| {
            let count = length.div_ceil(SIDE).max(1);
            let at = |part: f32| part.clamp(0.0, 1.0) * length as f32 / SIDE as f32;
            let first = (at(from).floor() as u32).min(count - 1);
            let end = (at(to).ceil() as u32).clamp(first + 1, count);
            first.saturating_sub(more)..(end + more).min(count)
        };
        Self {
            columns: span(visible.left(), visible.right(), width),
            rows: span(visible.top(), visible.bottom(), height),
        }
    }

    pub fn count(&self) -> usize {
        self.columns.len() * self.rows.len()
    }

    pub fn keys(&self, photo: PhotoId, wish: &Wish) -> impl Iterator<Item = PieceKey> + use<> {
        let (columns, Wish { revision, by, .. }) = (self.columns.clone(), *wish);
        self.rows.clone().flat_map(move |row| {
            columns.clone().map(move |column| PieceKey {
                photo,
                revision,
                by,
                column,
                row,
            })
        })
    }
}

/// How one state of a photo is developed.
struct Plan {
    revision: u64,
    whole: Whole,
    brightness: OnceLock<Arc<Brightness>>,
    /// What the lens has shifted, which pieces are without. Nothing if the edits do not
    /// ask for that.
    shift: OnceLock<ColorShift>,
    /// With every pixel, and with half of them.
    noise: [OnceLock<Noise>; 2],
}

#[derive(Default)]
struct State {
    /// What is known once it is unpacked.
    about: Option<Arc<Sensor>>,
    plan: Option<Arc<Plan>>,
    wish: Option<Wish>,
    /// For this, there was no room in memory to make what is around it.
    no_room_for: Option<Wish>,
    /// For this, the system had no memory at that moment.
    no_memory_for: Option<(Wish, Instant)>,
    /// Whether some of what is on screen is missing and will come.
    is_awaited: bool,
    /// It is not on screen: only the view is made that it will have there.
    is_ahead: bool,
    has_ended: bool,
}

/// One photo that is looked at closely.
pub(crate) struct Closeup {
    number: u64,
    pub file_revision: u64,
    kept: Box<dyn Kept>,
    state: Mutex<State>,
    /// When it was last asked for, and when the view last moved.
    times: Mutex<(Instant, Instant)>,
    ended: Condvar,
}

impl Closeup {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn times(&self) -> MutexGuard<'_, (Instant, Instant)> {
        self.times.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Says what is on screen. To be called in each frame.
    pub fn ask(&self, wish: Wish) {
        let now = Instant::now();
        let has_moved = {
            let mut state = self.lock();
            state.is_ahead = false;
            state.wish.replace(wish) != Some(wish)
        };
        let mut times = self.times();
        times.0 = now;
        if has_moved {
            times.1 = now;
        }
    }

    /// Says what will be on screen once the user goes on to this photo.
    pub fn ask_ahead(&self, wish: Wish) {
        self.ask(wish);
        let mut state = self.lock();
        state.is_ahead = true;
        state.is_awaited = false;
    }

    pub fn is_ahead(&self) -> bool {
        self.lock().is_ahead
    }

    /// How long the view has been the same.
    pub fn rest(&self) -> Duration {
        self.times().1.elapsed()
    }

    /// Whether what is around this can be made. Else it would be tried in each frame.
    pub fn has_room_around(&self, wish: &Wish) -> bool {
        self.lock().no_room_for.as_ref() != Some(wish)
    }

    /// Notes that the system has no memory for what is on screen now.
    pub fn note_lack_of_memory(&self) {
        let mut state = self.lock();
        state.no_memory_for = state.wish.map(|wish| (wish, Instant::now()));
    }

    /// Whether that was so a moment ago. It is tried again later, or once something
    /// else is on screen.
    pub fn lacks_memory_for(&self, wish: &Wish) -> bool {
        let lack = self.lock().no_memory_for;
        lack.is_some_and(|(of, since)| of == *wish && since.elapsed() < SHORT_OF_MEMORY)
    }

    /// Says whether some of what is on screen is missing and will come.
    pub fn await_pieces(&self, awaits: bool) {
        self.lock().is_awaited = awaits;
    }

    fn is_awaited(&self) -> bool {
        let state = self.lock();
        state.is_awaited && state.wish.is_some() && !state.has_ended
    }

    /// Nobody looks at it closely any more.
    pub fn leave(&self) {
        self.lock().wish = None;
    }

    pub fn is_kept(&self) -> bool {
        self.lock().about.is_some()
    }

    pub fn is_asked_for(&self) -> bool {
        self.lock().wish.is_some()
    }

    fn has_ended(&self) -> bool {
        self.lock().has_ended
    }

    /// The size of the photo as shown in this state. `None` until that is known.
    pub fn size(&self, wish: &Wish) -> Option<(u32, u32)> {
        let plan = self.lock().plan.clone()?;
        (plan.revision == wish.revision).then(|| plan.whole.size(wish.by))
    }

    /// Ends the helper at once. What waits for it returns.
    pub fn end(&self) {
        self.lock().has_ended = true;
        self.kept.end();
        self.ended.notify_all();
    }

    /// Waits until nobody has asked for it for some time, or until it is ended.
    fn wait_until_idle(&self) {
        let mut state = self.lock();
        while !state.has_ended {
            let left = IDLE.saturating_sub(self.times().0.elapsed());
            if left.is_zero() {
                return;
            }
            let waited = self.ended.wait_timeout(state, left);
            state = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// `None` if it is not unpacked, or if the camera is not known.
    fn plan(&self, revision: u64, recipe: &Recipe) -> Option<Arc<Plan>> {
        let mut state = self.lock();
        if let Some(plan) = state.plan.as_ref().filter(|plan| plan.revision == revision) {
            return Some(Arc::clone(plan));
        }
        let about = state.about.clone()?;
        let edits = recipe.develop.as_ref();
        let params = edits.map(Params::from_develop).unwrap_or_default();
        let with_lens = edits.is_some_and(uses_lens_profile);
        let geometry = geometry(recipe, about.orientation);
        let plan = Arc::new(Plan {
            revision,
            whole: whole(&about, &geometry, &params, with_lens)?,
            brightness: OnceLock::new(),
            shift: match edits.is_some_and(aligns_colors) {
                true => OnceLock::new(),
                false => ColorShift::default().into(),
            },
            noise: Default::default(),
        });
        state.plan = Some(Arc::clone(&plan));
        Some(plan)
    }
}

/// The photos that are looked at closely.
#[derive(Default)]
pub(crate) struct Closeups {
    all: Mutex<HashMap<PhotoId, Arc<Closeup>>>,
    last: AtomicU64,
}

impl Closeups {
    fn lock(&self) -> MutexGuard<'_, HashMap<PhotoId, Arc<Closeup>>> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn number(&self) -> u64 {
        self.last.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// The one of a photo, for the file it has now.
    pub fn get(&self, photo: PhotoId) -> Option<Arc<Closeup>> {
        let all = self.lock();
        all.get(&photo).filter(|one| !one.has_ended()).cloned()
    }

    /// Nobody looks at the others any more. They stay for a moment.
    pub fn leave_all_but(&self, photos: &[PhotoId]) {
        for (photo, closeup) in &*self.lock() {
            if !photos.contains(photo) && !closeup.is_ahead() {
                closeup.leave();
            }
        }
    }

    /// Ends those that are looked at only ahead, except of these photos.
    pub fn end_ahead(&self, but: &[PhotoId]) {
        self.end_where(|photo, closeup| closeup.is_ahead() && !but.contains(&photo));
    }

    pub fn end_all_left(&self) {
        self.end_where(|_, closeup| !closeup.is_asked_for());
    }

    fn end_where(&self, is_over: impl Fn(PhotoId, &Closeup) -> bool) {
        self.lock().retain(|&photo, closeup| {
            let is_over = is_over(photo, closeup);
            if is_over {
                closeup.end();
            }
            !is_over
        });
    }

    pub fn has_ahead(&self) -> bool {
        self.lock().values().any(|closeup| closeup.is_ahead())
    }

    /// Whether pieces on screen of another photo are missing.
    pub fn are_others_awaited(&self, photo: PhotoId) -> bool {
        let all = self.lock();
        all.iter()
            .any(|(&other, closeup)| other != photo && closeup.is_awaited())
    }

    pub fn end(&self, photo: PhotoId) {
        if let Some(closeup) = self.lock().remove(&photo) {
            closeup.end();
        }
    }

    pub fn end_all(&self) {
        for (_, closeup) in self.lock().drain() {
            closeup.end();
        }
    }

    pub fn moved_to(&self, photo: PhotoId, path: PathBuf) {
        if let Some(closeup) = self.lock().get(&photo) {
            closeup.kept.moved_to(path);
        }
    }

    /// Ends all that nobody looks at but the one left last.
    fn end_left(&self) {
        let mut all = self.lock();
        let left = all.iter().filter(|(_, closeup)| !closeup.is_asked_for());
        let mut left: Vec<_> = left.map(|(&id, one)| (one.times().0, id)).collect();
        left.sort();
        left.pop();
        for (_, id) in left {
            if let Some(closeup) = all.remove(&id) {
                closeup.end();
            }
        }
    }
}

/// A part of a photo that was read, to be developed.
struct Read {
    job: culler_develop::Job,
    sensor: Sensor,
    /// Another part follows, with which this one is to appear.
    has_partner: bool,
}

/// Which parts to make, as long as the same is on screen.
#[derive(Default)]
struct Course {
    of: Option<(u32, Area)>,
    jobs: Vec<culler_develop::Job>,
}

impl Tools {
    /// Work ahead of the user waits as long as pieces on screen are missing. To be
    /// called when that may have changed.
    pub fn hold_work_ahead(&self) {
        // Held until the queue knows, so that the last one to look is right.
        let all = self.closeups.lock();
        let is_awaited = all.values().any(|closeup| closeup.is_awaited());
        self.queue.hold_ahead(is_awaited);
    }

    /// Begins to look closely at a photo. `bytes` is what it takes unpacked.
    pub fn look_closely(
        self: &Arc<Self>,
        photo: PhotoId,
        file_revision: u64,
        kept: Box<dyn Kept>,
        bytes: usize,
    ) -> Arc<Closeup> {
        self.closeups.end(photo);
        // Never more than two: this one, and the one left last. Compared photos are
        // all on screen.
        self.closeups.end_ahead(&[]);
        self.closeups.end_left();
        let now = Instant::now();
        let closeup = Arc::new(Closeup {
            number: self.closeups.number(),
            file_revision,
            kept,
            state: Mutex::default(),
            times: Mutex::new((now, now)),
            ended: Condvar::new(),
        });
        self.change_images(|images| images.reserve(closeup.number, bytes));
        self.closeups.lock().insert(photo, Arc::clone(&closeup));
        let (tools, one) = (Arc::clone(self), Arc::clone(&closeup));
        // Not when a frame is drawn: a hidden window draws none.
        thread::spawn(move || {
            one.wait_until_idle();
            one.end();
            tools.change_images(|images| images.release(one.number));
            let mut all = tools.closeups.lock();
            if all
                .get(&photo)
                .is_some_and(|other| Arc::ptr_eq(other, &one))
            {
                all.remove(&photo);
            }
            drop(all);
            tools.hold_work_ahead();
        });
        closeup
    }

    /// Unpacks a photo.
    pub(super) fn keep(&self, job: &Job) -> Result<(), Trouble> {
        let Some(closeup) = self.closeups.get(job.photo) else {
            return Ok(());
        };
        // It may have been left while this waited.
        if !closeup.is_kept() && closeup.is_asked_for() {
            let about = closeup.kept.keep();
            let about = about.map_err(|error| trouble(job, error))?;
            closeup.lock().about = Some(Arc::new(about));
        }
        Ok(())
    }

    /// Makes what is missing of a photo on screen, as long as somebody looks at it.
    pub(super) fn make_pieces(&self, job: &Job) -> Result<(), Trouble> {
        let Some(closeup) = self.closeups.get(job.photo).filter(|one| one.is_kept()) else {
            return Ok(());
        };
        let Some(plan) = closeup.plan(job.revision, &job.recipe) else {
            return Err(impossible());
        };
        // Those that are being made.
        let claimed = Mutex::new(HashSet::new());
        let claimed = &claimed;
        let (closeup, plan) = (&*closeup, &*plan);
        thread::scope(|scope| {
            // Hands over only what is waited for, so there are never more than two
            // parts in memory.
            let (sender, parts) = sync_channel(0);
            scope.spawn(move || {
                let mut course = Course::default();
                loop {
                    let next = self.next_part(job, closeup, plan, claimed, &mut course);
                    let Some(next) = next.transpose() else {
                        return;
                    };
                    let is_over = next.is_err();
                    if sender.send(next).is_err() || is_over {
                        return;
                    }
                }
            });
            let mut finished = Vec::new();
            let mut result = Ok(());
            for part in parts {
                let made = part.and_then(|part| {
                    finished.extend(self.develop_part(job, closeup, plan, &part)?);
                    Ok(part.has_partner)
                });
                match made {
                    Ok(true) => {}
                    Ok(false) => self.show_pieces(std::mem::take(&mut finished), claimed),
                    Err(trouble) => {
                        result = Err(trouble);
                        break;
                    }
                }
            }
            self.show_pieces(finished, claimed);
            result
        })
    }

    /// Reads what is needed next: what is on screen, nearest to the middle first,
    /// and then a little around it. `None` if there is nothing more to do.
    fn next_part(
        &self,
        job: &Job,
        closeup: &Closeup,
        plan: &Plan,
        claimed: &Mutex<HashSet<PieceKey>>,
        course: &mut Course,
    ) -> Result<Option<Read>, Trouble> {
        let (wish, is_ahead) = {
            let state = closeup.lock();
            (state.wish.filter(|_| !state.has_ended), state.is_ahead)
        };
        // The photo on screen comes first. It is asked for again after that.
        if is_ahead && self.queue.holds_ahead() {
            return Ok(None);
        }
        let Some(wish) = wish.filter(|wish| wish.revision == plan.revision) else {
            return Ok(None);
        };
        let whole = &plan.whole;
        let size = whole.size(wish.by);
        let missing = |area: &Area, is_ahead: bool| -> Vec<PieceKey> {
            let claimed = claimed.lock().unwrap_or_else(PoisonError::into_inner);
            let images = self.images();
            let keys = area.keys(job.photo, &wish);
            let missing: Vec<_> = keys
                .filter(|key| !images.has_piece(key) && !claimed.contains(key))
                .collect();
            // Else they would push each other out without end.
            if is_ahead && !missing.is_empty() && !images.has_room_ahead(missing.len()) {
                drop(images);
                closeup.lock().no_room_for = Some(wish);
                return Vec::new();
            }
            missing
        };
        let mut area = Area::of(size, wish.visible, 0);
        let mut needed = missing(&area, is_ahead);
        // That would hold up the large images of others, which are not there yet.
        let others_wait =
            || self.queue.others_wait(job.photo) || self.closeups.are_others_awaited(job.photo);
        if needed.is_empty() && !is_ahead && closeup.rest() >= AT_REST && !others_wait() {
            area = Area::of(size, wish.visible, 1);
            needed = missing(&area, true);
        }
        if needed.is_empty() {
            return Ok(None);
        }
        let of = Some((wish.by, area));
        let is_new = course.of != of;
        let is_needed = |part: &culler_develop::Job| {
            let inside = |at: u32, start: u32, length: u32| (start..start + length).contains(&at);
            needed.iter().any(|key| {
                inside(key.column * SIDE, part.pieces.left, part.pieces.width)
                    && inside(key.row * SIDE, part.pieces.top, part.pieces.height)
            })
        };
        course.jobs.retain(is_needed);
        let mut is_first_of_two = false;
        if is_new || course.jobs.is_empty() {
            course.of = of;
            course.jobs.clear();
            for part in rectangles(&needed, size) {
                let jobs = whole.jobs(part, SIDE, wish.by);
                if jobs.is_empty() {
                    return Err(impossible());
                }
                course.jobs.extend(jobs);
            }
            is_first_of_two = course.jobs.len() == 2;
        }
        let middle = wish.visible.center();
        let (x, y) = (middle.x * size.0 as f32, middle.y * size.1 as f32);
        let distance = |part: &culler_develop::Job| {
            let Frame {
                left,
                top,
                width,
                height,
            } = part.pieces;
            let away = |at: f32, start: u32, length: u32| {
                let (start, end) = (start as f32, (start + length) as f32);
                (start - at).max(at - end).max(0.0)
            };
            away(x, left, width).hypot(away(y, top, height))
        };
        let nearest = (0..course.jobs.len())
            .min_by(|&a, &b| distance(&course.jobs[a]).total_cmp(&distance(&course.jobs[b])));
        let Some(part) = nearest.map(|at| course.jobs.swap_remove(at)) else {
            return Ok(None);
        };
        claimed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(pieces_of(&part, job.photo, &wish));
        self.measure(job, closeup, plan, wish.by)?;
        let shift = plan.shift.get().ok_or_else(impossible)?;
        let place = whole.sensor_frame(part.part, wish.by);
        let place = place.ok_or_else(impossible)?;
        let sensors = closeup
            .kept
            .pieces(&[place], wish.by, whole.multipliers(), shift)
            .map_err(|error| trouble(job, error))?;
        let sensor = sensors.into_iter().next().ok_or_else(impossible)?;
        Ok(Some(Read {
            job: part,
            sensor,
            has_partner: is_first_of_two,
        }))
    }

    /// Measures what all pieces of a photo need, unless that is done.
    fn measure(&self, job: &Job, closeup: &Closeup, plan: &Plan, by: u32) -> Result<(), Trouble> {
        let whole = &plan.whole;
        let Some(about) = closeup.lock().about.clone() else {
            return Ok(());
        };
        let key = (job.photo, Size::Large, Look::Developed);
        let beside = {
            let images = self.images();
            let is_current = images.revision(key) == Some(plan.revision);
            images.facts(key).filter(|_| is_current).cloned()
        };
        let shift = match (plan.shift.get(), &beside) {
            (Some(shift), _) => *shift,
            (
                None,
                Some(Facts {
                    shift: Some(shift), ..
                }),
            ) => *shift,
            // The large image went away meanwhile.
            _ => {
                let shift = closeup.kept.color_shift();
                shift.map_err(|error| trouble(job, error))?
            }
        };
        let _ = plan.shift.set(shift);
        let read = |frames: &[Frame], by: u32| {
            let read = closeup.kept.pieces(frames, by, whole.multipliers(), &shift);
            read.map_err(|error| trouble(job, error))
        };
        let level = &plan.noise[usize::from(by == 2)];
        if level.get().is_none() {
            let patches = read(&noise_patches(about.full_size), by)?;
            let noise = whole.noise(&patches).ok_or_else(impossible)?;
            let _ = level.set(noise);
        }
        if plan.brightness.get().is_some() {
            return Ok(());
        }
        let brightness = match beside.and_then(|facts| facts.brightness) {
            Some(brightness) => brightness,
            // It came back from the compressed images, without that.
            None => {
                const BY: u32 = 4;
                let (width, height) = about.full_size;
                let all = Frame {
                    left: 0,
                    top: 0,
                    width: width - width % BY,
                    height: height - height % BY,
                };
                let reduced = read(&[all], BY)?;
                let edge = Size::Large.max_edge().unwrap_or(u32::MAX);
                let reduced = reduced.first().ok_or_else(impossible)?;
                Arc::new(whole.brightness(reduced, edge).ok_or_else(impossible)?)
            }
        };
        let _ = plan.brightness.set(brightness);
        Ok(())
    }

    fn develop_part(
        &self,
        job: &Job,
        closeup: &Closeup,
        plan: &Plan,
        read: &Read,
    ) -> Result<Vec<Piece>, Trouble> {
        if closeup.has_ended() {
            return Ok(Vec::new());
        }
        let (by, part) = (read.sensor.reduced, read.job.part);
        let noise = plan.noise[usize::from(by == 2)].get();
        let (Some(brightness), Some(noise)) = (plan.brightness.get(), noise) else {
            return Err(impossible());
        };
        let image = plan.whole.develop(brightness, noise, &read.sensor, part);
        let image = image.ok_or_else(impossible)?;
        let size = plan.whole.size(by);
        let wish = Wish {
            revision: plan.revision,
            by,
            visible: Rect::NOTHING,
        };
        let keys = pieces_of(&read.job, job.photo, &wish);
        let pieces = keys.map(|key| cut(&image, part, key, size));
        pieces
            .collect::<io::Result<_>>()
            .map_err(|_| Trouble::NoMemory)
    }

    fn show_pieces(&self, mut pieces: Vec<Piece>, claimed: &Mutex<HashSet<PieceKey>>) {
        if pieces.is_empty() {
            return;
        }
        let group = self.closeups.number();
        let keys: Vec<_> = pieces.iter().map(|piece| piece.key).collect();
        self.change_images(|images| {
            for mut piece in pieces.drain(..) {
                piece.group = group;
                images.insert_piece(Arc::new(piece));
            }
        });
        let mut claimed = claimed.lock().unwrap_or_else(PoisonError::into_inner);
        for key in keys {
            claimed.remove(&key);
        }
        drop(claimed);
        self.outbox.wake();
    }
}

/// Why no more pieces are made.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Trouble {
    /// Nobody wants them any more.
    Ended,
    /// The file is not the one that the folder scan found.
    Changed,
    /// The system has none for more pieces now. An image with every pixel would take
    /// far more.
    NoMemory,
    Problem(Problem),
}

fn trouble(job: &Job, error: KeepError) -> Trouble {
    match error {
        KeepError::Ended => Trouble::Ended,
        KeepError::Changed => Trouble::Changed,
        KeepError::Failed(error) => Trouble::Problem(problem(&job.source, &error)),
    }
}

fn impossible() -> Trouble {
    Trouble::Problem(Problem::Photo("its RAW data cannot be developed".into()))
}

/// The pieces that a part is made for.
fn pieces_of(
    part: &culler_develop::Job,
    photo: PhotoId,
    wish: &Wish,
) -> impl Iterator<Item = PieceKey> + use<> {
    let Frame {
        left,
        top,
        width,
        height,
    } = part.pieces;
    let area = Area {
        columns: left / SIDE..(left + width).div_ceil(SIDE),
        rows: top / SIDE..(top + height).div_ceil(SIDE),
    };
    area.keys(photo, wish)
}

/// Covers these pieces, and no others, with few rectangles, in pixels of a photo of
/// this `size`.
fn rectangles(pieces: &[PieceKey], (width, height): (u32, u32)) -> Vec<Frame> {
    let mut places: Vec<_> = pieces.iter().map(|key| (key.row, key.column)).collect();
    places.sort_unstable();
    // Columns, and rows.
    let mut found: Vec<Area> = Vec::new();
    for line in places.chunk_by(|a, b| a.0 == b.0 && a.1 + 1 == b.1) {
        let (row, columns) = (line[0].0, line[0].1..line[line.len() - 1].1 + 1);
        let above = found.iter_mut();
        let mut above = above.filter(|one| one.rows.end == row && one.columns == columns);
        match above.next() {
            Some(above) => above.rows.end += 1,
            None => found.push(Area {
                columns,
                rows: row..row + 1,
            }),
        }
    }
    let found = found.into_iter().map(|Area { columns, rows }| {
        let (left, top) = (columns.start * SIDE, rows.start * SIDE);
        Frame {
            left,
            top,
            width: (columns.end * SIDE).min(width) - left,
            height: (rows.end * SIDE).min(height) - top,
        }
    });
    found.collect()
}

/// Cuts one piece out of a `part` of a photo of this `size`.
fn cut(image: &PixelBuf, part: Frame, key: PieceKey, size: (u32, u32)) -> io::Result<Piece> {
    let span = |at: u32, length: u32, start: u32, limit: u32| {
        let (low, high) = (at * SIDE, ((at + 1) * SIDE).min(length));
        let around = low.saturating_sub(1).max(start)..(high + 1).min(limit);
        (low, high - low, around)
    };
    let (left, width, columns) = span(key.column, size.0, part.left, part.left + part.width);
    let (top, height, rows) = span(key.row, size.1, part.top, part.top + part.height);
    let mut rgb = Vec::with_capacity(columns.len() * rows.len() * 3);
    for row in rows.clone() {
        let line = ((row - part.top) * image.width) as usize;
        let at = |column: u32| (line + (column - part.left) as usize) * 3;
        rgb.extend_from_slice(&image.rgb[at(columns.start)..at(columns.end)]);
    }
    Ok(Piece {
        key,
        size,
        place: Frame {
            left,
            top,
            width,
            height,
        },
        image: Arc::new(Pixels::new(columns.len() as u32, rows.len() as u32, &rgb)?),
        group: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;

    const WISH: Wish = Wish {
        revision: 1,
        by: 1,
        visible: Rect::NOTHING,
    };

    fn keys(places: &[(u32, u32)]) -> Vec<PieceKey> {
        let all = Area {
            columns: 0..9,
            rows: 0..9,
        };
        let all = all.keys(PhotoId(1), &WISH);
        all.filter(|key| places.contains(&(key.column, key.row)))
            .collect()
    }

    #[test]
    fn an_area_has_the_pieces_that_are_seen() {
        let of = |left, top, right, bottom, more| {
            let visible = Rect::from_min_max(pos2(left, top), pos2(right, bottom));
            let Area { columns, rows } = Area::of((5120, 2100), visible, more);
            (columns, rows)
        };
        assert_eq!(of(0.0, 0.0, 1.0, 1.0, 0), (0..10, 0..5));
        assert_eq!(of(0.0, 0.0, 1.0, 1.0, 1), (0..10, 0..5));
        assert_eq!(of(0.21, 0.25, 0.39, 0.45, 0), (2..4, 1..2));
        assert_eq!(of(0.21, 0.25, 0.39, 0.45, 1), (1..5, 0..3));
        // Dragged out of the window, or beyond the edge.
        assert_eq!(of(1.2, -3.0, 1.5, -2.0, 0), (9..10, 0..1));
    }

    #[test]
    fn rectangles_cover_what_is_missing_and_no_more() {
        let size = (1300, 1400);
        let of = |places: &[(u32, u32)]| -> Vec<_> {
            let found = rectangles(&keys(places), size).into_iter();
            found
                .map(|one| (one.left, one.top, one.width, one.height))
                .collect()
        };
        assert_eq!(of(&[]), []);
        let square = [(1, 1), (2, 1), (1, 2), (2, 2)];
        assert_eq!(of(&square), [(512, 512, 788, 888)]);
        // All but one corner.
        let corner = [(0, 0), (0, 1), (1, 1)];
        assert_eq!(of(&corner), [(0, 0, 512, 512), (0, 512, 1024, 512)]);
        assert_eq!(of(&[(0, 0), (2, 0)]).len(), 2);
    }

    #[test]
    fn a_piece_has_its_neighbors_as_far_as_the_photo_goes() {
        let size = (1100, 600);
        let part = Frame {
            left: 511,
            top: 0,
            width: 589,
            height: 600,
        };
        let pixel = |at: u32| {
            let (x, y) = (at % part.width + part.left, at / part.width);
            [(x / 8) as u8, (y / 4) as u8, (x % 8) as u8]
        };
        let image = PixelBuf {
            width: part.width,
            height: part.height,
            rgb: (0..part.width * part.height).flat_map(pixel).collect(),
        };
        let cut = |place| cut(&image, part, keys(&[place])[0], size).unwrap();
        let inner = cut((1, 0));
        assert_eq!((inner.place.left, inner.place.width), (512, 512));
        // At the top there is none.
        assert_eq!((inner.image.width, inner.image.height), (514, 513));
        assert_eq!(inner.image.rgb[..3], [63, 0, 7]);
        let corner = cut((2, 1));
        assert_eq!((corner.place.width, corner.place.height), (76, 88));
        assert_eq!((corner.image.width, corner.image.height), (77, 89));
        assert_eq!(corner.image.rgb[..3], [127, 127, 7]);
    }
}
