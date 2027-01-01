# File Work, Compare and App Bundle (Plan 3 of 3) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Move, copy, rename and trash photos without ever losing one or parting it from its sidecar, hand photos to other apps, compare up to four, and ship the whole as a `.app`.

**Architecture:** `culler-core` decides what happens to which file, in which order, and how it is taken back, without touching the disk. One worker thread in `culler-app` carries that out, one all-or-nothing unit at a time, with a journal for crashes. `Library` holds back ratings of a photo while it moves, then follows it to its new path. The window only asks and shows. macOS calls stay in `platform`.

**Tech Stack:** as in Plan 1, plus `rustix` 1 (feature `fs`: `renameat_with`, `statvfs`, `access`, `fcntl_nocache`, all safe) and `block2` 0.6 (completion handlers). Both are in `Cargo.lock` already. Packaging uses `rsvg-convert`, `iconutil`, `install_name_tool`, `codesign`.

**Spec:** `docs/superpowers/specs/2026-12-30-photo-culler-design.md`, mainly "Finishing", "Working with files and other apps", and "Compare" in "Full-screen and compare".

**Order:** this plan comes before Plan 2 (RAW development).

## Global Constraints

All constraints of Plan 1 hold, with these changes and additions:

- The content of an original is never changed. This plan may rename it, move it, copy it and put it in the Trash, only on the user's command.
- No existing file is ever overwritten. There is no permanent delete, with one exception from the spec: the source of a move to another drive, after its copy was verified by size and content hash. An empty file that the app itself made to claim a name is not a photo: it may be removed, but only while it is still empty and the real file is confirmed elsewhere.
- A photo, its paired files and its sidecar are one unit: all of it arrives, or all of it stays.
- `unsafe` is allowed in `culler-image` and in `culler-app/src/platform/macos.rs` **and `src/platform/macos/`** (new: one file per subject, so that people can work side by side).
- Files the app writes besides sidecars and settings: the unsaved note, and new, `file-work.jsonl` in the settings folder, which exists only from the start of file work until it has ended well.
- Tests use temporary folders. exFAT tests make a disk image inside one and attach it there with `hdiutil attach -nobrowse -mountpoint <folder>`, never under `/Volumes`. They are `#[ignore]`d, detach on drop, and fail if the image cannot be made.
- The rules for parallel lanes apply: new code in new files, small hooks in shared ones, window tests in a file per lane.

## What was checked, and what was not

Tried on macOS 27 with small APFS and exFAT disk images, or read in the SDK headers and crate sources:

| Fact | Consequence |
|---|---|
| exFAT: exclusive rename (`RENAME_EXCL`) gives `ENOTSUP`, and there are no hard links. A plain `rename` would overwrite silently. | Claim the name with `File::create_new`, then rename over that empty file, as `sidecars/disk.rs` does. |
| APFS: exclusive rename works, also for a change of case only, and refuses a name that differs from another file only in case. exFAT: a plain rename changes the case; `create_new` refuses a case variant. | A case-only change on exFAT must not claim the name: it would find itself. |
| exFAT lists every name in decomposed form (NFD), even one written composed. | A path the app has built can differ from the listed one. After work on accented names, report the listed form. |
| exFAT: a rename or move takes the `._NAME` companion along, and replaces a stale one at the target. | Never touch `._` files, never count them as clashes. |
| Renames keep the inode. exFAT stores times in steps of 10 ms. | A renamed file can be recognized. Compare times only as read back from the same drive. |
| `cp -p`, and so the usual copy calls, do not keep the creation date in every case. Setting it afterwards works on both file systems. | Set modification and creation time with `File::set_times`. |
| `trashItemAtURL` works on exFAT and returns the place in the Trash. On a drive without a Trash it fails cleanly and leaves the file. | Never fall back to deleting. |
| "Put Back" was recorded for the first file only, of four in a row. An Apple engineer confirms such a bug and knows no good workaround ([thread](https://developer.apple.com/forums/thread/773997)). | Undo is ours. The app never promises "Put Back". |
| `NSWorkspace` lists the apps for a file with the best first, opens many files in one request, and shows many in the Finder. | "Open in" needs nothing else. |
| `NSView.beginDraggingSessionWithItems:event:source:` takes many items, each with its own file URL. winit 0.30 accepts any file drag over its window, always answers "copy", and reports `HoveredFile` and `DroppedFile`, not positions. The `drag` crate does the same work for winit from a made-up mouse event. | Feasible with our own small source object. Which events arrive afterwards is Task 1. |
| Ad hoc signatures are tied to one build, so macOS asks again for folder access after each rebuild ([TN3127](https://developer.apple.com/documentation/technotes/tn3127-inside-code-signing-requirements)). Libraries need a new signature after their paths are changed. | See Task 13. |
| Lightroom Classic 15 and Camera Raw can write `NAME.acr` beside a photo, with masks and AI edits ([Adobe](https://helpx.adobe.com/lightroom-classic/desktop/organize-photos-in-lightroom-classic/create-xmp-acr-files.html), read through a search summary). | It belongs to the photo and goes along. |

Not confirmed: whether exclusive renames work on SMB (the fallback covers both answers); whether a hash read back with caching off really comes from the drive and not from its own buffer; anything on a real network drive or a drive pulled out by hand. Task 14 tries what it can.

## How it works

**Unit.** The least that happens as a whole: usually one photo with its paired files, its sidecar, and companions. A swap or ring of names is one unit of several photos.

**Files of a photo.** `primary`; `paired`; the sidecar in use; any other existing sidecar named after one of its files (`A.CR3.xmp`, `A.JPG.xmp`); and companions: `A.acr`, `A.thm`, `A.wav`, `A.aae`, `A.CR3.dop`, `A.CR3.pp3`. `A.*` companions go along only if no other photo has the base name `A`; otherwise they stay and the plan says so. A photo whose sidecar cannot be attributed (the scan's shared-sidecar problem) and a photo that is a link are left out with the reason.

**Free name.** Names are compared by `file_name_key` (case and accents). A target is taken if another photo **or sidecar** there has the same *base* name, so that `A.JPG` never silently pairs with a foreign `A.CR3`, and never adopts a foreign `A.xmp`. Photos that shared a base name before may share it after. Names that the same batch gives up count as free. "Add a suffix" gives `A-2`, `A-3`, the same for all photos that shared the base name.

**Order inside a unit.** Move and rename: sidecars and companions first, the photo last, so that whoever notices the new name finds everything. Trash: the photo first, the sidecar last. To another drive: copy all under hidden temporary names, verify all, give all their names, only then remove the sources.

**Undo.** One history: Cmd+Z takes back the last thing done, be it a rating or file work. Ratings are forgotten when another folder is opened, as today; file work is remembered until the app ends. Undo is a new plan with the same checks, so it never overwrites either. If the work to be undone did not touch the open folder, the app asks first.

| Done | Undo | Refused, per photo, if |
|---|---|---|
| move, rename | move or rename back | the photo itself changed (size, time or file number), or its old name is taken |
| move to another drive | copy back, verify, remove | the same |
| copy | the copies go to the Trash | photo **or sidecar** of the copy changed |
| Trash | move back out of the Trash | it is no longer there, or its name is taken |
| new folder | remove it | it is not empty |

A sidecar that changed since a move goes back with its photo as it is now. No rating is reverted by undoing a move.

## Review Focus

1. An accented name on an exFAT drive after a rename: the photo keeps its place, rating and thumbnail, and does not vanish and return (Task 6).
2. A star pressed on a photo while it moves: shown at once, and saved in the sidecar at the new place (Task 5).
3. The destination is the photo's own folder, reached through a link or another spelling: nothing happens, and above all nothing is deleted (Tasks 2 and 3).
4. The other drive is full or gone in the middle: every photo is complete somewhere, and the message says how many moved and why the rest did not (Task 4).
5. A lens called `f/2.8` in a name pattern, and a name beginning with a dot, which would hide the photo: solved or shown before anything happens (Task 11).

## Tasks at a glance

| Task | Needs | Can start |
|---|---|---|
| 1 Drag out of the window: trial | – | now |
| 2 Plan file work (core) | – | now |
| 3 Safe steps on disk | – | now |
| 4 Worker, journal, stop and repair | 2, 3, 7 (5 only for the gate's type) | after 2, 3, 7 |
| 5 Ratings and watcher follow a moved photo | – | now |
| 6 `Library` runs file work; one undo history | 2, 4, 5 | after those |
| 7 macOS calls: Trash, apps, choosers | – | now |
| 8 Photo menu and "Open in" | 7, Plan 1 merged | after the merge |
| 9 Window for moving, copying, Trash | 6, 8 | after those |
| 10 Dragging, and new folder | 1, 9 | after those |
| 11 Batch rename window | 6, 8, `lane-names` | after those; beside 9 except the hook lines |
| 12 Compare view | Plan 1 Task 11 merged | after that merge |
| 13 The `.app` and its icon | – | now |
| 14 Trial on real drives, help, spec | all | last |

"Plan 1 merged" means Tasks 10c, 11 and the window parts of 10d, 11b, 11c and 11d: they all touch `app.rs`, `command.rs`, `settings.rs`, `ui/grid.rs` and `ui/toolbar.rs`. Six lanes can start today: 1, 2, 3, 5, 7, 13.

**Files owned.** Tasks 1 and 7 each own their file in `platform/macos/`. Task 7 also makes the `platform/macos/` folder and hooks both files into `platform/mod.rs`; Task 1 adds one line there. Task 5 owns `library/{ratings,track,apply}.rs` and `watch.rs`; Task 6 takes them over afterwards. Everything else is new files, named in each task.

**Beside Plan 2 (RAW development).** Both touch `library/apply.rs`, `jobs.rs`, `cache.rs`, `Cargo.toml` and the loupe's drawing. Whoever comes second must know: a photo's path can change while its id and revisions stay (Task 5), so a job result counts by id and revision, never by path; a cache key contains the path, and `Cache::rename` must know every kind of key; compare asks for up to four large images, so four developed RAWs must fit the limits; new libraries or shader files must be added to `packaging/bundle.sh`.

---

### Task 1: Drag out of the window: trial

The riskiest unknown, so it comes first: does a drag that egui has started pass on to macOS, with several files, and is the window sound afterwards?

**Files:** Create `crates/culler-app/src/platform/macos/drag.rs`, `crates/culler-app/examples/drag_trial.rs`; modify `platform/{mod,macos}.rs`.

**Interfaces — Produces:**
```rust
// platform; does nothing on other systems
pub struct DragResult { pub was_dropped: bool }
/// To be called while the button is down. `label` is drawn on the drag image, such as "12 photos".
pub fn start_drag(frame: &eframe::Frame, files: &[PathBuf], label: &str, done: Box<dyn FnOnce(DragResult)>) -> bool;
pub fn is_dragging_out() -> bool;
pub fn modifiers() -> egui::Modifiers;      // read from the system: during a drag the window gets no key events
/// Tells egui that the button is up, which macOS does not report after a drag.
pub fn end_drag_input(raw: &mut egui::RawInput);   // for eframe::App::raw_input_hook
```

- [ ] **Step 1:** Write failing tests for what needs no screen: the source allows only `Copy` outside the app and inside it (winit always answers "copy", so any other mask would refuse drops on ourselves); it ignores modifier keys, or Cmd would mask that `Copy` away; for 3 paths, one accented and one with `#` and a space, there are 3 pasteboard items whose file URLs read back as the same paths; `end_drag_input` adds one release of the primary button and one `PointerGone`, and nothing when no drag has ended.
- [ ] **Step 2:** Implement with an `NSDraggingSource` made by `define_class!`, one `NSDraggingItem` per file with an `NSURL` as writer. Use the current event if it is a mouse event, else make a `LeftMouseDragged` at the pointer. The image is one plate with the label, not one per file.
- [ ] **Step 3:** The example opens a small window with 5 made-up JPEGs in a temporary folder, and shows each event it gets. **A person tries, on screen:** (a) 1 and 5 files to a Finder window: copies arrive, originals stay; (b) 5 files to an image editor and to a mail draft; (c) starting the native drag when the pointer leaves the window, after egui began the drag; (d) back into the window and let go there: `DroppedFile` for all 5; (e) Esc, and letting go over nothing; (f) after each, one click selects and nothing is stuck; (g) Option and Cmd held during (a) and (d).
- [ ] **Step 4: Gate.** If (c) fails, start the native drag at once when the mouse moves with the button down, and use `HoveredFile`, `platform::pointer` and `DroppedFile` for our own folders too; the interface stays the same. If (a) fails as well, stop and report. Record what was seen for each letter. Tests pass. Commit.

### Task 2: Plan file work

**Files:** Create `crates/culler-core/src/files.rs`, `files/{group,transfer,rename,undo}.rs`; modify `crates/culler-core/src/lib.rs`. No disk access anywhere in it.

**Interfaces — Consumes:** `Photo`, `file_name_key`. **Produces:**
```rust
pub struct Entry { pub path: PathBuf, pub size: u64, pub is_link: bool }          // one file of a folder listing
pub enum Role { Photo, Sidecar, Companion }
pub struct Member { pub path: PathBuf, pub role: Role, pub size: u64 }
pub struct Group { pub id: PhotoId, pub members: Vec<Member> }                    // all files of one photo, the primary first
pub fn group(photo: &Photo, listing: &[Entry]) -> Result<Group, String>;           // Err: why it must not be touched

pub enum Work { Move, CopyThenRemove, Copy, Rename, Trash, NewFolder, RemoveFolder }  // folders: one unit without photos, the folder in `from`
pub struct Step { pub from: PathBuf, pub to: Option<PathBuf>, pub role: Role, pub size: u64 }     // `to` is None for the Trash
pub struct Unit { pub photos: Vec<PhotoId>, pub steps: Vec<Step>, pub bytes: u64 } // steps in order; all or nothing
pub struct Skipped { pub photo: PathBuf, pub reason: String }
pub struct FilePlan { pub work: Work, pub units: Vec<Unit>, pub skipped: Vec<Skipped> }
pub enum OnClash { Skip, Suffix }

pub fn clashes(groups: &[Group], target: &[Entry]) -> usize;                      // photos whose name is taken
pub fn plan_transfer(groups: &[Group], folder: &Path, target: &[Entry], work: Work, on_clash: OnClash) -> FilePlan;
pub fn plan_rename(groups: &[Group], names: &[(PhotoId, String)], listing: &[Entry]) -> Result<FilePlan, Vec<Skipped>>;
pub fn plan_trash(groups: &[Group]) -> FilePlan;

pub struct Done { pub unit: Unit, pub stamps: Vec<Stamp> }                         // with the places in the Trash filled in
pub struct Stamp { pub size: u64, pub modified: SystemTime, pub file: (u64, u64) } // as read back after the work
pub fn plan_undo(work: Work, done: &[Done]) -> FilePlan;                           // the last unit first
pub struct Found { pub size: u64, pub file: (u64, u64) }                            // drive and file number
pub enum Repair { Nothing, Back { claims: Vec<PathBuf>, steps: Vec<Step> }, InBothPlaces, Unclear(Vec<PathBuf>) }
pub fn repair(unit: &Unit, work: Work, find: impl Fn(&Path) -> Option<Found>) -> Repair;
```
`names` are new base names without extension. The rename checks of `rename.rs` (`lane-names`) run before; `plan_rename` only re-checks that all targets are free and puts the units in order.

- [ ] **Step 1:** Write failing tests for `group`: the list under "Files of a photo", each kind once; `A.JPG` and `A.PSD` as two photos: neither takes `A.acr`; `._A.CR3` is never a member; `A.CR3.xmp` goes along though `A.xmp` is in use; a link and an unattributed sidecar are refused; a damaged sidecar that is clearly the photo's goes along.
- [ ] **Step 2:** Write failing tests for transfers: a RAW+JPEG pair with a sidecar moves as one unit, the photo files last; a short sidecar stays short, `A.jpg.xmp` becomes `A-2.jpg.xmp`; clash with a RAW, with a JPEG of the same base, with a lone `a.XMP`, and between two sources from different folders (`x/A.CR3`, `y/a.cr3`); suffix skips a taken `A-2`; JPEG+PSD get the same suffix; photos already in the target are skipped as "already there"; an empty plan for no groups.
- [ ] **Step 3:** Write failing tests for renames: a chain A to B, B to C runs B first; a swap and a ring of three are one unit each, with one parking name; `a.cr3` to `A.cr3` is one step; a chain of 5,000 in linear time; two photos to one name, and a target taken by a photo outside the batch, give `Err` and no plan; the extension stays as it is, `.Cr3` included; `A.CR3` unselected beside a selected `A.PSD` keeps its sidecar. For every kind of work: no photo that stays, and none already in the target, gets another partner or another sidecar than before. A sidecar that belongs to no photo and would be adopted once another photo of its name leaves makes that photo `Skipped`, with the reason. A randomized test runs the scan's own pairing and sidecar rules before and after and compares.
Corrected after the first review; where the interfaces above say less, this counts:

- A unit names the units it needs. If one of those did not finish, it is skipped, forward and in undo.
- `plan_undo` gets the current listing of both ends. A sidecar or companion that joined the photo since goes along; a copy whose photo or sidecar changed since is refused; an old name that another photo's file has taken by base name is refused.
- Repair judges a whole lot in order, not one unit alone, and takes back only the unit that was cut off.
- Same size does not prove same content: `InBothPlaces` never allows removing a source before both contents were compared.

- [ ] **Step 4:** Write failing tests for undo and repair: undoing a chain runs in reverse and ends with the old names; undo of a copy is Trash of the copies; for every prefix of the steps of a unit, `repair` leads back to the start; with photo and sidecar both at the target, `Nothing`; both source and target present after a copy, `InBothPlaces`. Two cases that "does the path exist" cannot tell apart, so `repair` looks at size and file number: (a) a crash between claiming a name and renaming over it leaves an empty file at the target while the source is whole: the empty file is listed in `claims`, and never taken for the photo; (b) after a change of case only, both names find the same file: it is one file, not two, and is never a claim, even if it is empty. A file of an unexpected size, or found in neither place, gives `Unclear`: nothing is touched and the user is told both places.
- [ ] **Step 5:** Implement. The parking name is visible and keeps the extension, `A (renaming).CR3`, so that a crash hides nothing; numbered if taken. Tests pass. Commit.

### Task 3: Safe steps on disk

**Files:** Create `crates/culler-app/src/files/disk.rs` and an empty hook in `src/files.rs`, `src/lib.rs`; `crates/culler-app/tests/support/drive.rs` (the exFAT image); modify `Cargo.toml`s for `rustix`.

**Interfaces — Produces:**
```rust
pub(crate) enum Moment { Copied, Verified, BeforeName, BeforeRemove }
pub(crate) type Hook<'a> = &'a dyn Fn(Moment, &Path) -> io::Result<()>;            // tests make it fail or change files
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()>;                // never overwrites; also changes case only
pub(crate) struct Copied { /* temporary file, hash, stamp of the source */ }
pub(crate) fn copy(from: &Path, to: &Path, stop: &AtomicBool, bytes: &dyn Fn(u64), hook: Hook) -> Result<Copied, Problem>;
impl Copied { pub fn place(self) -> Result<Placed, Problem>; }                      // gives it its name, never overwriting
impl Placed { pub fn remove_source(&self) -> Result<(), Problem>; }
pub(crate) fn list(folder: &Path) -> io::Result<Vec<Entry>>;
pub(crate) fn is_same_folder(a: &Path, b: &Path) -> io::Result<bool>;              // by device and file number
pub(crate) fn is_same_drive(a: &Path, b: &Path) -> io::Result<bool>;
pub(crate) fn listed_names(paths: &[PathBuf]) -> Vec<PathBuf>;                      // as the drive lists them
pub(crate) enum Problem { Exists, Gone, Locked, ReadOnly, Full, Changed, Different, Stopped, Io(io::Error) }
impl Problem { pub fn reason(&self) -> &'static str; pub fn ends_all(&self) -> bool } // Full, Gone drive, ReadOnly, Stopped
```

- [ ] **Step 1:** Write failing tests for `rename_new`, run on the temporary folder and, ignored, on the exFAT image: a free name; a taken one keeps both files; a taken one that differs only in case; case only; a missing folder; a locked file says "locked"; extended attributes survive; no empty file is left after a failure; a file that appears between check and rename (hook) survives.
- [ ] **Step 2:** Write failing tests for `copy`: same bytes, permissions, modification and creation time, Finder tags; a source changed while copying gives `Changed`; a byte flipped in the copy (hook at `Copied`) gives `Different`; stopping leaves no file; a name taken before `place` gives `Exists` and keeps both; `remove_source` refuses if the source changed since, if the copy is gone or has another size, and if both are the same file; with a source folder that cannot be written, the source stays and the copy too; temporary names are hidden and end in `.culler-tmp`.
- [ ] **Step 3:** Implement. Copy: read in 1 MB blocks, hash with blake3 while writing with caching off, `sync_all`, reopen with caching off, hash again, then attributes and times. Where the drive cannot flush fully, use `fsync`. `rename_new`: exclusive rename; on `ENOTSUP` or `EINVAL`, a plain rename if both names are one file, else claim and replace. Attributes that cannot be set are left out, as in `sidecars/disk.rs`.
- [ ] **Step 4:** Run with `--include-ignored`. Note the copy speed of 1 GB with and without verifying. Tests pass. Commit.

### Task 4: Worker, journal, stop and repair

**Files:** Create `crates/culler-app/src/files/{worker,journal}.rs`; fill `src/files.rs`; test `crates/culler-app/tests/file_work.rs`.

**Interfaces — Consumes:** Tasks 2, 3; `platform::trash`. **Produces:**
```rust
pub enum Order { Transfer { to: PathBuf, how: How }, Rename(Vec<(PhotoId, String)>), Trash, NewFolder { parent: PathBuf }, NameFolder { folder: PathBuf, name: String }, Undo(FilePlan) }
pub enum How { Auto, Copy, Move }                              // Auto: move within a drive, copy to another
pub struct Prepared { pub plan: FilePlan, pub clashes: usize, pub bytes: u64, pub free: Option<u64>, pub problem: Option<String> }
pub enum FileEvent { Prepared(Prepared), Settle(Vec<PhotoId>), UnitDone(Done), UnitFailed { photos: Vec<PathBuf>, reason: String }, Finished(Outcome) }
pub struct Outcome { pub work: Work, pub done: Vec<Done>, pub failed: Vec<Skipped>, pub is_stopped: bool }
pub struct FileWorker; impl FileWorker {
  pub fn new(journal: PathBuf, gate: SharedGate, events: Box<dyn Fn(FileEvent) + Send>) -> Self;
  pub fn prepare(&self, photos: Vec<Photo>, order: Order, on_clash: OnClash);
  pub fn run(&self, plan: FilePlan);
  pub fn settled(&self, photos: Vec<PhotoId>);                  // answer to Settle: their ratings are on disk
  pub fn stop(&self);                                           // after the unit in progress; a copy stops inside
}
pub struct Leftover { pub lines: Vec<String>, pub can_repair: bool }
pub fn leftover(journal: &Path) -> Option<Leftover>;            // reads files: before the window opens
```
`SharedGate` is Task 5's; until that is merged, a type with one mutex stands in.

- [ ] **Step 1:** Write failing tests: 300 renames finish and are reported in order; a failing sidecar step puts the photo's other files back and the next unit goes on; the same for a unit of three in a ring; a full drive (hook), a drive that is gone and "Stop" end the rest, with every photo complete and every remaining one named with one shared reason; across drives, a failure while verifying the sidecar leaves both sources and no copy; a source that cannot be removed counts as copied and says "the original is still there"; when a step cannot be taken back, the outcome names both places; not enough free space, a read-only target, a missing target and "the target is their own folder" are found while preparing, before the first step; no unit starts before `settled`.
- [ ] **Step 2:** Write failing tests for the journal: it is on disk before the first step and gone after the last; for a process killed (a child process that aborts at each `Moment` and between any two steps), `leftover` names the photo, and repairing brings all its files together with nothing overwritten; an unreachable drive says so and keeps the journal; a journal cut off in its last line is read; a unit finished before the crash is not touched; a crash between claiming a name and renaming over it (exFAT, ignored test, and simulated on the temporary folder) leaves no empty file after the repair, and the photo is whole; a claim that is no longer empty is left alone and named; the repair itself can be killed and run again; hidden temporary files named in it are removed.
- [ ] **Step 3:** Implement. Units go in lots: 256 renames or moves, one copy. For each lot: ask to settle, wait for the answer, write "started" and flush it once, work, sync the folders, write "done". `Trash` calls `platform::trash` for each file and notes where it went. The journal is JSON lines.
`RemoveFolder` uses `fs::remove_dir`, which fails on a folder that is not empty.
- [ ] **Step 4:** Tests pass. Measure 6,000 renames of small files. Commit.

### Task 5: Ratings and watcher follow a moved photo

**Files:** Modify `crates/culler-app/src/library/{ratings,track,apply}.rs`, `src/watch.rs`, `src/cache.rs`; tests in `library/ratings/tests.rs`, `watch.rs` and a new `crates/culler-app/tests/moved.rs`.

**Interfaces — Produces:**
```rust
impl Ratings {
  pub fn freeze(&mut self, primary: &Path);          // changes are shown and held, not sent
  pub fn is_settled(&self, primary: &Path) -> bool;  // nothing held from before, sent or being loaded
  pub fn relocate(&mut self, from: &Path, to: &Photo);   // keeps what is known and held; the new sidecar path counts
  pub fn thaw(&mut self, primary: &Path);            // sends what was held
}
pub(crate) struct Moved { pub from: PathBuf, pub to: Option<Photo> }     // None: no longer in the open folder
pub(crate) struct Gate(Mutex<Vec<Moved>>);  pub(crate) type SharedGate = Arc<Mutex<Arc<Gate>>>;  // the open folder's
impl Library { fn relocate(&mut self, moved: &[Moved]); }                // same PhotoId, same revisions, no new decode
impl Cache { pub fn rename(&self, from: &Key, to: &Key); }
```
The gate: the worker holds it during a lot and leaves the moves in it. A scan takes it, first applies the moves to its last listing, then lists, compares and reports before letting go. So a scan never sees half a unit, and never reports a move as "removed" and "added". Each open folder has its own gate, so a scan stuck on a dead drive blocks nothing elsewhere. The window's thread never takes it.

- [ ] **Step 1:** Write failing tests for ratings: a rating given while frozen shows at once and lands in the sidecar at the new place, and no file appears at the old one; one given just before is on disk before `is_settled`; a held one that waits for metadata is sent first; a thaw without a move saves to the old place; 50 changes while frozen end with the last; quitting counts frozen changes as pending; a failed save before the move leaves the old message and the photo can still move; undo of a rating given before the move works after it.
- [ ] **Step 2:** Write failing tests for library and watcher: after 200 renames with their moves noted, no photo is removed or added, ids and selection stay, thumbnails are not decoded again (count decoder requests), and `metadata` stays; the same names in decomposed form match; a rename by another app is still noticed; a photo moved out disappears at once, one moved into a listed subfolder keeps its id; a decode that failed because the path was old is asked for again, not shown as an error; a scan that begins in the middle of a lot reports only complete photos.
- [ ] **Step 3:** Implement. Tests pass. Commit.

### Task 6: `Library` runs file work; one undo history

**Files:** Create `crates/culler-app/src/library/files.rs`; modify `library.rs`, `library/marks.rs`, `jobs.rs` (`Finished::Files(FileEvent)`), `quit.rs`, `crates/culler-core/src/undo.rs`; test `crates/culler-app/tests/library_files.rs`.

**Interfaces — Produces:**
```rust
// culler-core: UndoStack holds both kinds; undo() and redo() return an Entry
pub enum Entry { Marks(Edit), Files(u64) }
impl UndoStack { pub fn push_files(&mut self, work: u64); pub fn forget_marks(&mut self); pub fn forget_files(&mut self, work: u64); }
// Library
pub fn prepare_files(&mut self, ids: &[PhotoId], order: Order, on_clash: OnClash) -> Result<(), String>;  // Err: other work is running
pub fn take_prepared(&mut self) -> Option<Prepared>;
pub fn run_files(&mut self, plan: FilePlan);   pub fn stop_files(&mut self);
pub fn file_progress(&self) -> Option<FileProgress>;   // photos and bytes, done and total, what and where to
pub fn take_outcome(&mut self) -> Option<Outcome>;
pub fn next_undo(&self) -> Option<UndoHint>;           // Marks, Files { text, is_elsewhere }
```
One piece of file work runs at a time. It joins the history when it starts.

- [ ] **Step 1:** Write failing tests: rate, move, rate another: three undos take them back in reverse; ratings are forgotten with the folder, file work is not; a rating after an undone move clears its redo; undoing a move brings the photo back with its old id, and the rating before it can then be undone; a rating given in the target folder after a move survives the undo; undo while work runs does nothing and says "Files are still being moved."; undoing 10 of which 2 changed takes 8 back and names 2; after an undo that failed in part, redo offers only what was undone; a rename, undone and redone, gives the same names; unlike paths on exFAT are followed (ignored test); with subfolders included, a move between two of them keeps the photo listed.
- [ ] **Step 2:** Write failing tests for quitting: with work running, the app asks "Stop after this photo" or "Wait"; stopping ends with complete photos and saved ratings; a logout is called off while work runs, as for unsaved ratings.
- [ ] **Step 3:** Implement: answer `Settle` by freezing the lot and replying once each is settled; a photo whose rating cannot be saved keeps its message and goes along. Relocate on `UnitDone`, thaw on every end. Tests pass. Commit.

### Task 7: macOS calls: Trash, apps, choosers

**Files:** Create `crates/culler-app/src/platform/macos/{trash,apps,chooser}.rs`; modify `platform/{mod,macos}.rs`, `Cargo.toml`s (`block2`).

**Interfaces — Produces:**
```rust
pub fn trash(file: &Path) -> Result<PathBuf, String>;                       // where it is now; any thread but the window's
pub struct App { pub path: PathBuf, pub name: String }
pub fn apps_for(files: &[PathBuf]) -> Vec<App>;                              // that open all of them; the default first
pub fn open_in(app: &Path, files: &[PathBuf], done: Box<dyn Fn(Option<String>) + Send>);   // one request; an error text
pub fn show_in_finder(files: &[PathBuf]);
pub fn choose_app(done: Box<dyn FnOnce(Option<PathBuf>)>);   pub fn choose_folder(start: &Path, done: Box<dyn FnOnce(Option<PathBuf>)>);
```

- [ ] **Step 1:** Write failing tests: a file put in the Trash is at the returned place and back after a rename (ignored, on the image, so that the user's own Trash stays out of it); on an image attached read-only, `trash` fails and the file is there; `apps_for` a PNG is not empty, for a missing file it is; for a PNG and a text file it holds only apps that take both; names have no ".app".
- [ ] **Step 2:** Implement. Ask once per extension, keep the default's order. Sheets and choosers use completion handlers, never a modal loop inside winit's. On other systems all of this is empty. Tests pass. Commit.

### Task 8: Photo menu and "Open in"

**Files:** Create `crates/culler-app/src/ui/photo_menu.rs`, `src/app/open_in.rs`; hooks in `ui/{mod,grid,loupe}.rs`, `app.rs`, `settings.rs` (`recent_apps: Vec<PathBuf>`, at most 5); test `tests/open_in.rs` with the platform calls injected through `Config`, as for icons.

- [ ] **Step 1:** Write failing tests: right-click on a selected photo acts on the selection, on another photo on that one alone, without changing any rating or focus rule; the menu lists default, recent, others, "Other…", "Show in Finder"; a pair hands over the RAW; all files go in one request; more than 20 photos ask first, with their number; the files are handed over only once their ratings are on disk, so that the other app reads them; an app that is gone leaves the recent list; an error is shown; a photo that vanished while the menu was open is left out; no rating key acts while the menu is open.
- [ ] **Step 2:** Implement. Apps are asked for on a thread when the menu opens and remembered per extension; until then the menu shows "Looking for apps…" at the same height. **Step 3:** Render frames with the menu and look at them. Tests pass. Commit.

### Task 9: Window for moving, copying, Trash

**Files:** Create `crates/culler-app/src/app/files.rs`, `src/ui/file_work.rs`; hooks in `ui/{mod,photo_menu,status,toolbar}.rs`, `app.rs`, `command.rs` (`Trash`: Cmd+Backspace); test `tests/file_window.rs`.

**Interfaces — Produces:** `CullerApp::transfer(&mut self, ids: Vec<PhotoId>, to: PathBuf, how: How)`, used by Tasks 10 and the menu; `CullerApp::is_file_dialog_open()`.

- [ ] **Step 1:** Write failing tests: "Copy to…" and "Move to…" act on the selection, or, if chosen so, on all photos the filter shows; clashes ask once, "Skip 3 photos" or "Add a number", with "Cancel"; "Move rejects to Trash" and Cmd+Backspace name the number and the folder and always ask; a pair and sidecars are mentioned in the number of files; a key pressed twice trashes nothing without the dialog's own button; "This drive has no Trash. Nothing was deleted."; the photos are those of the moment of the command, though the filter changes while the dialog is open; progress shows photos and bytes and "Stop"; the outcome "212 of 300 photos moved. 88 were not:" with reasons, names to copy, and "Undo"; it stays until dismissed if anything failed; after a move the focus is on the next photo, and a key pressed in the same frame rates nothing; a closed stack moves only the photo it shows, and says how many are hidden in it; Cmd+Z for work elsewhere asks, naming both folders; moving or trashing photos whose sidecars were saved by Lightroom says before it starts that Lightroom Classic will report them as missing until they are located there, with their number, once per operation and not as an error (the flag `XmpData::is_from_lightroom` is made by whichever of Tasks 9 and 11 comes first).
- [ ] **Step 2:** Write failing tests for a leftover journal: the note at start names the photos, with "Repair", "Show in Finder" and "Dismiss"; new file work waits until it is dealt with.
- [ ] **Step 3:** Implement. Rating stays possible while work runs. **Step 4:** Render frames of each dialog, the progress and a long outcome, at 900x600 and larger. Tests pass. Commit.

### Task 10: Dragging, and new folder

**Files:** Create `crates/culler-app/src/app/drag.rs`, `src/ui/{drag,new_folder}.rs`; hooks in `ui/{grid,tile,folders}.rs`, `app.rs`, `tree.rs`; test `tests/dragging.rs`.

- [ ] **Step 1:** Write failing tests for dragging inside: a drag of a selected photo takes the selection, of another that one alone and leaves the selection as it is; a small tremble is a click; the pointer shows "Move 12 photos" or "Copy 12 photos to Drive", following Option, Command and the drive; dropping on a folder row in every tab, on a tile, and on a part of the path; the folder the photos are in shows "not here" and does nothing, also with Option; a dimmed favorite refuses; a shut folder opens after 0.7 s; the list scrolls at its edges; Esc calls off; a photo that disappears during the drag is left out; reordering favorites still works; no key acts during a drag.
- [ ] **Step 2:** Write failing tests for dragging out, with the platform call injected: it starts when the pointer leaves the window, once, with the RAW of each pair and no sidecar; coming back and dropping on a folder is our own move, never a favorite; ratings are on disk before it starts, or, if they take longer than 100 ms, the drag starts all the same, since the files themselves do not change.
- [ ] **Step 3:** Write failing tests for new folders: from a row's menu, the tab and the grid's empty space; "New folder" is made, numbered if taken, with its name open for typing; Enter renames (`NameFolder`, only for the folder just made; one Cmd+Z removes it whatever its name), Esc keeps it; an existing name (also by case), an empty one, `/`, `:` and a leading dot are explained in place; no rating key acts while typing; a read-only drive says so; Cmd+Z removes it only while empty; the folder appears in the panel and as a tile.
- [ ] **Step 4:** Implement on Tasks 1 and 9. The final choice of move or copy is the worker's, which knows the drives. **Step 5:** Render frames of a drag over a row, a tile and a refused place. Tests pass. Commit. A person repeats (a), (d) and (f) of Task 1 in the app.

### Task 11: Batch rename window

**Files:** Create `crates/culler-app/src/app/rename.rs`, `src/ui/rename.rs`; hooks in `ui/photo_menu.rs`, `app.rs`, `command.rs` (Enter stays "open folder"; use Cmd+Shift+R), `settings.rs` (`rename_patterns`, `last_pattern`); a flag in `crates/culler-xmp/src/{lib,read}.rs`; test `tests/rename.rs`.

**Interfaces — Consumes:** `culler_core::rename` from `lane-names`. Needed from it: parse a pattern, or say what is wrong with it and where; new base names for a list of plain values per photo (capture time, name, camera, lens, ISO, aperture, shutter, focal length, rating, label, folder, position for the counter); the problems of the whole batch against a list of existing names, each tied to a photo; the note "already begins with this date and time". **The exact names are at the top of `task-names-report.md`; fill them in here before this task is given out.** This task turns `Photo` and `Metadata` into those values and builds nothing of it again. Also consumes Task 6: `Order::Rename`. **Produces:** `XmpData::is_from_lightroom: bool`, true if a `stEvt:softwareAgent` or `xmp:CreatorTool` contains "Lightroom".

- [ ] **Step 1:** Write failing tests: `{date}_{time}_{name}` gives `20260115_143005_IMG_0001` for the spec's example, and the `.CR3`, the paired `.JPG` and the sidecar follow; times are the camera's clock, unchanged by the time zone; with a correction from "Camera clocks" (Plan 1 Task 11i) the names have the corrected time, two cameras then sort by name in the true order, the window names the correction, and its switch goes back to the camera's own time; without a correction and with several cameras it offers "Camera clocks…"; the counter follows the order in the grid; the preview lists all 6,000 rows, only those on screen are laid out, and typing stays quick; "Rename" is off while a problem is open, and the list can show only problems; photos whose metadata is still being read are counted and wait; a lens `f/2.8` has its `/` replaced by `-` and is marked, while a `/` typed into the pattern is an error; a name starting with a dot is an error; a pattern is saved, chosen and removed; a clash that appeared on disk after the preview is refused before the first rename; photos that share a base name (JPEG and PSD) keep sharing it; no key rates while the window is open; Cmd+Z brings all names back.
- [ ] **Step 2:** Write failing tests for the Lightroom warning: the line "Lightroom Classic loses track of photos renamed outside it. Rename before importing them there." is always in the window; if some sidecars were saved by Lightroom, it is replaced by "12 of these photos have been in Lightroom. Renamed here, they will be missing in its catalog and must be located one by one. Better rename them in Lightroom.", in the warning color, and the button says "Rename anyway"; renaming back repairs it, and the outcome says so.
- [ ] **Step 3:** Implement. Names are computed on a thread when the pattern or the values change. **Step 4:** Render frames with a clean list, problems, and the warning. Tests pass. Commit.

### Task 12: Compare view

**Files:** Create `crates/culler-app/src/ui/compare.rs`, `src/compare.rs` (no drawing); hooks in `app.rs` (`Mode::Compare`), `command.rs` (`C`), `ui/mod.rs`; test `tests/compare.rs`.

**Interfaces — Consumes:** the zoom module and the drawing of large images of Plan 1 Task 11; read their names from the merged code. **Produces:**
```rust
pub fn arrange(area: Rect, shapes: &[Vec2]) -> Vec<Rect>;   // the arrangement that shows the smallest photo largest
pub struct Shared { /* zoom as a multiple of each photo's fit; center as a fraction of the photo */ }
```

- [ ] **Step 1:** Write failing tests: `C` with 2, 3 and 4 selected opens it, in grid order; with 1 or 5 it stays and says "Select 2 to 4 photos to compare"; two landscape photos lie one above the other in a tall area and side by side in a wide one; zooming or panning one moves all, so that the same relative point stays in the center of each, also for photos of different size and orientation; each shows its own percentage; the default zoom applies to the focused photo and the others follow; left, right and a first click move the focus, a click on the focused one zooms; rating, label and reject keys change only the focused photo, and nothing advances; a photo deleted meanwhile closes its place, and with one left the loupe opens; `C`, Space and Esc return with the selection as it was; crop, rotation and `O` apply to all.
- [ ] **Step 2:** Implement. The focused photo has priority, the others are `near`. `Full` is asked for only when the zoom needs it. **Step 3:** Render frames with 2, 3 and 4 photos, mixed shapes, fit and zoomed. Measure memory with four 100-megapixel photos at 100%: the app stays under 4 GB. Tests pass. Commit.

### Task 13: The `.app` and its icon

**Files:** Create `packaging/bundle.sh`, `packaging/Info.plist`, `packaging/check.sh`; `README.md` section "Install". `icon.svg` stays as it is.

Layout: `Contents/MacOS/culler-app` and `culler-decoder` side by side (the app looks for the decoder beside itself), `Contents/Frameworks/*.dylib`, `Contents/Resources/AppIcon.icns` and `Licenses/`.

- [ ] **Step 1:** Write `check.sh <app>`, and see it fail on a bundle without its libraries: no `otool -L` line of any program or library points outside `/usr/lib`, `/System` and `@rpath`; no other `LC_RPATH` than `@executable_path/../Frameworks`; `codesign --verify --deep --strict` passes; `plutil -lint` passes; the icon has 16 to 1024 pixels; under a `sandbox-exec` profile that denies reading the package manager's folder, `culler-decoder` decodes a generated JPEG and HEIC and answers for a damaged `.cr3`; no home folder path in the plist or scripts.
- [ ] **Step 2:** Write `bundle.sh`: release build; follow the libraries from both programs until none is new (LibRaw, libheif and what they need, now about ten); copy real files, not links; set ids and references to `@rpath/…`; then sign, inside first: libraries, decoder, app. Signing identity from `CULLER_SIGN_IDENTITY`, else ad hoc (`-`), saying that macOS will then ask again for access to drives after each new build. `LSMinimumSystemVersion` is the highest `minos` of all parts, since the installed libraries are built for the newest macOS.
- [ ] **Step 3:** `Info.plist`: identifier `app.benphotoculler`, name "Ben's Photo Culler", `NSHighResolutionCapable`, `LSMultipleInstancesProhibited` (two copies would overwrite each other's settings), and reasons for access: `NSRemovableVolumesUsageDescription`, `NSNetworkVolumesUsageDescription`, and those for Desktop, Documents and Downloads. No automation entry: the app does not control the Finder.
- [ ] **Step 4:** Icon: `rsvg-convert` to an `.iconset`, `iconutil` to `.icns`. The drawing is round; since macOS 26 the system may put such an icon on a gray plate. Look at it in the Finder and the Dock, and follow the user's answer to the question about it.
- [ ] **Step 5:** License texts of all bundled libraries go in. Note in the README that the app is for the user's own Mac: libheif brings x265, which is GPL, and passing the app on would need another build and notarization.
- [ ] **Step 6:** **A person** starts it from Applications: it opens without a warning, asks once for an external drive, shows RAW and HEIC, and still has access after a second build with the same identity. Commit.

### Task 14: Trial on real drives, help, spec

**Files:** `README.md`, the spec, `docs/superpowers/plans/` (measurements in the task report only).

- [ ] **Step 1:** On copies only, with the user: an exFAT and an APFS drive, and a network drive if there is one. Move, copy, rename 200 photos with accents and pairs; pull the drive during a copy and during a rename; fill a small drive; quit in the middle; force-quit in the middle and repair. After each, a script compares hashes of all photos and sidecars before and after: none missing, none changed. If exclusive renames fail on the network drive in a way not covered, extend Task 3 with a test.
- [ ] **Step 2:** Lightroom Classic, by the user: a renamed photo is missing in the catalog, and found again after Cmd+Z; a photo with masks still has them after moving.
- [ ] **Step 3:** README: what goes along with a photo, undo, the Trash and "Put Back", Lightroom, what is not kept across drives (access control lists). Spec: the journal, `.acr` and the other companions, the free-name rule, the added keys. Commit.

## Self-review notes

- **Coverage:** every sentence of "Finishing", "Working with files and other apps" and "Compare" has a task. Dropping folders into other folders is not offered by the spec: only photos are dragged. The case "a folder into itself" is therefore "photos into the folder they are in" (Tasks 2, 3 and 10).
- **Left out on purpose:** a queue of several pieces of file work, dragging folders, renaming existing folders, importing files dropped from the Finder.
- **To fill in before handing out:** Task 11 (names of `lane-names`), Task 12 (names of the zoom module).
