//! A trial by hand: do photos that are dragged out of the window arrive, and is
//! the window sound afterwards? It leads through one step after the other, with
//! made-up pictures in a temporary folder.
//!
//! `DRAG_TRIAL_FOLDER` is where the Finder windows open that the pictures are
//! dragged to, and `DRAG_TRIAL_REPORT` the text file with what was seen. Without
//! them, both are in a temporary folder.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use culler_app::drag_out::{self, DragResult};
use culler_core::composed_path;
use eframe::egui::{
    self, Align2, Button, CentralPanel, Color32, FontId, Modifiers, Panel, Pos2, Rect, RichText,
    Sense, Stroke, StrokeKind, TextureHandle, Ui, Vec2, pos2, vec2,
};
use image::{ImageFormat, Rgb, RgbImage};

/// Names that are easy to get wrong on the way.
const NAMES: [&str; 5] = [
    "Picture 1.jpg",
    "Picture 2.jpg",
    "Picture 3 été.jpg",
    "Picture 4 #a b.jpg",
    "Picture 5.jpg",
];
const COLORS: [[u8; 3]; 5] = [
    [176, 74, 66],
    [64, 128, 88],
    [66, 104, 168],
    [170, 122, 44],
    [122, 84, 156],
];
const SIZE: Vec2 = vec2(820.0, 440.0);
const PICTURE: Vec2 = vec2(116.0, 87.0);
const GREEN: Color32 = Color32::from_rgb(120, 200, 130);
const ORANGE: Color32 = Color32::from_rgb(235, 170, 90);
/// How often the folders are looked at.
const LOOK: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Goal {
    /// A Finder window with an empty folder.
    Finder,
    /// Out of the window, back, and into the box.
    Back,
    /// The drag ends without a taker.
    Nothing,
    /// Another app, which is not looked at.
    App,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Start {
    /// When the pointer leaves the window, after egui began the drag.
    OnLeaving,
    /// As soon as the pointer moves with the button down.
    AtOnce,
}

struct Step {
    /// What it answers, as in the plan.
    letters: &'static str,
    count: usize,
    start: Start,
    goal: Goal,
    key: Modifiers,
    text: &'static str,
    /// What is to be seen if it works.
    expected: &'static str,
    can_skip: bool,
}

impl Step {
    const fn new(
        letters: &'static str,
        count: usize,
        goal: Goal,
        text: &'static str,
        expected: &'static str,
    ) -> Self {
        Self {
            letters,
            count,
            start: Start::OnLeaving,
            goal,
            key: Modifiers::NONE,
            text,
            expected,
            can_skip: false,
        }
    }

    const fn holding(self, key: Modifiers) -> Self {
        Self { key, ..self }
    }

    const fn at_once(self) -> Self {
        Self {
            start: Start::AtOnce,
            ..self
        }
    }

    const fn optional(self) -> Self {
        Self {
            can_skip: true,
            ..self
        }
    }
}

const COPIES: &str = "Copies arrive there, and the pictures stay here.";
const IN_BOX: &str = "The box says that all five are back.";

static STEPS: [Step; 13] = [
    Step::new(
        "a, c",
        1,
        Goal::Finder,
        "Open the Finder window. Then drag one picture into it.",
        COPIES,
    ),
    Step::new(
        "a, c",
        5,
        Goal::Finder,
        "Open the next Finder window. Then drag all five pictures into it.",
        COPIES,
    ),
    Step::new(
        "c, d",
        5,
        Goal::Back,
        "Drag the pictures out of this window. Keep holding, come back, and let go over the box.",
        IN_BOX,
    ),
    Step::new(
        "e",
        5,
        Goal::Nothing,
        "Drag the pictures out of this window. Keep holding, and press Esc. Then let go.",
        "The small label under the pointer goes away, and nothing is copied.",
    ),
    Step::new(
        "e",
        5,
        Goal::Nothing,
        "Drag the pictures to the menu bar at the very top of the screen, and let go there.",
        "The small label goes away, and nothing is copied.",
    ),
    Step::new(
        "g",
        5,
        Goal::Finder,
        "Open the next Finder window. Hold the Option key while you drag the pictures into it.",
        COPIES,
    )
    .holding(Modifiers::ALT),
    Step::new(
        "g",
        5,
        Goal::Finder,
        "Open the next Finder window. Hold the Command key while you drag the pictures into it.",
        COPIES,
    )
    .holding(Modifiers::COMMAND),
    Step::new(
        "g",
        5,
        Goal::Back,
        "Hold the Option key. Drag the pictures out of this window, come back, and let go over the box.",
        IN_BOX,
    )
    .holding(Modifiers::ALT),
    Step::new(
        "g",
        5,
        Goal::Back,
        "Hold the Command key. Drag the pictures out of this window, come back, and let go over the box.",
        IN_BOX,
    )
    .holding(Modifiers::COMMAND),
    Step::new(
        "fallback, a",
        5,
        Goal::Finder,
        "Open the next Finder window. Then drag all five pictures into it, as before.",
        COPIES,
    )
    .at_once(),
    Step::new(
        "fallback, d",
        5,
        Goal::Back,
        "Drag the pictures straight into the box, without leaving this window.",
        IN_BOX,
    )
    .at_once(),
    Step::new(
        "b",
        5,
        Goal::App,
        "Open a new email. Drag the pictures into it. You do not have to send it.",
        "All five pictures are in the email.",
    )
    .optional(),
    Step::new(
        "b",
        5,
        Goal::App,
        "Drag the pictures onto the icon of a photo editor in the Dock.",
        "The editor opens all five.",
    )
    .optional(),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Answer {
    Worked,
    Failed,
    Skipped,
}

/// Whether one click still selects after a drag.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Click {
    /// On its first press.
    Worked,
    /// The user had to press more than once.
    WorkedAfter(usize),
    Failed,
}

/// What the program has seen by itself in one step.
#[derive(Default)]
struct Seen {
    /// With the seconds since the step began.
    lines: Vec<(f32, String)>,
    /// Pictures that came back into the window, by their place in `NAMES`.
    returned: BTreeSet<usize>,
    copies: usize,
    /// The key that the step asks for was down during the drag.
    had_key: bool,
    ends: usize,
    presses: usize,
    /// Drawn while macOS had the drag: the window is not frozen.
    frames: usize,
}

struct Done {
    seen: Seen,
    answer: Answer,
    click: Option<Click>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Drag,
    /// The answer to the drag is there. Now one picture is to be clicked.
    Click(Answer),
}

/// Where in the trial it is, apart from any window.
struct Guide {
    done: Vec<Done>,
    phase: Phase,
    seen: Seen,
    began: Instant,
}

impl Guide {
    fn new() -> Self {
        Self {
            done: Vec::new(),
            phase: Phase::Drag,
            seen: Seen::default(),
            began: Instant::now(),
        }
    }

    fn step(&self) -> Option<&'static Step> {
        STEPS.get(self.done.len())
    }

    /// The picture to click after this step, another one each time.
    fn target(&self) -> usize {
        (self.done.len() * 2 + 2) % NAMES.len()
    }

    fn note(&mut self, line: impl Into<String>) {
        let line = line.into();
        // A key or a hovering that goes on is one line.
        if self.seen.lines.last().is_none_or(|(_, last)| *last != line) {
            let seconds = self.began.elapsed().as_secs_f32();
            self.seen.lines.push((seconds, line));
        }
    }

    fn answer(&mut self, answer: Answer) {
        if answer == Answer::Skipped {
            self.finish(answer, None);
        } else {
            self.seen.presses = 0;
            self.phase = Phase::Click(answer);
        }
    }

    /// The button went down on a picture.
    fn press(&mut self) {
        self.seen.presses += 1;
    }

    /// egui took it for a click.
    fn click(&mut self, picture: usize) {
        let Phase::Click(answer) = self.phase else {
            return;
        };
        if picture == self.target() {
            let click = match self.seen.presses {
                0 | 1 => Click::Worked,
                more => Click::WorkedAfter(more),
            };
            self.finish(answer, Some(click));
        }
    }

    fn click_failed(&mut self) {
        if let Phase::Click(answer) = self.phase {
            self.finish(answer, Some(Click::Failed));
        }
    }

    fn finish(&mut self, answer: Answer, click: Option<Click>) {
        let seen = std::mem::take(&mut self.seen);
        self.done.push(Done {
            seen,
            answer,
            click,
        });
        self.phase = Phase::Drag;
        self.began = Instant::now();
    }

    /// What the program saw of this step so far, for the user.
    fn progress(&self) -> Option<(bool, String)> {
        let step = self.step()?;
        let (now, all) = match step.goal {
            Goal::Finder => (self.seen.copies, step.count),
            Goal::Back => (self.seen.returned.len(), step.count),
            Goal::Nothing | Goal::App => return None,
        };
        let what = match step.goal {
            Goal::Finder => "arrived",
            _ => "came back",
        };
        let mut text = format!("{now} of {all} {what}");
        let lacks_key = !step.key.is_none() && !self.seen.had_key;
        if lacks_key && self.seen.ends > 0 {
            let _ = write!(text, ", but {} was not held", names_of(step.key));
        }
        Some((now == all && !lacks_key, text))
    }

    fn report(&self, originals: Option<bool>) -> String {
        let mut text = String::from("Trial of dragging pictures out of the window\n");
        for (number, step) in STEPS.iter().enumerate() {
            let _ = write!(
                text,
                "\nStep {} ({}), {}, {}\n  {}\n",
                number + 1,
                step.letters,
                match step.count {
                    1 => "1 picture".to_owned(),
                    many => format!("{many} pictures"),
                },
                match step.start {
                    Start::OnLeaving => "handed over when the pointer leaves the window",
                    Start::AtOnce => "handed over at once",
                },
                step.text,
            );
            let Some(done) = self.done.get(number) else {
                text.push_str("  Not reached.\n");
                continue;
            };
            let answer = match done.answer {
                Answer::Worked => "worked",
                Answer::Failed => "DID NOT WORK",
                Answer::Skipped => "skipped",
            };
            let _ = writeln!(text, "  Answer: {answer}");
            let _ = match done.click {
                None => Ok(()),
                Some(Click::Worked) => writeln!(text, "  One click afterwards: worked"),
                Some(Click::WorkedAfter(presses)) => {
                    writeln!(text, "  One click afterwards: ONLY AT PRESS {presses}")
                }
                Some(Click::Failed) => writeln!(text, "  One click afterwards: DID NOT WORK"),
            };
            let seen = &done.seen;
            let _ = match step.goal {
                Goal::Finder => writeln!(text, "  Copies: {} of {}", seen.copies, step.count),
                Goal::Back => {
                    writeln!(
                        text,
                        "  Came back: {} of {}",
                        seen.returned.len(),
                        step.count
                    )
                }
                Goal::Nothing | Goal::App => Ok(()),
            };
            if !step.key.is_none() && done.answer != Answer::Skipped {
                let held = if seen.had_key { "yes" } else { "NO" };
                let _ = writeln!(text, "  Held {}: {held}", names_of(step.key));
            }
            let _ = writeln!(
                text,
                "  Drags ended: {}, frames drawn meanwhile: {}",
                seen.ends, seen.frames
            );
            for (seconds, line) in &seen.lines {
                let _ = writeln!(text, "  {seconds:6.2} s  {line}");
            }
        }
        let originals = match originals {
            Some(true) => "all there and unchanged",
            Some(false) => "CHANGED OR MISSING",
            None => "not looked at yet",
        };
        let _ = write!(text, "\nOriginals: {originals}\n");
        text
    }
}

fn names_of(keys: Modifiers) -> String {
    let all = [
        (keys.alt, "Option"),
        (keys.command, "Command"),
        (keys.ctrl, "Control"),
        (keys.shift, "Shift"),
    ];
    let held: Vec<_> = all
        .iter()
        .filter(|(is_held, _)| *is_held)
        .map(|(_, name)| *name)
        .collect();
    match held.is_empty() {
        true => "no key".to_owned(),
        false => held.join(" and "),
    }
}

/// `number` begins at 0, and is shown as so many dots.
fn picture(number: usize) -> RgbImage {
    let (width, height) = (480, 360);
    let dots = number as u32 + 1;
    RgbImage::from_fn(width, height, |x, y| {
        let part = width / dots;
        let (dx, dy) = ((x % part).abs_diff(part / 2), y.abs_diff(height / 2));
        if dx * dx + dy * dy < 30 * 30 && x / part < dots {
            Rgb([245, 245, 245])
        } else {
            Rgb(COLORS[number].map(|value| value.saturating_sub((y / 8) as u8)))
        }
    })
}

/// Makes the pictures. Returns their paths and what is in them.
fn make_pictures(folder: &Path) -> std::io::Result<Vec<(PathBuf, Vec<u8>)>> {
    let make = |(number, name): (usize, &&str)| {
        let mut bytes = std::io::Cursor::new(Vec::new());
        let made = picture(number).write_to(&mut bytes, ImageFormat::Jpeg);
        made.map_err(std::io::Error::other)?;
        let path = folder.join(name);
        fs::write(&path, bytes.get_ref())?;
        Ok((path, bytes.into_inner()))
    };
    NAMES.iter().enumerate().map(make).collect()
}

/// Which picture `path` is, also if its accents are spelled differently.
fn picture_at(path: &Path, originals: &[PathBuf]) -> Option<usize> {
    let path = composed_path(path);
    originals
        .iter()
        .position(|original| composed_path(original) == path)
}

enum Task {
    /// Count the copies in this folder from now on.
    Watch(PathBuf),
    Report(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Look {
    copies: usize,
    are_originals_fine: bool,
}

/// All that needs the disk, on a thread of its own.
fn work(
    originals: &[(PathBuf, Vec<u8>)],
    report: &Path,
    tasks: &Receiver<Task>,
    looks: &Sender<Look>,
    ctx: &egui::Context,
) {
    let mut folder = None;
    let mut last = None;
    loop {
        match tasks.recv_timeout(LOOK) {
            Ok(Task::Watch(next)) => folder = Some(next),
            Ok(Task::Report(text)) => {
                if let Err(error) = fs::write(report, text) {
                    eprintln!("The report could not be written: {error}");
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let look = look(originals, folder.as_deref());
        if last != Some(look) {
            last = Some(look);
            let _ = looks.send(look);
            ctx.request_repaint();
        }
    }
}

fn look(originals: &[(PathBuf, Vec<u8>)], folder: Option<&Path>) -> Look {
    let is_same = |path: &Path, bytes: &[u8]| fs::read(path).is_ok_and(|found| found == bytes);
    let is_copied = |(path, bytes): &&(PathBuf, Vec<u8>)| {
        let name = path.file_name().unwrap_or_default();
        folder.is_some_and(|folder| is_same(&folder.join(name), bytes))
    };
    Look {
        copies: originals.iter().filter(is_copied).count(),
        are_originals_fine: originals.iter().all(|(path, bytes)| is_same(path, bytes)),
    }
}

/// Shows a folder in a Finder window. False if that failed.
type Open = fn(&Path) -> bool;

struct Trial {
    guide: Guide,
    pictures: Vec<PathBuf>,
    textures: Vec<TextureHandle>,
    /// Where the folders for the Finder windows are made.
    folder: PathBuf,
    open: Open,
    is_folder_open: bool,
    /// egui drags so many pictures, beginning with this one.
    dragged: Option<(usize, usize)>,
    /// macOS was asked to go on with this drag.
    is_handed_over: bool,
    ended: Rc<RefCell<Vec<DragResult>>>,
    keys: Modifiers,
    was_hovered: bool,
    selected: Option<usize>,
    originals: Option<bool>,
    tasks: Option<Sender<Task>>,
    looks: Receiver<Look>,
    worker: Option<JoinHandle<()>>,
    report: PathBuf,
}

impl Trial {
    fn new(
        ctx: &egui::Context,
        pictures: Vec<(PathBuf, Vec<u8>)>,
        folder: PathBuf,
        report: PathBuf,
        open: Open,
    ) -> Self {
        let textures = (0..NAMES.len())
            .map(|number| {
                let picture = picture(number);
                let size = [picture.width() as usize, picture.height() as usize];
                let picture = egui::ColorImage::from_rgb(size, &picture);
                ctx.load_texture(NAMES[number], picture, egui::TextureOptions::LINEAR)
            })
            .collect();
        let paths = pictures.iter().map(|(path, _)| path.clone()).collect();
        let (tasks, orders) = channel();
        let (found, looks) = channel();
        let (on_thread, target) = (ctx.clone(), report.clone());
        let worker = thread::spawn(move || work(&pictures, &target, &orders, &found, &on_thread));
        let mut trial = Self {
            guide: Guide::new(),
            pictures: paths,
            textures,
            folder,
            open,
            is_folder_open: false,
            dragged: None,
            is_handed_over: false,
            ended: Rc::default(),
            keys: Modifiers::NONE,
            was_hovered: false,
            selected: None,
            originals: None,
            tasks: Some(tasks),
            looks,
            worker: Some(worker),
            report,
        };
        trial.write_report();
        trial
    }

    fn send(&self, task: Task) {
        if let Some(tasks) = &self.tasks {
            let _ = tasks.send(task);
        }
    }

    fn write_report(&mut self) {
        let text = self.guide.report(self.originals);
        self.send(Task::Report(text));
    }

    /// Notes all that has happened since the last frame.
    fn take_news(&mut self, ctx: &egui::Context) {
        while let Ok(look) = self.looks.try_recv() {
            if self.is_folder_open && look.copies != self.guide.seen.copies {
                self.guide.seen.copies = look.copies;
                self.guide.note(format!("Copies: {}", look.copies));
            }
            if self.originals.replace(look.are_originals_fine) != Some(look.are_originals_fine) {
                let state = if look.are_originals_fine {
                    "fine"
                } else {
                    "CHANGED OR MISSING"
                };
                self.guide.note(format!("Originals: {state}"));
                self.write_report();
            }
        }
        for result in self.ended.take() {
            self.guide.seen.ends += 1;
            let was_dropped = result.was_dropped;
            let keys = names_of(drag_out::modifiers());
            self.guide.note(format!(
                "macOS: the drag ended, taken: {was_dropped}, held: {keys}"
            ));
        }
        let (hovered, dropped) = ctx.input(|input| {
            let raw = &input.raw;
            let dropped: Vec<_> = raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_owned())
                .collect();
            (raw.hovered_files.len(), dropped)
        });
        let is_hovered = hovered > 0;
        if is_hovered != self.was_hovered {
            self.was_hovered = is_hovered;
            self.guide.note(match is_hovered {
                true => format!("Window: {hovered} files over it"),
                false => "Window: no files over it any more".to_owned(),
            });
        }
        if !dropped.is_empty() {
            let known: BTreeSet<_> = dropped
                .iter()
                .filter_map(|path| picture_at(path, &self.pictures))
                .collect();
            self.guide.note(format!(
                "Window: {} files dropped, {} of them known",
                dropped.len(),
                known.len()
            ));
            self.guide.seen.returned.extend(known);
        }
        if drag_out::is_dragging_out() {
            self.guide.seen.frames += 1;
            let keys = drag_out::modifiers();
            let asked = self.guide.step().map(|step| step.key);
            self.guide.seen.had_key |= asked.is_some_and(|key| keys.contains(key));
            if keys != self.keys {
                self.keys = keys;
                self.guide.note(format!("Held: {}", names_of(keys)));
            }
            ctx.request_repaint_after(Duration::from_millis(50));
        } else {
            self.keys = Modifiers::NONE;
        }
    }

    /// Hands the drag of egui on to macOS when it is time.
    fn drive_drag(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let Some((first, count)) = self.dragged else {
            return;
        };
        if !ctx.input(|input| input.pointer.primary_down()) {
            self.guide.note("egui: the drag is over");
            self.dragged = None;
            self.is_handed_over = false;
            return;
        }
        let Some(step) = self.guide.step() else {
            return;
        };
        let at = ctx.input(|input| input.pointer.latest_pos());
        let is_inside = at.is_some_and(|at| ctx.content_rect().contains(at));
        let is_due = step.start == Start::AtOnce || !is_inside;
        if self.is_handed_over || !is_due {
            return;
        }
        self.is_handed_over = true;
        let files: Vec<_> = (0..count)
            .map(|index| self.pictures[(first + index) % NAMES.len()].clone())
            .collect();
        let label = label(count);
        let (ended, waker) = (Rc::clone(&self.ended), ctx.clone());
        let done = move |result| {
            ended.borrow_mut().push(result);
            waker.request_repaint();
        };
        let has_begun = drag_out::start_drag(frame, &files, &label, Box::new(done));
        let place = match at {
            _ if is_inside => "inside the window",
            Some(_) => "outside the window",
            None => "gone",
        };
        self.guide.note(format!(
            "macOS: {count} handed over, pointer {place}, accepted: {has_begun}"
        ));
    }

    fn open_folder(&mut self) {
        let folder = self
            .folder
            .join(format!("Drop here {}", self.guide.done.len() + 1));
        if fs::create_dir_all(&folder).is_ok() && (self.open)(&folder) {
            self.is_folder_open = true;
            self.send(Task::Watch(folder));
        } else {
            self.guide.note("The Finder window could not be opened");
        }
    }

    fn answer(&mut self, answer: Answer) {
        self.guide.answer(answer);
        self.after_answer();
    }

    fn after_answer(&mut self) {
        if self.guide.phase == Phase::Drag {
            self.is_folder_open = false;
        }
        self.write_report();
    }

    fn show(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.take_news(&ctx);
        self.show_list(ui);
        CentralPanel::default().show(ui, |ui| {
            ui.add_space(8.0);
            match self.guide.step() {
                Some(step) => {
                    self.show_step(ui, step);
                    ui.add_space(14.0);
                    self.show_pictures(ui, step);
                    ui.add_space(16.0);
                    self.show_box(ui);
                }
                None => self.show_end(ui),
            }
        });
        self.drive_drag(&ctx, frame);
        self.show_label(&ctx);
    }

    fn show_list(&self, ui: &mut Ui) {
        Panel::left("steps")
            .exact_size(150.0)
            .resizable(false)
            .show(ui, |ui| {
                ui.add_space(12.0);
                for (number, step) in STEPS.iter().enumerate() {
                    let done = self.guide.done.get(number);
                    let (state, color) = match done.map(|done| (done.answer, done.click)) {
                        Some((Answer::Skipped, _)) => ("skipped", Color32::GRAY),
                        Some((Answer::Worked, Some(Click::Worked))) => ("worked", GREEN),
                        Some(_) => ("noted", ORANGE),
                        None if number == self.guide.done.len() => ("now", Color32::WHITE),
                        None if step.can_skip => ("if you like", Color32::GRAY),
                        None => ("", Color32::GRAY),
                    };
                    let text = match state {
                        "" => format!("Step {}", number + 1),
                        state => format!("Step {}: {state}", number + 1),
                    };
                    ui.label(RichText::new(text).size(13.0).color(color));
                    ui.add_space(4.0);
                }
            });
    }

    fn show_step(&mut self, ui: &mut Ui, step: &Step) {
        let heading = format!("Step {} of {}", self.guide.done.len() + 1, STEPS.len());
        ui.label(RichText::new(heading).size(14.0).color(Color32::GRAY));
        ui.add_space(2.0);
        let text = match self.guide.phase {
            Phase::Drag => step.text.to_owned(),
            Phase::Click(_) => format!(
                "Now click picture {} once, just to see that it still works.",
                self.guide.target() + 1
            ),
        };
        // The same height for all, so that nothing below moves.
        ui.allocate_ui(vec2(ui.available_width(), 56.0), |ui| {
            ui.set_min_height(56.0);
            ui.label(RichText::new(text).size(20.0).color(Color32::WHITE));
        });
        ui.allocate_ui(vec2(ui.available_width(), 22.0), |ui| {
            ui.set_min_height(22.0);
            if self.guide.phase == Phase::Drag {
                let expected = format!("If it works: {}", step.expected);
                ui.label(RichText::new(expected).size(14.0));
            }
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let button = |text: &str| Button::new(RichText::new(text).size(15.0));
            let size = vec2(0.0, 30.0);
            match self.guide.phase {
                Phase::Drag => {
                    if step.goal == Goal::Finder
                        && ui
                            .add_enabled(
                                !self.is_folder_open,
                                button("Open the Finder window").min_size(size),
                            )
                            .clicked()
                    {
                        self.open_folder();
                    }
                    let can_answer = step.goal != Goal::Finder || self.is_folder_open;
                    for (text, answer) in
                        [("Worked", Answer::Worked), ("Did not work", Answer::Failed)]
                    {
                        let button = button(text).min_size(size);
                        if ui.add_enabled(can_answer, button).clicked() {
                            self.answer(answer);
                        }
                    }
                    if step.can_skip && ui.add(button("Skip").min_size(size)).clicked() {
                        self.answer(Answer::Skipped);
                    }
                }
                Phase::Click(_) => {
                    let button = button("Clicking it does nothing").min_size(size);
                    if ui.add(button).clicked() {
                        self.guide.click_failed();
                        self.after_answer();
                    }
                }
            }
            if self.guide.phase == Phase::Drag
                && let Some((is_all, text)) = self.guide.progress()
            {
                let color = if is_all { GREEN } else { Color32::GRAY };
                ui.add_space(10.0);
                ui.label(RichText::new(text).size(14.0).color(color));
            }
        });
    }

    fn show_pictures(&mut self, ui: &mut Ui, step: &Step) {
        let is_dragging = self.guide.phase == Phase::Drag;
        ui.horizontal(|ui| {
            for number in 0..NAMES.len() {
                let size = PICTURE + vec2(0.0, 22.0);
                let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
                let response = response.on_hover_cursor(egui::CursorIcon::Grab);
                let name = format!("Picture {}", number + 1);
                let info = || {
                    let kind = egui::Role::Button;
                    egui::WidgetInfo::labeled(kind, true, &name)
                };
                response.widget_info(info);
                let place = Rect::from_min_size(rect.min, PICTURE);
                let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
                let painter = ui.painter();
                painter.image(self.textures[number].id(), place, whole, Color32::WHITE);
                painter.text(
                    pos2(place.center().x, rect.bottom()),
                    Align2::CENTER_BOTTOM,
                    &name,
                    FontId::proportional(13.0),
                    Color32::LIGHT_GRAY,
                );
                // All go together, whichever is dragged.
                let is_selected = match self.guide.phase {
                    Phase::Drag => step.count == NAMES.len(),
                    Phase::Click(_) => self.selected == Some(number),
                };
                if is_selected {
                    let stroke = Stroke::new(3.0, Color32::from_rgb(90, 160, 250));
                    painter.rect_stroke(place, 2.0, stroke, StrokeKind::Outside);
                }
                let is_press = response.contains_pointer()
                    && ui.input(|input| input.pointer.primary_pressed());
                if is_press {
                    self.guide.press();
                }
                if response.clicked() {
                    self.selected = Some(number);
                    let before = self.guide.done.len();
                    self.guide.click(number);
                    if self.guide.done.len() > before {
                        self.after_answer();
                    }
                }
                if is_dragging && response.drag_started_by(egui::PointerButton::Primary) {
                    self.guide.note("egui: a drag began");
                    self.selected = None;
                    self.dragged = Some((number, step.count));
                }
            }
        });
    }

    fn show_box(&mut self, ui: &mut Ui) {
        let is_goal = self.guide.phase == Phase::Drag
            && (self.guide.step()).is_some_and(|step| step.goal == Goal::Back);
        if !is_goal {
            return;
        }
        let size = vec2(5.0 * PICTURE.x + 4.0 * ui.spacing().item_spacing.x, 90.0);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let back = self.guide.seen.returned.len();
        let color = match (self.was_hovered, back) {
            (true, _) => Color32::WHITE,
            (_, 5) => GREEN,
            _ => Color32::GRAY,
        };
        let stroke = Stroke::new(1.5, color);
        ui.painter()
            .rect_stroke(rect, 6.0, stroke, StrokeKind::Inside);
        let text = match back {
            0 => "The box: let go here".to_owned(),
            5 => "All five are back".to_owned(),
            some => format!("Only {some} of 5 are back"),
        };
        let font = FontId::proportional(16.0);
        ui.painter()
            .text(rect.center(), Align2::CENTER_CENTER, text, font, color);
    }

    fn show_end(&self, ui: &mut Ui) {
        ui.label(
            RichText::new("That was all. Thank you.")
                .size(22.0)
                .strong(),
        );
        ui.add_space(8.0);
        let (text, color) = match self.originals {
            Some(true) => (
                "The five pictures are all still there and unchanged.",
                GREEN,
            ),
            Some(false) => ("One of the five pictures is gone or changed.", ORANGE),
            None => ("Looking at the five pictures…", Color32::GRAY),
        };
        ui.label(RichText::new(text).size(16.0).color(color));
        ui.add_space(8.0);
        let text = "What was seen is noted. You can close this window and the Finder windows.";
        ui.label(RichText::new(text).size(16.0));
    }

    /// Beside the pointer, as long as egui has the drag.
    fn show_label(&self, ctx: &egui::Context) {
        let Some((_, count)) = self.dragged.filter(|_| !self.is_handed_over) else {
            return;
        };
        let Some(at) = ctx.input(|input| input.pointer.latest_pos()) else {
            return;
        };
        let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("label"));
        let painter = ctx.layer_painter(layer);
        let text = painter.layout_no_wrap(label(count), FontId::proportional(13.0), Color32::WHITE);
        // Where macOS draws its own.
        let start = at + vec2(12.0, 8.0);
        let plate = Rect::from_min_size(start, text.size() + vec2(20.0, 10.0));
        painter.rect_filled(plate, 6.0, Color32::from_gray(33));
        painter.galley(start + vec2(10.0, 5.0), text, Color32::WHITE);
    }
}

fn label(count: usize) -> String {
    match count {
        1 => "1 picture".to_owned(),
        many => format!("{many} pictures"),
    }
}

impl eframe::App for Trial {
    fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
        let before = raw.events.len();
        drag_out::end_drag_input(raw);
        if raw.events.len() > before {
            self.guide.note("egui is told that the button is up");
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        self.show(ui, frame);
    }

    fn on_exit(&mut self) {
        self.write_report();
        // It ends when nobody can ask it for more.
        self.tasks = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        println!("What was seen is in {}", self.report.display());
    }
}

fn open_in_finder(folder: &Path) -> bool {
    let opened = Command::new("/usr/bin/open").arg(folder).status();
    opened.is_ok_and(|status| status.success())
}

fn main() -> eframe::Result {
    let own = tempfile::tempdir().expect("a temporary folder");
    let pictures = own.path().join("Pictures");
    fs::create_dir(&pictures).expect("a folder for the pictures");
    let pictures = make_pictures(&pictures).expect("the pictures");
    let variable = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let folder = variable("DRAG_TRIAL_FOLDER");
    let folder = folder.unwrap_or_else(|| own.path().join("Copies"));
    let report = variable("DRAG_TRIAL_REPORT");
    let report = report.unwrap_or_else(|| std::env::temp_dir().join("drag-trial.txt"));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Dragging pictures out")
            .with_inner_size(SIZE)
            .with_resizable(false),
        ..Default::default()
    };
    eframe::run_native(
        "Dragging pictures out",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_theme(egui::Theme::Dark);
            let trial = Trial::new(&cc.egui_ctx, pictures, folder, report, open_in_finder);
            Ok(Box::new(trial))
        }),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use eframe::egui::{Event, HoveredFile, PointerButton};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    struct Fixture {
        place: tempfile::TempDir,
        pictures: Vec<(PathBuf, Vec<u8>)>,
        harness: Harness<'static, Trial>,
    }

    impl Fixture {
        fn new(scale: f32) -> Self {
            let place = tempfile::tempdir().unwrap();
            let pictures = make_pictures(place.path()).unwrap();
            let (made, folder) = (pictures.clone(), place.path().join("Copies"));
            let report = place.path().join("report.txt");
            let harness = Harness::builder()
                .with_size(SIZE)
                .with_pixels_per_point(scale)
                .build_eframe(|cc| {
                    cc.egui_ctx.set_theme(egui::Theme::Dark);
                    Trial::new(&cc.egui_ctx, made, folder, report, |_| true)
                });
            Self {
                place,
                pictures,
                harness,
            }
        }

        fn click(&mut self, text: &str) {
            self.harness.run_steps(8);
            self.harness.get_by_label(text).click();
            self.harness.run_steps(4);
        }

        #[track_caller]
        fn until(&mut self, text: &str) {
            let start = Instant::now();
            while self.harness.query_by_label_contains(text).is_none() {
                assert!(start.elapsed() < Duration::from_secs(20), "no {text}");
                self.harness.step();
                thread::sleep(Duration::from_millis(10));
            }
        }

        fn guide(&self) -> &Guide {
            &self.harness.state().guide
        }

        /// As if Finder had copied the pictures.
        fn copy(&self, count: usize) {
            let number = self.guide().done.len() + 1;
            let folder = self.place.path().join(format!("Copies/Drop here {number}"));
            for (path, bytes) in &self.pictures[..count] {
                fs::write(folder.join(path.file_name().unwrap()), bytes).unwrap();
            }
        }

        fn drop_all(&mut self) {
            let files = self.pictures.iter().map(|(path, _)| {
                let file: Arc<dyn egui::DroppedFile + Send + Sync> =
                    Arc::new(Dropped(path.clone()));
                file
            });
            self.harness.input_mut().dropped_files = files.collect();
            self.harness.step();
        }

        fn click_target(&mut self) {
            let target = self.guide().target() + 1;
            self.click(&format!("Picture {target}"));
        }

        fn close(mut self) -> String {
            eframe::App::on_exit(self.harness.state_mut());
            fs::read_to_string(self.place.path().join("report.txt")).unwrap()
        }
    }

    #[derive(Debug)]
    struct Dropped(PathBuf);

    impl egui::DroppedFile for Dropped {
        fn path(&self) -> &Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            unreachable!("the trial does not read them")
        }
    }

    #[test]
    fn it_leads_through_all_steps() {
        let mut fixture = Fixture::new(1.0);
        for (number, step) in STEPS.iter().enumerate() {
            fixture.until(&format!("Step {} of {}", number + 1, STEPS.len()));
            match step.goal {
                Goal::Finder => {
                    fixture.click("Open the Finder window");
                    fixture.until(&format!("0 of {} arrived", step.count));
                    fixture.copy(step.count);
                    fixture.until(&format!("{0} of {0} arrived", step.count));
                }
                Goal::Back => {
                    fixture.drop_all();
                    fixture.until("5 of 5 came back");
                }
                Goal::Nothing | Goal::App => {}
            }
            if step.can_skip {
                fixture.click("Skip");
                continue;
            }
            fixture.click("Worked");
            // Another one is not the one that was asked for.
            let target = fixture.guide().target() + 1;
            fixture.until(&format!("Now click picture {target} once"));
            fixture.click_target();
        }
        fixture.until("That was all");
        fixture.until("still there and unchanged");
        let report = fixture.close();
        assert_eq!(report.matches("Answer: worked").count(), 11, "{report}");
        assert_eq!(report.matches("Answer: skipped").count(), 2);
        assert_eq!(report.matches("afterwards: worked").count(), 11);
        assert_eq!(report.matches("Copies: 5 of 5").count(), 4);
        // Nobody held a key, and nothing was dragged.
        assert_eq!(report.matches("Held Option: NO").count(), 2);
        assert_eq!(report.matches("Held Command: NO").count(), 2);
        assert_eq!(report.matches("Came back: 5 of 5").count(), 4);
        assert!(report.contains("Originals: all there and unchanged"));
        assert!(!report.contains("/"), "no paths of this Mac: {report}");
    }

    #[test]
    fn a_failure_and_a_click_that_comes_late_are_noted() {
        let mut fixture = Fixture::new(1.0);
        fixture.click("Open the Finder window");
        fixture.click("Did not work");
        // A press that egui does not take for a click.
        fixture.harness.state_mut().guide.press();
        fixture.click_target();
        fixture.click("Open the Finder window");
        fixture.click("Worked");
        fixture.click("Clicking it does nothing");
        let report = fixture.close();
        assert!(report.contains("Answer: DID NOT WORK"), "{report}");
        assert!(report.contains("One click afterwards: ONLY AT PRESS 2"));
        assert!(report.contains("One click afterwards: DID NOT WORK"));
        assert!(report.contains("Not reached."));
    }

    #[test]
    fn a_changed_original_is_noted() {
        let mut fixture = Fixture::new(1.0);
        fixture.harness.run_steps(3);
        fs::remove_file(&fixture.pictures[4].0).unwrap();
        let start = Instant::now();
        while fixture.harness.state().originals != Some(false) {
            assert!(start.elapsed() < Duration::from_secs(20));
            fixture.harness.step();
            thread::sleep(Duration::from_millis(10));
        }
        let report = fixture.close();
        assert!(report.contains("Originals: CHANGED OR MISSING"), "{report}");
    }

    #[test]
    fn a_drag_is_handed_over_when_the_pointer_leaves() {
        let mut fixture = Fixture::new(1.0);
        let at = fixture.harness.get_by_label("Picture 2").rect().center();
        drag(&mut fixture, at, at + vec2(40.0, 60.0));
        let has = |fixture: &Fixture, text: &str| {
            let lines = &fixture.guide().seen.lines;
            lines.iter().any(|(_, line)| line.contains(text))
        };
        assert!(has(&fixture, "egui: a drag began"));
        assert!(!has(&fixture, "handed over"));
        let outside = Event::PointerMoved(pos2(-20.0, 100.0));
        fixture.harness.event(outside);
        fixture.harness.step();
        // There is no window for macOS to drag from.
        let expected = "1 handed over, pointer outside the window, accepted: false";
        assert!(has(&fixture, expected));
    }

    fn drag(fixture: &mut Fixture, from: Pos2, to: Pos2) {
        fixture.harness.event(Event::PointerMoved(from));
        fixture.harness.event(Event::PointerButton {
            pos: from,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        fixture.harness.event(Event::PointerMoved(to));
        fixture.harness.run_steps(4);
    }

    /// `DRAG_TRIAL_FRAMES=<folder>`, and `-- --ignored`.
    #[test]
    #[ignore = "writes images to DRAG_TRIAL_FRAMES"]
    fn frames() {
        let folder = PathBuf::from(std::env::var_os("DRAG_TRIAL_FRAMES").unwrap());
        for scale in [1.0, 2.0] {
            let mut fixture = Fixture::new(scale);
            let save = |fixture: &mut Fixture, name: &str| {
                fixture.harness.run_steps(4);
                let image = fixture.harness.render().unwrap();
                let name = format!("{name}@{scale}x.png");
                image.save(folder.join(name)).unwrap();
            };
            save(&mut fixture, "trial-1-start");
            fixture.click("Open the Finder window");
            let at = fixture.harness.get_by_label("Picture 2").rect().center();
            drag(&mut fixture, at, at + vec2(40.0, 60.0));
            save(&mut fixture, "trial-2-dragging");
            fixture.harness.event(Event::PointerGone);
            fixture.harness.event(Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            });
            fixture.copy(1);
            fixture.until("1 of 1 arrived");
            save(&mut fixture, "trial-3-arrived");
            fixture.click("Worked");
            save(&mut fixture, "trial-4-click");
            while fixture.guide().done.len() < 8 {
                fixture
                    .harness
                    .state_mut()
                    .guide
                    .finish(Answer::Worked, Some(Click::Worked));
            }
            let hovered = |(path, _): &(PathBuf, Vec<u8>)| HoveredFile {
                path: Some(path.clone()),
                ..Default::default()
            };
            let hovered = fixture.pictures.iter().map(hovered).collect();
            fixture.harness.input_mut().hovered_files = hovered;
            save(&mut fixture, "trial-5-back");
            fixture.harness.input_mut().hovered_files.clear();
            fixture.drop_all();
            save(&mut fixture, "trial-6-all-back");
            while fixture.guide().step().is_some() {
                fixture
                    .harness
                    .state_mut()
                    .guide
                    .finish(Answer::Skipped, None);
            }
            fixture.until("unchanged");
            save(&mut fixture, "trial-7-end");
        }
    }
}
