# Culling App (Plan 1 of 3) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A usable Mac app that browses folders, shows RAW and other photos with their crop and edits, and rates them through XMP sidecars.

**Architecture:** A Cargo workspace. `culler-core` and `culler-xmp` are pure logic. `culler-image` decodes files, with all C libraries confined to a restartable helper process. `culler-develop` turns edit settings into pixels on the CPU. `culler-app` is the egui interface plus job scheduling, cache and sidecar saving.

**Tech Stack:** Rust 1.100, edition 2024; eframe/egui 0.38 (wgpu backend), LibRaw 0.22 through our own C++ shim (`cc`), libheif-rs 3.1, image 0.25, zune-jpeg 0.5, jpeg-decoder 0.3, fast_image_resize 6, moxcms 0.9, nom-exif 3.8, quick-xml 0.43, notify 9, blake3 1, directories 6, crossbeam-channel 0.5, tempfile 3.

**Spec:** `docs/superpowers/specs/2026-12-30-photo-culler-design.md`

**The three plans:** (1) this one. (2) Stage 2: full RAW development on the GPU, tuned to Lightroom exports. (3) Compare view, copy/move/Trash, "Open in", dragging photos to other apps and between folders, new folders, batch rename, `.app` bundle with bundled libraries and an `.icns` made from the user's `icon.svg`. Until plan 2, edited photos show stage 1 only.

## Global Constraints

- Original photos are never modified. Nothing is ever written beside photos except `.xmp` sidecars and their short-lived temporary files.
- A sidecar write changes only `xmp:Rating`, `xmp:Label` and `xmp:MetadataDate`. Every other byte survives.
- Tests write only to temporary folders. Real samples are copies found through the environment variable `CULLER_SAMPLES`; tests needing them are `#[ignore]`d and must fail, not pass silently, if it is unset.
- No local path, shoot name, person's name or sample photo in any committed file.
- `unsafe` is allowed only in `culler-image` and in `culler-app/src/platform/macos.rs`.
- macOS-only code lives only in `culler-app/src/platform/`.
- The UI thread never reads files, decodes, or waits on a lock held during I/O.
- Crop and orientation apply in every place a photo is displayed: grid, details, loupe.
- Working output and cache are Display P3, 8-bit.
- `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass at every commit.
- Work on branch `culling-app`. Commit messages end with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.

## Review Focus

1. macOS `._NAME.CR3` companion files on exFAT drives: ignored, never shown as broken photos (Task 4).
2. Drive unplugged while ratings are being saved: the error is shown and the old rating returns on screen (Task 8).
3. Several ratings pressed quickly on one photo: the last one is on disk (Task 8).
4. Accented, apostrophe and mixed-case names (`Été d'or.cr3`, `.Cr3`): scanned, paired and saved correctly (Task 4).
5. A photo still being copied into the folder: shows a placeholder, then loads when complete (Task 9).

---

### Task 1: Workspace and LibRaw gate

**Files:** Create `Cargo.toml`, the five crates under `crates/`, `crates/culler-image/build.rs`, `crates/culler-image/shim/libraw_shim.{h,cpp}`, `crates/culler-image/src/{lib,raw}.rs`; test `crates/culler-image/tests/raw_samples.rs`.

**Interfaces — Produces:**
```rust
// culler-image
pub struct PixelBuf { pub width: u32, pub height: u32, pub rgb: Vec<u8> }       // tightly packed RGB8
pub struct LinearBuf { pub width: u32, pub height: u32, pub rgb: Vec<u16> }     // linear, D65 sRGB primaries
pub struct ThumbInfo { pub index: i32, pub width: u32, pub height: u32, pub is_jpeg: bool }
pub struct RawInfo { pub width: u32, pub height: u32, pub orientation: u8 /* EXIF 1-8 */, pub thumbs: Vec<ThumbInfo>,
  pub make: String, pub model: String, pub lens: String, pub iso: f32, pub shutter: f32, pub aperture: f32, pub focal: f32,
  pub captured_unix: i64, pub as_shot_mul: [f32; 4] }
pub enum ImageError { Unsupported(String), Corrupt(String), Io(std::io::Error), NoPreview }
pub mod raw { pub struct RawFile; impl RawFile {
  pub fn open(path: &Path) -> Result<RawFile, ImageError>;
  pub fn info(&self) -> &RawInfo;
  pub fn thumb(&mut self, index: i32) -> Result<Vec<u8> /* JPEG bytes */, ImageError>;
  pub fn decode(&mut self, half: bool) -> Result<LinearBuf, ImageError>;  // unrotated, camera white balance
} }
```

- [ ] **Step 1:** Install LibRaw (`brew install libraw`). Link `libraw_r` by pkg-config. The shim exposes plain C functions with our own struct, so Rust never depends on LibRaw's struct layout. Every shim function catches C++ exceptions and returns an error code. Non-JPEG thumbnails are listed with `is_jpeg: false`.
- [ ] **Step 2:** Write the ignored sample tests. For every CR3 and RAF in `CULLER_SAMPLES`: `open` succeeds; `width > 5000`; `make` and `model` are non-empty; at least one JPEG thumb has a long edge of 1600 or more and begins `FF D8`; `decode(true)` returns non-empty data whose mean is above 0 and below 65535. Also a normal test: opening a text file renamed `.cr3` returns `Err`, and a zero-length file returns `Err`.
- [ ] **Step 3:** Implement `RawFile`. `decode` uses `gamm = {1,1}`, `no_auto_bright = 1`, `output_bps = 16`, `use_camera_wb = 1`, `output_color = 1`, `user_flip = 0`.
- [ ] **Step 4:** Run `CULLER_SAMPLES=<dir> cargo test -p culler-image -- --include-ignored`. **Gate: if either camera fails, stop and report.** Record decode times in the task report.
- [ ] **Step 5:** Commit.

### Task 2: Read XMP

**Files:** `crates/culler-xmp/src/{lib,read}.rs`; tests in `crates/culler-xmp/tests/read.rs` with hand-written fixtures in `tests/fixtures/`.

**Interfaces — Produces:**
```rust
pub enum Rating { Rejected, Stars(u8) }            // Stars(0) = unrated
pub enum Label { Red, Yellow, Green, Blue, Purple, Other(String) }
pub struct Crop { pub left: f32, pub top: f32, pub right: f32, pub bottom: f32, pub angle: f32 }
pub struct Develop { pub crop: Option<Crop>, pub fields: BTreeMap<String, String>, pub curves: BTreeMap<String, Vec<(f32, f32)>>,
  pub look_name: Option<String>, pub has_masks: bool, pub has_healing: bool }
pub struct XmpData { pub rating: Option<Rating>, pub label: Option<Label>, pub orientation: Option<u8>,
  pub develop: Option<Develop>, pub sidecar_for_extension: Option<String> }
pub enum XmpError { Malformed(String), Encoding }
pub fn parse(bytes: &[u8]) -> Result<XmpData, XmpError>;
pub fn merge(sidecar: Option<XmpData>, embedded: Option<XmpData>) -> XmpData; // sidecar wins per field; develop is one field
impl Develop { pub fn number(&self, name: &str) -> Option<f32>; }             // "+0.70" -> 0.70
```

- [ ] **Step 1:** Write failing tests: attribute form; element form; a file whose prefix for the XMP namespace is not `xmp`; `xmp:Rating="-1"` gives `Rejected`; rating `7` clamps to `Stars(5)`; `Select`, `Second`, `Approved`, `Review`, `To Do` give Red, Yellow, Green, Blue, Purple; an unknown label gives `Other`; `crs:Exposure2012="+0.70"` gives `0.70`; crop is `None` when `crs:HasCrop="False"`; `ToneCurvePV2012` becomes ordered points; values nested inside `crs:Look` are not mistaken for top-level ones; truncated XML gives `Malformed`; UTF-16 gives `Encoding`; a UTF-8 BOM is accepted; merging a rating-only sidecar with embedded edits keeps both.
- [ ] **Step 2:** Implement with quick-xml, resolving namespaces by URI. Field names in `fields` omit the `crs:` prefix. Only properties of the top-level `rdf:Description` elements count.
- [ ] **Step 3:** Tests pass. Commit.

### Task 3: Write XMP without loss

**Files:** `crates/culler-xmp/src/write.rs`; test `crates/culler-xmp/tests/write.rs`.

**Interfaces — Consumes:** Task 2 types. **Produces:**
```rust
pub struct Change { pub rating: Option<Rating>, pub label: Option<Option<Label>> }  // outer None = leave alone
pub fn apply(existing: Option<&[u8]>, change: &Change, now_iso: &str, extension: &str) -> Result<Vec<u8>, XmpError>;
```

- [ ] **Step 1:** Write failing tests: for each fixture, blanking the values of the three allowed properties before and after gives identical bytes; updating works in attribute and element form; a missing property is added to the first top-level `rdf:Description`, declaring the namespace if absent; `Stars(0)` writes `xmp:Rating="0"` and a cleared label writes an empty value (so an embedded value does not reappear); `Rejected` writes `-1`; labels write `Red`, `Yellow`, `Green`, `Blue`, `Purple`; `existing: None` produces a minimal valid packet with `photoshop:SidecarForExtension`; malformed input returns `Err`; CRLF line endings survive; applying then parsing returns the values set. An ignored test repeats the byte check on every `.xmp` in `CULLER_SAMPLES`.
- [ ] **Step 2:** Implement by locating byte ranges with quick-xml and splicing. Never re-serialize the document. XML-escape inserted values.
- [ ] **Step 3:** Tests pass. Commit.

### Task 4: Photo model, scan and pairing

**Files:** `crates/culler-core/src/{lib,kind,scan,photo}.rs`; test `crates/culler-core/tests/scan.rs`.

**Interfaces — Consumes:** `culler_xmp::{XmpData, Rating, Label, Develop}`. **Produces:**
```rust
pub enum FileKind { Raw, Jpeg, Heif, Png, Tiff, WebP, Gif, Bmp, Avif, Psd }
pub fn kind_of(path: &Path) -> Option<FileKind>;     // by extension, case-insensitive
#[derive(Copy, Clone, Eq, PartialEq, Hash, Ord, PartialOrd)] pub struct PhotoId(pub u32);
pub struct SidecarPath { pub path: PathBuf, pub exists: bool }
pub struct Photo { pub id: PhotoId, pub primary: PathBuf, pub paired: Vec<PathBuf>, pub kind: FileKind, pub size: u64,
  pub modified: SystemTime, pub sidecar: SidecarPath, pub xmp: XmpData, pub captured: Option<i64>, pub problem: Option<String> }
pub fn scan(folder: &Path, recursive: bool) -> std::io::Result<Vec<Photo>>;  // xmp left default
pub fn subfolders(folder: &Path) -> std::io::Result<Vec<PathBuf>>;           // visible, name-sorted
pub fn resolve_sidecar(primary: &Path, siblings: &[PathBuf], belongs_to: impl Fn(&Path) -> Option<String>) -> SidecarPath;
```

RAW extensions: 3fr ari arw bay cap cr2 cr3 crw dcr dcs dng drf eip erf fff gpr iiq k25 kdc mef mos mrw nef nrw orf pef ptx pxn raf raw rw2 rwl rwz sr2 srf srw x3f.

- [ ] **Step 1:** Write failing tests in temporary folders: RAW+JPEG and RAW+HEIC with one base name become one photo with the RAW primary; JPEG+PSD stay two photos; `._A.CR3` and dotfiles are skipped; `Été d'or.cr3` pairs with `Été d'or.JPG`; `A.Cr3` is RAW; `A.xmp` is chosen over `A.CR3.xmp`, and the second is used if the first is absent; when `A.xmp` belongs to `PSD`, `A.jpg` resolves to `A.jpg.xmp`; unreadable subfolders are skipped in a recursive scan; a missing folder is `Err`; symlink loops end.
- [ ] **Step 2:** Implement. `scan` opens a sidecar only when two unpaired files share its base name. Tests pass. Commit.

### Task 5: Sort, filter, selection and undo

**Files:** `crates/culler-core/src/{view,selection,undo}.rs`; tests beside them.

**Interfaces — Consumes:** `Photo`, `PhotoId`. **Produces:**
```rust
pub enum SortKey { Captured, Name, Rating, Size, Modified }  pub struct Sort { pub key: SortKey, pub descending: bool }
pub enum RatingFilter { Any, AtLeast(u8), Exactly(u8), Unrated }
pub enum RejectFilter { Any, Hide, Only }
pub struct Filter { pub rating: RatingFilter, pub labels: BTreeSet<String>, pub reject: RejectFilter, pub kinds: BTreeSet<FileKind>, pub edited: Option<bool> }
pub fn visible(photos: &[Photo], filter: &Filter, sort: Sort, keep: &HashSet<PhotoId>) -> Vec<PhotoId>;
pub struct Selection; // click, toggle, extend_to, move_by(dx, dy, columns, extend), focused() -> Option<PhotoId>, ids() -> Vec<PhotoId>
pub struct Edit { pub items: Vec<(PhotoId, Marks, Marks)> }  pub struct Marks { pub rating: Rating, pub label: Option<Label> }
pub struct UndoStack; // push(Edit), undo() -> Option<Edit>, redo() -> Option<Edit>
```

- [ ] **Step 1:** Write failing tests: names sort naturally (`IMG_2` before `IMG_10`); unknown capture times sort last, ties break by name; a rejected photo is not `Unrated` and fails `AtLeast(1)`; `keep` retains photos that no longer match; moving down from the second-last row lands on the last photo; moves clamp at both ends; shift-extending then shrinking works; a selection hidden by a filter change is dropped; pushing after an undo clears redo; one undo reverts a whole multi-photo rating.
- [ ] **Step 2:** Implement. Tests pass. Commit.

### Task 6: Geometry and stage 1 develop

**Files:** `crates/culler-develop/src/{lib,geometry,params,cpu}.rs`; tests beside them.

**Interfaces — Consumes:** `culler_xmp::{Crop, Develop}`, `culler_image::PixelBuf`. **Produces:**
```rust
pub struct Geometry { pub orientation: u8, pub crop: Option<Crop> }
pub fn output_size(src: (u32, u32), g: &Geometry) -> (u32, u32);
pub fn apply_geometry(src: &PixelBuf, g: &Geometry, max_edge: Option<u32>) -> PixelBuf;
pub struct Params { /* exposure, contrast, highlights, shadows, whites, blacks, temperature, tint, vibrance, saturation, parametric + point curves, hsl[8] */ }
impl Params { pub fn from_develop(d: &Develop) -> Params; pub fn is_identity(&self) -> bool; }
pub enum Badge { None, Approx, Partial }  pub fn badge(d: Option<&Develop>) -> Badge;
pub fn not_shown(d: &Develop) -> Vec<&'static str>;
pub fn develop_preview(src: &PixelBuf, p: &Params, as_shot_kelvin: Option<f32>) -> PixelBuf;
```

Crop rules, verified against the user's real angled crops: crop values are fractions of the image *before* orientation. With image size `W,H`, angle `a`, `dx = (right-left)*W`, `dy = (bottom-top)*H`: width is `dx*cos a + dy*sin a`, height is `-dx*sin a + dy*cos a`. (left, top) and (right, bottom) are opposite corners of the rotated rectangle. Crop is applied first, then orientation.

- [ ] **Step 1:** Write failing geometry tests: all eight orientations on a 2x3 image with distinct pixels; crop is taken before orientation 8; an angled crop built from an 8:5 rectangle rotated by 3.32 degrees returns a ratio of 1.6 within 0.003, likewise for -3.85; crop values slightly outside 0 to 1 are clamped; a zero-area crop is ignored; a crop applies equally to a small preview of a larger image; `max_edge` never enlarges.
- [ ] **Step 2:** Write failing develop tests: identity params return the input within 1 level; exposure +1 doubles linear mid-gray within 5 percent; each of the other sliders moves mean brightness or saturation in the expected direction; gray stays gray under contrast, highlights, shadows, whites, blacks and exposure; vibrance changes a muted color more than a vivid one; output is monotonic over a gray ramp for sliders at both extremes. `badge`: no edits gives `None`; edits with look `Adobe Color` give `Approx`; masks or another look give `Partial`; settings all at defaults give `None`.
- [ ] **Step 3:** Implement in linear light with rayon. White balance is relative to the as-shot value, and is skipped when `WhiteBalance` is `As Shot` or the as-shot value is unknown. Geometry runs before develop, to process fewer pixels.
- [ ] **Step 4:** Tests pass. Commit.

### Task 7: Decoding service and helper process

**Files:** `crates/culler-image/src/{decode,color,meta,protocol,client}.rs`, `crates/culler-image/src/bin/culler-decoder.rs`; test `crates/culler-image/tests/service.rs`.

**Interfaces — Consumes:** Task 1. **Produces:**
```rust
pub enum Want { Preview { min_edge: u32 }, Full }
pub struct Decoded { pub pixels: PixelBuf /* Display P3, unrotated, uncropped */, pub full_size: (u32, u32), pub orientation: u8, pub as_shot_kelvin: Option<f32>, pub from_preview: bool }
pub struct Metadata { pub captured: Option<i64>, pub camera: String, pub lens: String, pub iso: Option<f32>, pub shutter: Option<f32>, pub aperture: Option<f32>,
  pub focal: Option<f32>, pub exposure_bias: Option<f32>, pub flash: Option<bool>, pub white_balance: Option<String>, pub gps: Option<(f64, f64)>,
  pub dimensions: (u32, u32), pub tags: Vec<(String, String)>, pub embedded_xmp: Option<Vec<u8>> }
pub struct DecoderPool; impl DecoderPool {
  pub fn new(helper: PathBuf, workers: usize) -> Self;
  pub fn image(&self, path: &Path, want: Want) -> Result<Decoded, ImageError>;   // blocking; call from worker threads
  pub fn metadata(&self, path: &Path) -> Result<Metadata, ImageError>; }
```

- [ ] **Step 1:** Write failing tests with generated files: JPEG, PNG, TIFF, WebP, GIF, BMP decode to the right size; an Adobe RGB or P3 tagged JPEG converts differently from an untagged one; 16-bit PNG and grayscale work; transparent PNG is composited on mid-gray; a truncated JPEG returns an image or `Err`, never hangs; a file whose extension is wrong is detected by content; EXIF orientation and capture time are read; embedded XMP is extracted from a JPEG; a helper made to abort by a hidden test request yields `Corrupt` for that file and the next request succeeds; a request over 60 seconds kills that helper. Ignored: every file in `CULLER_SAMPLES` decodes with `min_edge: 512`, and metadata has a capture time and camera.
- [ ] **Step 2:** Implement. For RAW, `Preview` picks the smallest JPEG thumb with a long edge at or above `min_edge`, otherwise the largest; with none, it decodes at half size. JPEG previews use DCT scaling when more than twice `min_edge`. The helper reads length-prefixed requests on stdin and answers on stdout; it exits when stdin closes. HEIC and AVIF use libheif in the helper; PSD uses the flattened composite. Full RAW decodes are limited to 2 at once.
- [ ] **Step 3:** Tests pass. Commit.

### Task 8: Sidecar store

**Files:** `crates/culler-app/src/sidecars.rs` (the crate also gets a `lib.rs`); test `crates/culler-app/tests/sidecars.rs`.

**Interfaces — Consumes:** Tasks 2 to 4. **Produces:**
```rust
pub enum SidecarEvent { Loaded(PhotoId, XmpData), Saved(PhotoId), Failed { id: PhotoId, message: String, on_disk: Option<XmpData> } }
pub struct SidecarStore; impl SidecarStore {
  pub fn new(events: Sender<SidecarEvent>) -> Self;
  pub fn load(&self, id: PhotoId, path: PathBuf);
  pub fn save(&self, id: PhotoId, path: PathBuf, extension: String, change: Change);
  pub fn flush(&self, timeout: Duration) -> bool; }          // called on quit
```

- [ ] **Step 1:** Write failing tests: a save creates the file; a save after an external edit keeps the external edit; 50 rapid saves on one photo end with the last value and one valid file; two quick changes, one of rating and one of label, both land; a malformed sidecar is left byte-identical and reports `Failed`; a read-only folder reports `Failed` with the on-disk value and leaves no temporary file; a folder removed mid-save reports `Failed` and does not recreate it; permissions of an existing sidecar are kept.
- [ ] **Step 2:** Implement: one writer thread, pending changes merged per path, a temporary file with a unique name per attempt, `.NAME.xmp.<random>.culler-tmp`, in the same folder, `sync_all`, then rename. Tests pass. Commit.

### Task 9: Cache, scheduler and folder watching

**Files:** `crates/culler-app/src/{cache,jobs,watch,library}.rs`; test `crates/culler-app/tests/library.rs`.

**Interfaces — Consumes:** Tasks 4 to 8. **Produces:**
```rust
pub enum Size { Grid /* 512 */, Large /* 2560 */, Full }
pub enum Look { Edited, Original }     // Original still applies orientation and crop
pub enum ImageState { Missing, Loading, Ready(Arc<PixelBuf>), Failed(String) }
pub struct Library; impl Library {
  pub fn new(cfg: LibraryConfig, wake: Arc<dyn Fn() + Send + Sync>) -> Self;
  pub fn open(&mut self, folder: PathBuf, recursive: bool);
  pub fn poll(&mut self) -> bool;                      // non-blocking, applies finished work; true if anything changed
  pub fn photos(&self) -> &[Photo];
  pub fn metadata(&self, id: PhotoId) -> Option<Arc<Metadata>>;
  pub fn image(&mut self, id: PhotoId, size: Size, look: Look) -> ImageState;   // requests if missing
  pub fn set_priority(&mut self, focused: Option<PhotoId>, visible: &[PhotoId], near: &[PhotoId]);
  pub fn mark(&mut self, ids: &[PhotoId], change: Change);  pub fn undo(&mut self);  pub fn redo(&mut self);
  pub fn errors(&self) -> &[String];  pub fn progress(&self) -> (usize, usize);  pub fn shutdown(&mut self); }
```

- [ ] **Step 1:** Write failing tests with generated photos: opening 200 files gives 200 photos before any image is decoded; a rating shows in `photos()` at once and is then on disk; a failed save restores the old rating and adds an error; an edited sidecar changed on disk produces a new image, a rating change does not; the cropped image has the crop's shape for both looks; a second open is served from cache with no decode; focused, then visible, then near photos are decoded first; opening another folder drops old work; a half-copied file fails, then loads once complete; cache size stays within its limit, oldest removed first; a corrupt cache file is re-created. Sidecar ownership: a lone `A.jpg` beside an `A.xmp` whose `sidecar_for_extension` is `CR3` shows no rating from it, and rating the photo creates `A.jpg.xmp` and leaves `A.xmp` byte-identical; the same for a RAW+JPEG pair beside a sidecar owned by `PSD`. No rating is written before the photo's sidecar has been loaded and its owner checked.
- [ ] **Step 2:** Implement. The cache key is blake3 of path, size, modified time, look, orientation, crop and develop fields, `RENDERER_VERSION` and size. Images are stored as JPEG quality 92; `Full` is not stored. Memory holds at most 1.5 GB of pixels, least recently used removed first. Watching is debounced by 300 ms, and the app's own temporary files are ignored. Workers: CPU count minus 2, at least 2.
- [ ] **Step 3:** Tests pass. Commit.

### Task 10: Window, folders and grid

**Files:** `crates/culler-app/src/{main,app,theme,settings,textures}.rs`, `src/ui/{folders,grid,toolbar,status}.rs`, `src/platform/{mod,macos}.rs`; test `crates/culler-app/tests/ui.rs` using `egui_kittest`.

**Interfaces — Consumes:** `Library`, `Selection`, `visible`. **Produces:** `CullerApp { library, selection, filter, sort, settings, mode: Mode }`, `enum Mode { Grid, Loupe }`, `enum Command { ... }` with `fn command_for(key: Key, mods: Modifiers) -> Option<Command>` and `fn run(&mut self, Command)`; `Textures::get(&mut self, ctx, id, size, look) -> Option<TextureHandle>`.

- [ ] **Step 1:** Write failing tests: every key in the spec's table maps to its command, except `C` (plan 3); `3` rates the whole selection; pressing `6` twice clears the label; `X` twice clears the rejection; typing in a text field triggers no command; a 6,000-photo grid lays out only visible rows plus one on each side; a rated photo that leaves the filter stays until the focus moves; no commands fire with an empty folder.
- [ ] **Step 2:** Implement the three resizable panels, lazy folder tree (home, Pictures, volumes, favorites), include-subfolders toggle, sort and filter bar, thumbnail size slider and status bar. Cells show image, name, stars, label, reject, pair mark and badge. Rejected photos are dimmed. Neutral dark gray theme. Failed photos show their reason on hover. An empty folder, a disconnected volume and "no photos match the filter" each have their own message. Settings persist: last folder, panel widths, thumbnail size, sort, favorites, auto-advance (off).
- [ ] **Step 3:** Tag the window's Metal layer as Display P3 in `platform/macos.rs`. Use the user's `icon.svg` (repo root) as the window and Dock icon: commit a 512-pixel PNG rendered from it at `crates/culler-app/assets/icon.png` and embed that; do not alter the SVG. Free textures that scroll far out of view. Repaint only when `poll` or input requires it.
- [ ] **Step 4:** Tests pass. Commit.

### Task 9b: Keep the image cache in memory

**Files:** `crates/culler-app/src/{cache,library,app}.rs`, `src/jobs*`; tests in `cache.rs` and `crates/culler-app/tests/library.rs`.

Requirements: the spec's "Cache". This replaces the disk cache of Task 9 and wins over its text.

- [ ] **Step 1:** Write failing tests: after opening a folder, viewing photos large and shutting down, no file exists that was not there before, except sidecars that were rated; returning to a folder in the same run decodes nothing again; a changed crop makes a new image and a rating does not; the compressed limit holds with 6,500 thumbnails and removes the least recently used first; a removed thumbnail comes back when scrolled to; background filling stops at the limit instead of replacing its own images in a loop.
- [ ] **Step 2:** Implement. The store keeps JPEG quality 92 by the same key, shared between workers. Remove the disk code, the cache folder, `CULLER_CACHE_DIR`, `cache_limit` as a disk size, and `clear_cache`. Decompression happens on workers, never on the window's thread.
- [ ] **Step 3:** Measure memory for 6,500 thumbnails. Tests pass. Commit.

### Task 10b: Subfolders in the grid, folder icons, panel tabs and path bar

**Files:** `crates/culler-core/src/kind.rs`, `crates/culler-app/src/{app,command,settings,tree}.rs`, `src/ui/{folders,grid,marks,toolbar}.rs`, a new `src/ui/path_bar.rs`, `src/platform/{mod,macos}.rs`; test `crates/culler-app/tests/ui.rs`.

Requirements: the spec's "Subfolders in the grid", except dropping photos on a tile (plan 3), and the folder icons, the path bar and the three tabs described under "Folders". The groups that already exist in the tree (Favorites, Places, Volumes) become the tabs; saved favorites are kept. Listing happens off the UI thread. Also add `psb` to the file types, read as PSD.

- [ ] **Step 1:** Write failing tests: tiles come first and in name order under every sort and filter; double-click and Enter open; Cmd+Up returns with the focus on the folder just left; `3`, `6` and `X` with a tile focused change no photo, including the photos selected before; Cmd+A and Shift+arrows never select a tile; no tiles with "Include subfolders" on; a folder with only subfolders shows no "No photos here"; a folder created on disk appears; a `.psb` is listed; favorites can be added from a row, a tile, the open folder and a dropped folder (a dropped file adds nothing), never twice, and are removed and reordered; tabs, favorites and their order survive a restart; an older settings file loads; a favorite on a missing drive stays and recovers; switching tabs leaves the open folder and selection alone; each part of the path opens its folder, and the panel follows, changing tab only when the current one does not contain it; a long path keeps the volume and the last folders, with the hidden parts in the "…" menu; the path of a folder on a missing drive stays visible; accented and very long names.
- [ ] **Step 2:** Implement. Icons come from macOS (`NSWorkspace`), are fetched without blocking the window even when a drive is asleep or gone, and are cached by path and refreshed when a volume returns. A neutral vector folder stands in until then and on other systems. Names in the panel stay aligned while icons load; test this with an injected icon source.
- [ ] **Step 3:** Render frames of the three tabs, with several favorites and with none, of the path bar with a short and a very long path at 900x600 and larger, and frames with tiles beside landscape and portrait photos at small and large sizes, and look at them. Tests pass. Commit.

### Task 10e: Mark favorites that are not available

**Files:** `crates/culler-app/src/{tree,icons}.rs`, `src/ui/{folders,icon}.rs`; tests in `crates/culler-app/tests/folders.rs`.

Requirements: the red X in the spec's "Folders".

- [ ] **Step 1:** Write failing tests: the X for a favorite on a drive that is not connected and for a deleted folder, each with its own text; no X while the answer is not known yet, for a slow drive, or for a folder that is there but may not be read; it comes and goes without a click when the drive leaves or returns; a click on such a favorite leaves the open folder and the selection as they are; it can still be removed and moved.
- [ ] **Step 2:** Implement; nothing asks the disk on the window's thread. **Step 3:** Render frames at 1x and 2x, at the narrowest panel too, and look at them. Tests pass. Commit.

### Task 10f: Gray for unplugged drives, locate a folder, clearer dragging

**Files:** `crates/culler-app/src/{tree,app/folders}.rs`, `src/ui/{folders,icon,marks}.rs`, `src/platform/`; tests in `crates/culler-app/tests/folders.rs`.

Requirements: the spec's "Folders", which replaces the red X of Task 10e for drives that are not connected.

- [ ] **Step 1:** Write failing tests: a drive that is not connected gives the gray look with its text and no X, a missing folder the X; the narrow panel shows the symbol; "Locate folder…" only with the X, keeps the place in the list, does nothing when canceled, and refuses a folder that is a favorite already; an unavailable favorite can be dragged, also the first to the end and back; Esc cancels; the order survives a restart.
- [ ] **Step 2:** Implement; the folder dialog never blocks the window's thread. **Step 3:** Render frames at 1x and 2x, the narrowest panel and a drag in progress too, and look at them. Tests pass. Commit.

### Task 10c: Filter menu

**Files:** `crates/culler-core/src/view.rs`, `crates/culler-app/src/app.rs`, `src/settings.rs`, `src/ui/toolbar.rs`, a new `src/ui/filter.rs`; tests in `view.rs` and `crates/culler-app/tests/ui.rs`.

Requirements: the spec's "Filter menu", every section except Color mode, Keywords and Copyright (and the "All keywords" box), which are Task 10d.

- [ ] **Step 1:** Write failing tests: 3 and 5 checked shows both and not 4; ratings and labels narrow each other; "No rating" and "Rejected" are separate; "All RAW photos" and one RAW type; a RAW+JPEG pair counts under both types; only occurring values are listed, with exact counts; orientation and aspect ratio follow rotation and crop; days are local calendar days; camera, lens and ISO list each value once, ISO in number order, and photos without one under "Unknown"; a photo not read yet is hidden by a check that needs its metadata, appears once read if it matches, and the section shows how many are left; rating a photo updates the counts, while it stays in place until the focus moves; a checked option with no photos left stays listed; the pin keeps the checks in another folder, and without it they are cleared; the menu stays open after a check; no rating key acts while it is open; the X shows everything; open and shut sections are remembered; a changed filter never changes which photo a later key rates without the highlight showing it.
- [ ] **Step 2:** Implement. `Filter` holds a set of checked values per section. Counts are computed once per change, not per frame, for 6,500 photos, and not again for each single photo while a folder is being read.
- [ ] **Step 3:** Render frames with the menu open, with few and with many options, at 900x600 and larger, and look at them. Tests pass. Commit.

### Task 10d: Filter by keywords, copyright and color mode

**Files:** `crates/culler-xmp/src/lib.rs`, `src/read.rs`; `crates/culler-image/src/lib.rs`, `src/meta.rs`, `src/protocol.rs`; `crates/culler-core/src/view.rs`; `crates/culler-app/src/ui/filter.rs`; tests beside each.

Interfaces: `XmpData` gains `keywords: Vec<String>` (`dc:subject`) and `copyright: Option<String>` (`dc:rights`, the `x-default` text). `Metadata` gains the color mode, and the file's own keywords and copyright (embedded XMP, else EXIF Copyright and IPTC keywords where the file has them). These are only read, never written.

- [ ] **Step 1:** Write failing tests: keywords and copyright from a sidecar, from embedded XMP and from EXIF; the sidecar wins; no keywords; any and all of the checked keywords; duplicate and differently cased keywords; very long or very many values stay within the reading limits; color mode of RGB, grayscale and CMYK files and of a RAW file; writing a rating leaves keywords and copyright byte-identical.
- [ ] **Step 2:** Implement. **Step 3:** Render frames with many keywords and look at them. Tests pass. Commit.

### Task 10g: Filter bar instead of the filter menu

**Files:** create `crates/culler-app/src/ui/filter_bar.rs` (more files beside it as needed), replacing `src/ui/filter.rs`; modify `src/ui/{mod,toolbar}.rs`, `src/app/filter.rs`, `src/settings.rs`; test `crates/culler-app/tests/filter_bar.rs`, and move the tests of `tests/filter.rs` that still apply.

Requirements: "Filter bar" in the spec. Matching, counting, the pin and the keyword search stay as they are.

- [ ] **Step 1:** Write failing tests: the button shows and hides the bar and the filter stays on; 3 and 5 stars together from the top row; a check in a column and one in the top row narrow each other; choosing, adding, removing and moving columns, remembered after a restart, with an older settings file and with unknown section names in it; removing a column clears its checks; the height is remembered and kept within limits at 900x600; keys typed in the search field rate nothing; Space, arrows and rating keys after a click in the bar act on the photos, not on the bar; Tab reaches the checkboxes; the scroll position of the grid and the focused photo stay when the bar opens or closes; rows do not move under the pointer while a folder is read.
- [ ] **Step 2:** Implement. Only rows in view are laid out, so hundreds of options stay fast. Remove the menu and what only it used.
- [ ] **Step 3:** Render frames at 1x and 2x, 900x600, 1440x900 and wider, with no filter, several checks, 400 keywords and while reading, and look at them. Tests pass. Commit.

### Task 10h: Aperture, shutter speed and focal length in the filter bar

**Files:** modify `crates/culler-core/src/filter.rs`, `crates/culler-app/src/{app/filter,library/shown}.rs`, `crates/culler-app/src/ui/filter_bar/{columns,names}.rs` as needed; tests beside them and in `crates/culler-app/tests/filter_bar.rs`.

Requirements: the three rows in the spec's table under "Filter bar", and the point below it.

- [ ] **Step 1:** Write failing tests: order and names of the options (F0.95, F2.8, F11; 1/8000, 1/200, 0.8 s, 2.5 s, 30 s, bulb; 23.5 mm counts as 24 mm); nearly equal values are one option; each range's limits, only ranges that occur, and a range together with a single length; zero, missing and not a number are unknown; combined with camera and ISO; the choice of columns is saved and loaded, and older settings load.
- [ ] **Step 2:** Implement. Tests pass. Look at frames with the three columns at 1440 and 900 points. Commit.

### Task 10i: Stars and labels in the toolbar

**Files:** modify `crates/culler-app/src/ui/{toolbar,filter_bar}.rs`, `crates/culler-app/src/ui/filter_bar/{button,choices,columns}.rs`, `crates/culler-app/src/settings.rs` as needed; tests in `crates/culler-app/tests/{filter_bar,targets}.rs`.

Requirements: "Filtering" in the spec.

- [ ] **Step 1:** Write failing tests: stars, rejected and labels are in the toolbar with the bar hidden and shown, and gone from the bar; each works with one click, several together; "More filters" shows and hides the bar and counts only its own checks; the X clears both; Edits is a column, also for settings saved before; at 900 points every button is there and none overlaps the sort menu or the panel buttons; none of them in the loupe; rating keys, arrows and Space reach the photos after a click; no button moves while a folder is read.
- [ ] **Step 2:** Implement. Tests pass. Look at frames at 900, 1440 and 2560 points, bar hidden and shown. Commit.

### Task 11: Details and loupe

**Files:** `crates/culler-app/src/ui/{details,loupe}.rs`, `src/{app,command,settings}.rs`, a zoom module without egui drawing in it; extend `tests/ui.rs`.

**Interfaces — Consumes:** Task 10; `badge`, `not_shown`.

- [ ] **Step 1:** Write failing tests: details for a photo with no EXIF shows file facts and no empty rows; shutter `0.004` prints `1/250 s` and `2.0` prints `2 s`; a multi-selection shows its count and total size; Space enters the loupe and Esc returns to the same photo; next stops at the last photo; `Z` toggles fit and the default zoom; a click zooms with the clicked point staying under the pointer, and a second click returns to fit; a drag pans and does not toggle; scrolling zooms around the pointer between fit and 800 percent; each default zoom choice works and is remembered; `F` enters full screen, hides panels and bars, and rating keys still work there; Esc returns to where full screen was opened from; with "Open in full screen" on, Space goes there directly; `O` switches look and shows which one is active; zoom resets on photo change, and with "Keep zoom" on, zoom and relative position stay, also between portrait and landscape photos.
- [ ] **Step 2:** Implement. Details follows the spec's Details section, with clickable stars and labels and selectable text. The loupe shows the best image already available, then `Large`, then `Full` when the zoom needs more pixels than `Large` has, with a loading mark and without a jump when it arrives; it prefetches one photo each way. Zoom, full screen and their options follow the spec's "Full-screen and compare". `Full` images wider than the GPU texture limit are drawn in tiles.
- [ ] **Step 3:** Tests pass. Commit.

### Task 11f: Zoom in steps, with the percentage shown

**Files:** modify `crates/culler-app/src/{zoom,app/loupe,ui/loupe,ui/message}.rs`; tests in `zoom.rs` and `crates/culler-app/tests/loupe.rs`.

Requirements: "Scroll to zoom" and "Zoom shown" in the spec's "Full-screen and compare".

- [ ] **Step 1:** Write failing tests: the next and previous step from fit, between steps (after a pinch or Fill) and at both ends; fit just below, at and above a step, and above 100% for a small photo; one notch is one step; many small trackpad movements add up to a step, a change of direction starts again, and coasting after a flick adds none; the point under the pointer stays; pinching is smooth; the percentage appears in full screen and in the loupe, goes away by itself, and does not cover the message about unsaved ratings.
- [ ] **Step 2:** Implement. Tests pass. Look at frames of both views. Commit.

### Task 11e: Camera display in the details panel

**Files:** create `crates/culler-app/src/ui/display.rs` (the look, drawn with egui's painter, no font or image file); modify `src/ui/{details,facts}.rs`; tests beside them and in `crates/culler-app/tests/loupe.rs`.

Requirements: "Camera display" in the spec's "Details".

- [ ] **Step 1:** Write failing tests for the texts: 1/200, 1/8000, 0.8 s as 0"8, 2.5 s as 2"5, 30 s as 30", bulb and 125 s; F1.2, F4.0, F11; ISO 50 to 409600; 50 mm, 70 mm, 23.5 mm; each value missing, zero or not a number; then for the panel: the display is there while reading, with several photos and for a photo without EXIF; the six values are not repeated below; the accessible sentence.
- [ ] **Step 2:** Implement. The segments must give every digit and the letters and signs used, without ambiguity between 5 and S or 8 and B.
- [ ] **Step 3:** Render frames at 1x and 2x, at the narrowest, usual and widest panel, with the longest lens name, no values, and while reading, and look at them. Tests pass. Commit.

### Task 11b: Burst stacks

**Files:** `crates/culler-image/src/{lib,meta,protocol}.rs` (capture time gains its fraction of a second), a new `crates/culler-core/src/stack.rs`, `crates/culler-core/src/{photo,selection}.rs`, `crates/culler-app/src/{app,command,settings}.rs`, `src/ui/{grid,toolbar}.rs`; tests beside each.

Requirements: the spec's "Burst stacks".

- [ ] **Step 1:** Write failing tests: gaps of 0.4 s stack and 0.6 s do not; two cameras never share a stack; times without fractions do not stack; a rating key on a closed stack changes only the photo shown; "keep the selected, reject the rest" changes only that stack and is undone in one step; filter first, then stack; a photo that arrives or gets its time later joins without moving the focus to another photo; arrows, Shift+arrows, Cmd+A and auto-advance with closed and open stacks; a stack of 112.
- [ ] **Step 2:** Implement, linear in the number of photos. **Step 3:** Render frames with closed and open stacks and look at them. Tests pass. Commit.

### Task 11c: Focus point, warnings and histogram

**Files:** `crates/culler-image/src/{lib,meta,protocol}.rs`, a new `focus.rs` there, `crates/culler-develop/src/geometry.rs`, `crates/culler-app/src/ui/{loupe,details,grid}.rs`, `src/{app,command}.rs`; tests beside each.

Requirements: the spec's "Focus point" and "Highlight and shadow warnings". Canon stores areas relative to the image center (`AFInfo`), Fujifilm a pixel (`FocusPixel`); confirm both, with their axes and the image size they refer to, against ExifTool output on the sample files. Other makers show "not recorded" until verified on a real file.

- [ ] **Step 1:** Write failing tests: both formats; a point through rotation and crop; a point outside the crop; damaged maker notes; warnings only for 0 and 255 in all channels; histogram totals.
- [ ] **Step 2:** Implement; work on pixels happens on workers. **Step 3:** Render frames and compare the point with the sharp area on sample photos. Tests pass. Commit.

### Task 11g: Zoomed area in the preview, and the focus point as an option

**Files:** modify `crates/culler-app/src/{zoom,command,app/inspect,app/loupe,ui/details,ui/inspect,ui/loupe}.rs`; tests in `zoom.rs`, `crates/culler-app/tests/{loupe,inspect}.rs`. Comes after Task 11c.

Requirements: "Zoomed area in the preview" in the spec's "Full-screen and compare", and "Focus point".

- [ ] **Step 1:** Write failing tests for the rectangle: none at fit, in the grid and with several photos selected; its place and size at 100%, 400% and Fill, with crop, crop angle and rotation, and when only one side is larger than the window; it follows scrolling, panning, the window's size and the next photo with "Keep zoom".
- [ ] **Step 2:** Write failing tests for dragging: the photo moves with the pointer so that the grabbed point stays under it; it stops at the edges and starts again only when the pointer is back; a press elsewhere brings the rectangle there; leaving the preview while dragging keeps the drag; a photo change ends it; no rating, selection or zoom change comes from it; the drag does not scroll the panel.
- [ ] **Step 3:** Write failing tests for the focus point: `A` changes no zoom; it stays on for the next photo; `Shift+A` zooms to the point and back; the mark is in the preview too, with the rectangle around it.
- [ ] **Step 4:** Implement. Tests pass. Look at frames with rectangle, focus point and warnings together. Commit.

### Task 11i: Camera clocks

**Files:** create `crates/culler-core/src/clocks.rs`, `crates/culler-app/src/{app,ui}/clocks.rs`; modify `library/apply.rs`, `settings.rs`, `ui/{toolbar,facts}.rs`; tests in `clocks.rs` and `crates/culler-app/tests/clocks.rs`. Comes after Task 11b, whose `CameraKey` tells the cameras apart.

Requirements: "Camera clocks" in the spec. **Produces**, for the batch rename window: the camera's own time and the corrected time of a photo, and the correction in words.

Approach: `Photo::captured` holds the corrected time, so that sorting, bursts, filters and renaming need no change; the camera's own time is kept beside it. It is set in one place, when a photo has been read and when a correction changes.

- [ ] **Step 1:** Write failing core tests: a correction forward and back, over midnight, a month's end and by days; photos without a time or camera stay as they are; the fraction of a second is kept; two bodies of one model with serial numbers are told apart; the correction from two photos, either camera being right; two photos of one camera or without a time are refused with the reason; the nearest folder's correction counts.
- [ ] **Step 2:** Write failing window tests: two cameras 80 seconds apart interleave after "Taken at the same moment…"; focus and selection stay; the capture date filter and bursts follow; photos read after the change are corrected too; details shows both times; the correction is there after a restart and in a subfolder, and not in another folder; undo; no key rates while the window is open; no file or sidecar changes.
- [ ] **Step 3:** Implement. Tests pass. Look at frames of the menu, the window and the question. Measure a change with 6,000 photos. Commit.

### Task 11j: Name bar

**Files:** create `crates/culler-app/src/ui/name_bar.rs`, `crates/culler-app/assets/icon-128.png`; modify `ui/mod.rs`, `theme.rs` if a color is missing, `packaging/README.md`; test `crates/culler-app/tests/name_bar.rs`.

**Interfaces:** `pub fn show(ui: &mut Ui)` in `ui/name_bar.rs`, called first in `ui::show` after the full screen case. Uses `app::TITLE`.

Requirements: "Name bar" in the spec. Values: panel id "name", exactly 44 points high, fill black, inner margin 16 left and right; icon 28 by 28 points; 10 points between icon and name; name in the app's bold style, size 17, white. The PNG is 128 by 128 pixels with transparency, made from the same SVG files and in the same way as the small sizes in `packaging/bundle.sh`; `packaging/README.md` says how to make it again. The texture is loaded once, not in every frame, and drawn smoothly at 1x and 2x.

- [ ] **Step 1:** Write failing tests: the bar shows `TITLE` in the grid and in the loupe, above the toolbar and 44 points high; in full screen it is not there; at 900 by 600 every toolbar button is still inside the window; the embedded PNG decodes to 128 by 128 with transparent corners.
- [ ] **Step 2:** Implement. Tests pass. Look at frames at 1x and 2x, 900 by 600 and 1440 by 900. Commit.

### Task 11h: Shortcut sheet

**Files:** create `crates/culler-app/src/ui/shortcuts.rs`; modify `command.rs`, `app.rs`, `ui/toolbar.rs`; test `crates/culler-app/tests/shortcuts.rs`. Comes after Tasks 11b, 11c, 11d and 11g are merged, since each adds keys.

Requirements: "Shortcut sheet" in the spec. `?` is a typed character, not a key: on French keyboards it is elsewhere.

- [ ] **Step 1:** Write failing tests: `?` opens and closes it, also on a French keyboard, in the grid, loupe and full screen, and not in a text field; no rating key works while it is open; every key that has a command is listed and every listed key has one; it fits a window of 900 by 600 or scrolls.
- [ ] **Step 2:** Implement. Tests pass. Look at frames. Commit.

### Task 11k: Go through a burst in the loupe

**Files:** modify `crates/culler-app/src/app/{stacks,loupe}.rs`, `app.rs`, `ui/loupe.rs`; test `crates/culler-app/tests/burst_loupe.rs`.

Requirements: "Bursts in the loupe and in full screen" in the spec. The grid's own list and its arrows stay as they are; the loupe steps through `photos()` of the stacks, which holds all photos that pass the filter, in order. The text is "3 of 8", at the bottom center of the photo area, on a dark, half-transparent ground, readable on any photo.

- [ ] **Step 1:** Write failing tests, in the loupe and in full screen, with closed and with open stacks: right from the photo before a burst shows its first photo, then each one, then the photo after it; left the same way back, entering a burst at its last photo; the count at each step, and none for a single photo; a star, label or `X` changes only the photo shown, also for one hidden in the grid; auto-advance and `N` reach hidden photos; a photo that a rating takes out of the filter, or that is deleted, while shown; Esc leads back to the grid with the stack still closed, in view and focused, and the next rating key there changes only the photo the cell shows; Space on a closed stack starts at the photo it shows; in full screen from compare the arrows still stay among the compared photos; with stacks turned off nothing changes.
- [ ] **Step 2:** Implement. The neighbors loaded ahead are those the arrows lead to. The count does not cover the zoom percentage, the rating shown briefly, or a message.
- [ ] **Step 3:** Look at frames at 900 by 600 and 1440 by 900, in the loupe and in full screen, fit and zoomed. Tests pass. Commit.

### Task 11l: Filter by sharpness

**Files:** create `crates/culler-image/src/sharpness.rs`, `crates/culler-app/src/library/sharpness.rs`; modify `culler-image/src/{lib,protocol,client}.rs`, `culler-app/src/{jobs,library}.rs`, `app/filter.rs`, `ui/filter_bar.rs`; tests beside them and `crates/culler-app/tests/sharpness.rs`.

**Interfaces — Produces:**
```rust
pub enum Sharpness { Sharp, Blurred, NotSure }
/// `points`: the focus areas, in parts of the picture as stored. None of them: NotSure.
pub fn sharpness(gray: &GrayPicture, points: &[FocusArea]) -> Sharpness;
```

The measure, for a picture `w` wide, with `px = 4096 / w`:
1. Brightness only; 13 by 13 tiles of 64/px pixels around the focus point (the focus area nearest to the median of all; between two groups there is only background).
2. Gradients `m1` and `m2` (central differences) after a blur with sigma 1 and sigma 2. An edge pixel is a local maximum of `m1` across the edge, with `m1` above 5 gray levels (6 in a picture over 2,048 wide).
3. `r = (m1/m2)^2`, kept within 1.0005 to 4.8; width = `sqrt(max(0, (4 - r) / (r - 1))) * px`.
4. Per tile the median width, if it has at least 24/px edge pixels in a picture up to 2,048 wide, else 24; the same for each of 4 edge directions with half as many.
5. Over the tiles within 5 tiles of the focus point, at least 5 of them: A = 30th percentile of the widths, D = the largest of the four directions' 30th percentiles. Score = (A + D) / 2. If no direction has 5 tiles: sharp if A alone is within the sharp limit, blurred if A / 2 is above the blurred limit, else not sure.
6. Over 2,048 wide with fewer than 5 usable tiles: halve the picture and try again, at most twice. Still too few: not sure.
7. Up to 2,048 wide: sharp up to 1.9, blurred above 2.65. Wider: sharp up to 1.3, blurred above 1.9. Between: not sure.

The picture: the smallest one in the file that is at least 1,600 wide (1,620 by 1,080 in a CR3), else the largest, decoded to about 4,000 wide.

- [ ] **Step 1:** Write failing tests for the measure on made-up pictures: a sharp edge pattern; the same blurred by a known width, by defocus and by motion; a sharp subject on a soft ground and the reverse, with the focus point on each; low contrast; noise alone; a plain surface; no focus point; a focus point at the border.
- [ ] **Step 2:** Implement it. The results equal those of the trial program on the sample RAWs.
- [ ] **Step 3:** Write failing tests for the app: only Blurred, and Sharp with Not sure, show the right photos; the number of photos still to measure is shown, and they stay hidden while a check is on; nothing is measured while the column is absent or the bar closed without a check; thumbnails, the loupe and metadata go first; another folder stops the work; a changed or replaced file is measured again, a rating does not cause it, and a renamed or moved photo keeps its result; a photo that cannot be read is not sure; in a RAW+JPEG pair the RAW decides. The column is added once for users who have saved columns.
- [ ] **Step 4:** Implement. Every option has its count; the note in the column reads "Measured at the focus point. Slight blur can be missed."
- [ ] **Step 5:** Measure 6,000 photos made of copies of the samples: time in all, and that opening a photo and scrolling are not slower meanwhile. Look at frames of the bar at 900 by 600 and 1440 by 900. Tests pass. Commit.

### Task 11d: Search, copy names and progress

**Files:** `crates/culler-core/src/view.rs`, `crates/culler-app/src/{app,command}.rs`, `src/ui/{toolbar,status}.rs`; tests beside each.

Requirements: the spec's "Search by name", "Copy names" and "Progress".

- [ ] **Step 1:** Write failing tests: part of a name, a pasted list with numbers not found, accents and case; keys typed in the field rate nothing; search with a filter; reviewed counts follow ratings and undo; `N` skips reviewed photos, respects the filter and says when none is left.
- [ ] **Step 2:** Implement. Tests pass. Commit.

### Task 12: Real-shoot check

**Files:** `crates/culler-app/src/bin/culler-bench.rs`, `README.md`.

- [ ] **Step 1:** `culler-bench <folder>` measures time to photo list, time to first 50 grid images, images per second and peak memory. It never writes to the folder. It stops after 60 seconds.
- [ ] **Step 2:** Run it on the reference shoot. Compare with the spec: list within 1 second, memory under 4 GB. Report the numbers as measured, including misses.
- [ ] **Step 3:** Launch the app on a copied sample folder and take a screenshot. Check visually: cropped photos are cropped, portrait photos are upright, edits are visible, ratings match the sidecars.
- [ ] **Step 4:** README: how to build and run, keys, what the edited badge means, and that ratings on standalone JPEG, DNG, TIFF and PSD files may not reach Adobe apps. Commit.
