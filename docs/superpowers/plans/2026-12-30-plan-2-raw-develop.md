# RAW Development (Plan 2 of 3) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Edited RAW photos are developed from the sensor data, close enough to Lightroom to choose by, and replace the quick picture in the background.

**Architecture:** The helper process unpacks the RAW and averages the sensor's mosaic straight to the size needed, in camera color. `culler-develop` turns that into the finished picture on the processor: color noise, camera color, area brightness, one tone curve, color. The app treats the result as a third look of the photo, made after the quick one and shown in its place.

**Tech Stack:** as in Plan 1. No new library.

**Spec:** `docs/superpowers/specs/2026-12-30-photo-culler-design.md`: "Image pipeline", "Edits applied", "Edits not applied", "Badge", "Color", "Cache", "Success criteria", "Testing".

**Measurements:** made on 16 held-out photos of two cameras, against exports from Lightroom Classic. Typical color error (CIEDE2000, held-out photos, median) today 5.1 for Canon and 4.7 for Fujifilm; with this plan 2.1 and 2.0.

**Order:** after Plan 3, or at the same time in the lanes marked below.

## Global Constraints

All constraints of Plan 1 hold. In addition:

- Values and formulas come from the study. No Adobe profile, table or SDK code, and no code from GPL programs, may be used or looked up for this.
- A photo is never shown worse than today: if the RAW cannot be developed for any reason, stage 1 stays, without an error on the photo.
- Tests with real photos are `#[ignore]`d and fail if their variable is unset: `CULLER_SAMPLES` as before, and `CULLER_EXPORTS` for a folder with `NAME.CR3|RAF`, `NAME.xmp` and `NAME.lightroom.jpg` (any case). No pixel, name or path of them in a committed file or a report.
- At most two RAWs are developed at once, and never on the last free worker. Memory of the whole app stays below the 4 GB of the spec.

## Departures from the spec

Presented to the user on 2026-12-30 as the plan's recommendation; the user has the last word.

| Spec | This plan | Why |
|---|---|---|
| Develop pass on the graphics chip, with a processor version for tests | One version, on the processor | Reading the RAW takes 1 s (CR3) to 5 s (RAF) of processor time, developing a thumbnail 0.1 to 0.2 s and a loupe image about 1.3 s over all cores. Nothing is redone per frame. Two versions would cost more than they save. Task 8 measures the one case that could change this. |
| Lens corrections are not applied | Brightness towards the corners is, for lenses with a measured value; distortion is not | Without it the error rises from 1.6 to 2.0 (Canon) and 1.9 to 3.2 (Fujifilm). |
| Noise reduction is not applied | Color noise is smoothed, as Lightroom does by default | Without it the error at high ISO rises from 1.6 to 2.7. |
| Every edited RAW gets stage 2 | Only camera models with tuned values | Without them the result is hardly better than stage 1 (3.1 and 4.1, wrong colors for one). A model is added with one table row and a few exports. |

## Review Focus

1. A blown-out sky or lamp, with exposure or highlights turned down: it stays neutral white and does not turn pink or gray (Task 2).
2. White balance set by hand on a Fujifilm photo: setting the as-shot numbers changes nothing (Task 2).
3. Zooming or coming back to a developed photo: the picture does not jump back to the quick look and forth again (Tasks 6 and 7).
4. A RAW that is damaged, still being copied, or of a kind without a normal mosaic (small RAW, X-Trans): stage 1 stays, no error, and no endless new attempts (Tasks 1 and 7).
5. A strongly cropped photo: the developed picture is not visibly less detailed than the quick one it replaces (Task 5).

## How it works

Everything below is in linear light unless it says "encoded", which means the sRGB curve.

1. **Read.** Helper: black level removed, squares of `n` x `n` sensor pixels averaged per color. No white balance, no clipping of small negative values.
2. **White balance and highlights, then color noise.** The camera's or converted multipliers, clipped highlights made neutral, and only then the colors (not the brightness) smoothed at this size, before scaling. The highlight rule comes first, since smoothing would spread the color of clipped pixels into a pink line around them. The full level is the smallest multiplier, at least 0.5.
3. **Frame.** Crop, turn and scale with the rules of `geometry.rs`, in 16 bits or float.
4. (White balance and highlights moved to step 2.)
5. **Camera color to ProPhoto primaries (D50)**: LibRaw's matrix, rows scaled so that neutral stays neutral, then the camera's 3x3 correction. Negative values become 0.
6. **Gain**: `2^(exposure + camera offset) * (1 + corner * r²)`, `r` = distance from the center of the *uncropped* photo, 1 at its corner.
7. **Shadows and highlights** by the brightness of the area. That brightness is measured before the camera's 3x3 correction, as in the study; the expected levels in Task 5 depend on it.
8. **Tone**: one curve on the strongest and the weakest channel, the middle one in proportion, as `Table::apply` in `cpu.rs` does.
9. **Color**: saturation, vibrance, then the mixer.
10. To Display P3, clipped, encoded, 8 bits. Orientation last.

## Tasks at a glance

| Task | Needs | Files | Can start |
|---|---|---|---|
| 1 Sensor data from the helper | – | `culler-image` | now |
| 2 Camera values, white balance, highlights | – | `culler-develop/src/raw/camera.rs` | now |
| 3 Tone and color | – | `culler-develop/src/raw/tone.rs`, small moves in `cpu.rs` | now |
| 4 Color noise | – | `culler-develop/src/raw/noise.rs` | now |
| 5 Put together, and check against exports | 1 to 4 | `culler-develop/src/{raw,geometry}.rs`, `tests/`, `examples/` | after 1 to 4 |
| 6 Third look: queue and rendering | type names of 1 and 5 | `culler-app/src/{jobs,cache}.rs`, `jobs/` | after 5; the queue part now |
| 7 Library and window | 6; Plan 3 Tasks 5 and 6 | `library.rs`, `library/apply.rs`, `ui/` | after those |
| 8 Full size at 100% | 7, loupe zoom of Plan 1 | several, listed there | after 7 |
| 9 Slider strengths from single-slider exports | 5, exports from the user | values in `raw/*.rs` | when the exports are there; beside 6 to 8 |
| 10 Real-shoot check, spec, help | all | docs | last |

**Side by side:** 1, 2, 3 and 4 share no file; Task 2 creates `src/raw.rs` with the three `mod` lines and `pub use`, and is merged first. Then 5, with 6's queue part beside it. Then 7 and 9.

### Where this touches Plan 3 (file work)

- **Shared files:** `jobs.rs` (Plan 3 adds `Finished::Files`, this plan a `Look`), `cache.rs` (`Cache::rename` there, a third look in the key here), `library/apply.rs` and `library.rs`. Tasks 1 to 5 share nothing with it, so they can run at the same time. Tasks 6 and 7 wait for Plan 3's Tasks 5 and 6.
- `Cache::rename` must move the keys of **all** looks and sizes. Whoever comes second adds the case to its test.
- A photo can move while its RAW is being developed. The result counts by id and revision, never by path. A read that fails since the file has just moved is `Passing`, not final.
- File work must not wait for a develop: moving a file that is being read is safe on the same drive.
- Compare view asks for up to four large images; each shows stage 1 until its developed one is there.
- `packaging/bundle.sh` needs no change: no new library, no shader file.

---

### Task 1: Sensor data from the helper

**Files:** Modify `crates/culler-image/shim/libraw_shim.{h,cpp}`, `src/{raw,lib,protocol,decode,helper,client}.rs`; create `src/sensor.rs`; tests beside them, in `tests/service.rs` and `tests/raw_samples.rs`.

**Interfaces — Produces:**
```rust
/// 16-bit camera color: 2000 is black, 62000 the level at which the sensor is full.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SensorBuf { pub width: u32, pub height: u32, pub rgb: Vec<u16> }
pub const SENSOR_BLACK: f32 = 2000.0;  pub const SENSOR_RANGE: f32 = 60000.0;
#[derive(Debug, Clone, PartialEq)]
pub struct Sensor {
  pub pixels: SensorBuf,             // the photo's frame, unrotated, uncropped
  pub reduced: u32,                  // sensor pixels per pixel, 1 or even
  pub full_size: (u32, u32), pub orientation: u8,
  pub multipliers: [f32; 3],         // as shot, green = 1
  pub cam_xyz: [[f32; 3]; 3],        // XYZ (D65) to camera, from LibRaw
  pub as_shot: Option<(f32, f32)>,   // kelvin and tint, as `Decoded` has them
  pub model: String, pub lens: String }
impl DecoderPool {
  /// `min_edge`: of the whole photo. Reduced by the largest even number that keeps it. Blocks.
  pub fn sensor(&self, path: &Path, min_edge: u32) -> Result<Sensor, ImageError>; }
```
Shim: `int shim_sensor(shim_raw*, int by, uint32_t* width, uint32_t* height)` unpacks (with the check of `error_count` that `shim_decode` has), and `int shim_sensor_copy(shim_raw*, uint16_t* dst)` averages. `reduced` is at least 2.

- [ ] **Step 1:** Write failing tests. `sensor.rs`: `reduction((8192, 5464), 512) == 16`, `(.., 2560) == 2`, `(.., 4096) == 2`, `(.., 5000) == 2`, `((11648, 8736), 2560) == 4`. Protocol: a `Sensor` survives a write and a read; one with a wrong pixel count is refused; its pixels are not counted against `MAX_REPLY`. Service: `sensor` of a JPEG is `Unsupported`; a truncated RAW gives `Err` and the next request works.
- [ ] **Step 2:** Write ignored tests over every CR3 and RAF in `CULLER_SAMPLES`: sizes are `frame / reduced`, rounded down; the same photo read at `reduced` 4 and 8, the first averaged 2 x 2, differs by at most 2 levels per value; `multipliers[1] == 1.0`; the helper's footprint stays below 450 MB.
- [ ] **Step 3:** Implement. Black of a mosaic place is `black + cblack[color] + cblack[6 + row % cblack[4] * cblack[5] + column % cblack[5]]`, the last part only if `cblack[4]` and `[5]` are not 0. White is `color.maximum`. The colors of the 2 x 2 pattern come from `COLOR(row, column)` at the frame's corner; both greens are averaged. Values are clamped to 0 to 65535, so noise below black survives. Everything without a 2 x 2 mosaic (`raw_image` missing, or `filters` below 1000) is `Unsupported`.
- [ ] **Step 4:** Budget: `2 * raw width * raw height + 6 * width * height` bytes. This makes GFX files count as large, as today.
- [ ] **Step 5:** Tests pass. Report time and memory for one CR3 and one RAF; the study had 184 and 367 MB at `reduced` 2. Commit.

### Task 2: Camera values, white balance, highlights

**Files:** Create `crates/culler-develop/src/raw.rs`, `src/raw/camera.rs` (and empty `tone.rs`, `noise.rs`); modify `src/lib.rs`.

**Interfaces — Produces:**
```rust
pub struct Camera { pub model: &'static str, pub offset: f32 /* stops */, pub correction: [[f32; 3]; 3],
  pub mired: f32, pub tint: f32 /* Adobe's value minus ours */ }
pub struct LensLight { pub camera: &'static str, pub lens: &'static str, pub corner: f32 }
pub fn camera(model: &str) -> Option<&'static Camera>;      // LibRaw's model name, exact
pub fn corner_light(model: &str, lens: &str) -> f32;        // 0 if unknown
pub fn is_developed(model: &str) -> bool;
pub(crate) struct CameraColor { /* multipliers and one matrix */ }
impl CameraColor {
  pub fn new(camera: &Camera, multipliers: [f32; 3], cam_xyz: [[f32; 3]; 3], white: Option<(f32, f32)>, as_shot: Option<(f32, f32)>) -> CameraColor;
  pub fn multipliers(&self) -> [f32; 3];
  pub fn apply(&self, camera_rgb: [f32; 3]) -> [f32; 3];    // 0 black, 1 full; gives linear ProPhoto, never negative
}
pub(crate) const LUMA: [f32; 3] = [0.28807, 0.71184, 0.00009];
```

Values:

| Model (LibRaw) | offset | correction, rows | mired | tint |
|---|---|---|---|---|
| `EOS R5 Mark II` | -0.766 | `1.016 0.008 -0.024` / `0.055 0.933 0.012` / `-0.006 0.014 0.992` | 3.7 | 2.2 |
| `GFX100S II` | -1.392 | `1.120 -0.064 -0.056` / `0.058 0.981 -0.039` / `0.088 -0.051 0.963` | -12.1 | 2.1 |

| Model | Lens | corner |
|---|---|---|
| `EOS R5 Mark II` | the 70-200 mm f/2.8L IS II, as LibRaw spells it | 0.524 |
| `GFX100S II` | the 50 mm f/1.2L, as LibRaw spells it | 1.044 |

- [ ] **Step 1:** Write failing tests. Each row of `correction` adds up to 1 within 0.001. For both cameras (use the matrix in `color.rs`'s tests for Canon, and `1.2806 -0.5779 -0.1110 / -0.3546 1.1507 0.2318 / -0.0177 0.0996 0.5715` with multipliers `577/302, 1, 548/302` for Fujifilm), gray in gives equal channels within 0.1 percent, at the same level. With `white` equal to Adobe's as-shot numbers (Canon 5250, +7 with ours 5355, +4.8; Fujifilm 5650, +25 with ours 5273, +23.0) each multiplier changes by less than 1 percent; without the shift the Fujifilm ones would change by 5. A higher temperature makes the result redder and less blue. An unknown as-shot value or `white: None` keeps the camera's multipliers. A pixel that is full in all channels, `[1, 1, 1]`, gives equal channels within 0.1 percent for both cameras. Green rising from 0.94 to 1 with red and blue at 0.9 gives no jump above 0.1 per 0.005 step.
- [ ] **Step 2:** Implement. The matrix is the inverse of `cam_xyz * (ProPhoto to XYZ D65, Bradford)` with each row scaled to add up to 1, times which `correction`. Chosen white: take 1e6 / kelvin minus `mired`, and tint minus `tint`, to get to our scale; turn both the chosen and the as-shot values into multipliers `1 / (cam_xyz * white)`, and scale the camera's multipliers by their ratio, green kept at 1. Use the black body and tint functions that `cpu.rs` has in `light`, before its conversion to P3.
- [ ] **Step 3:** Highlights: with `m` = the largest of the three raw values and `t` = `m` from 0.95 to 1 as 0 to 1, each balanced channel `v` becomes `v + (min(v, 1) - v) * t`. This gives up some highlight detail for a neutral white. No sample had clipped areas, so look at one that has and report.
- [ ] **Step 4:** Tests pass. Commit.

### Task 3: Tone and color

**Files:** Create `crates/culler-develop/src/raw/tone.rs`; in `src/cpu.rs` only make `PointCurve`, `parametric`, `ColorEdit`, `box_blur`, `encode`, `decode`, `unit` and `light` `pub(crate)`.

**Interfaces — Consumes:** `Params`. **Produces:**
```rust
pub(crate) struct Tone;
impl Tone {
  pub fn new(p: &Params, gain_stops: f32) -> Tone;                       // exposure plus the camera's offset
  pub fn area_gain(&self, area: f32 /* log2 of brightness, before the gain */) -> f32;   // in stops
  pub fn finish(&self, rgb: [f32; 3] /* ProPhoto, after all gains */) -> [f32; 3];       // ProPhoto, 0 to 1
}
/// Brightness of the area around each pixel of a small copy, log2.
pub(crate) struct Area;
impl Area { pub fn new(brightness: &[f32], width: usize) -> Area; pub fn at(&self, u: f32, v: f32 /* 0 to 1 */, own: f32) -> f32; }
```

Formulas, with sliders as -1 to 1 and `smooth(e, a, b)` the usual smoothstep:

- `f(x) = (1 + (x / 0.18)^-1.793)^-0.831`; `base(x) = min(encoded(f(x) / f(0.18 * 2^5.868)) + 0.043, 1.2)`
- area, with `e = min(base(area brightness * gain), 1)`: stops = `1.231 * shadows * (1 - smooth(e, 0, 1.09)) + 0.230 * highlights * smooth(e, 0.493, 1)`
- tone, encoded: `y = base(x)`; if `y < 1`, `y += 0.7 * contrast * y (1 - y)(2y - 1)`; `y += w * whites * min(y, 1)^3` with `w` 0.345 above 0 and 0.30 below; `y += b * blacks * max(1 - y, 0)^4` with `b` 0.410 below 0 and 0.20 above; clamp to 0 to 1; then `parametric`, the point curve, and the channel curves
- not tuned, since no sample has them: blacks above 0, whites below -14, shadows below 0, highlights above 0. The two smaller factors only keep tones in order.
- color, linear: `chroma = (max - min) / max`; distance from `LUMA` gray times `1.076 * (1 + saturation) * (1 + 0.6 * vibrance * (1 - chroma))`, not below 0; then `ColorEdit` for the mixer only
- `Area`: guided filter as in `AreaTone`, on log2 brightness (never below 2^-13), longer side at most 512 cells, radius 2 percent of it, edge value 0.25

- [ ] **Step 1:** Write failing tests. `base`, cut off at 1, at 0.18 times 2 to the power of -8, -6, -4, -2, 0, 1, 2: `0.046, 0.069, 0.176, 0.422, 0.818, 0.955, 1.0`, each within 0.002. All sliders at both ends keep the order of a gray ramp of 512 steps from 2^-12 to 2^2. Gray stays gray within 1e-4. Saturation -100 gives gray. Each slider moves brightness or color in its direction. The mixer, parametric and point curves act. A bright square on a dark ground, shadows +100: brightness 3 percent of the width away from the edge is within 2 percent of that far from it.
- [ ] **Step 2:** Implement with tables over log2 from -14 to 6, 1,024 steps. Tests pass. Commit.

### Task 4: Color noise

**Files:** Create `crates/culler-develop/src/raw/noise.rs`.

**Interfaces — Consumes:** `SensorBuf` (type only; use a local copy of the struct until Task 1 is merged). **Produces:**
```rust
/// Rows of float camera color, 0 black and 1 full, smoothed. `part` is in pixels of `src`.
pub(crate) fn smooth_color(src: &SensorBuf, reduced: u32, multipliers: [f32; 3], part: Part) -> Vec<[f32; 3]>;
pub(crate) struct Part { pub left: usize, pub top: usize, pub width: usize, pub height: usize }
```

Method: balance, take signed square roots, brightness `y = (r + 2g + b) / 4`. Each `channel - y` is smoothed with a guided filter led by `y` (itself averaged over 3 x 3), radius `max(1, round(12 / reduced))`, edge value 3 times the noise variance. The noise is the median of `|c - mean of 3 x 3 of c| / 0.6745` over every 37th pixel, squared, mean of red and blue. Square back with the sign and undo the balance.

- [ ] **Step 1:** Write failing tests with a fixed-seed noise source: on flat gray with noise of 0.02 the spread of `r - y` and `b - y` falls to a third or less, and `y` stays within 1e-3 of what it was; without noise the picture stays within 1e-3; along a red and gray edge with noise 0.02, colors 2 radii away are within 0.01 of their own side; working in strips gives the same as in one piece, within 1e-5; `part` gives the same as cutting it out of the whole, within 1e-5; pictures smaller than the radius work.
- [ ] **Step 2:** Implement in strips of at most 256 rows, each with `2 * radius + 1` more rows on both sides, so that no plane of the whole picture is held. Extra memory at most 64 MB with 10 threads at 5,824 pixels of width: test the calculation. Tests pass. Commit.

### Task 5: Put together, and check against exports

**Files:** Modify `crates/culler-develop/src/raw.rs`, `src/geometry.rs`; create `tests/raw.rs`, `tests/exports.rs`, `tests/support/compare.rs`, `examples/compare_exports.rs`.

**Interfaces — Consumes:** Tasks 1 to 4. **Produces:**
```rust
/// `None` if the camera has no values. `with_lens`: brighten the corners.
pub fn develop_raw(s: &Sensor, g: &Geometry, p: &Params, max_edge: Option<u32>, with_lens: bool) -> Option<PixelBuf>;
pub fn uses_lens_profile(d: &Develop) -> bool;                       // LensProfileEnable is 1
/// `min_edge` for `DecoderPool::sensor`, so that the crop has `edge` pixels.
pub fn sensor_edge(full: (u32, u32), g: &Geometry, edge: u32) -> u32;
```

- [ ] **Step 1:** Write failing tests on made-up `Sensor`s of flat color, 64 x 64, no lens. Expected Display P3 levels, each within 1.5:

| Camera, camera color | no edits | exposure +1 | shadows +100 | typical |
|---|---|---|---|---|
| Canon, gray 2% | 46 | 72 | 77 | 75 |
| Canon, gray 18% | 170 | 219 | 192 | 216 |
| Canon, `0.05 0.12 0.10` | 112 132 164 | 166 184 215 | 147 167 200 | 163 184 222 |
| Canon, `0.10 0.08 0.03` | 192 115 57 | 249 156 95 | 231 142 79 | 254 156 86 |
| Fujifilm, gray 18% | 137 | 190 | 170 | 189 |
| Fujifilm, `0.05 0.12 0.10` | 76 94 145 | 121 140 199 | 115 134 193 | 122 145 211 |
| Fujifilm, `0.10 0.08 0.03` | 152 86 63 | 211 126 98 | 204 120 93 | 223 129 97 |

  "Gray 18%" is `0.18 / multiplier` per channel, "no edits" passes `Params::default()`, "typical" is exposure 0.7, contrast 6, highlights -70, shadows 50, whites 20, blacks -20, vibrance 15, saturation -3. The multipliers and matrices are those of Task 2. Also: size and content follow `output_size` and `apply_geometry` for all eight orientations and a turned crop (compare a colored checkerboard, difference of centers below 1 pixel); corner brightness follows the *uncropped* photo.
- [ ] **Step 2:** Implement. Extend `geometry.rs` with a version of crop, turn and scale for three float channels rather than copying it. Only the crop with its margin goes through steps 2 to 10. Rows run with rayon; no copy of the whole picture beyond input, framed picture and result.
- [ ] **Step 3:** Write `tests/support/compare.rs`: sRGB and P3 to Lab (D50, Bradford), CIEDE2000 (check it with the 34 published pairs of Sharma, Wu and Dalal, within 0.0001), and `compare(ours, export) -> Score { median, p95, brightness, cast, saturation }`. It scales both to 640 pixels, converts to Lab, averages 15 x 15 pixels, and leaves out the area from 33 to 67 percent of the width in the lowest 14 percent, where exports may be signed. No alignment is needed after that averaging.
- [ ] **Step 4:** Write the ignored test on `CULLER_EXPORTS`. The study has these values for the averaged comparison: mean median / 95% of Canon 1.5 / 5.7 and Fujifilm 1.4 / 3.4; stage 1 has 4.9 / 8.2 and 4.5 / 7.1. Required: per camera, mean median at most **1.9** and mean 95% at most **6.5**; per photo, median at most **3.2** and 95% at most **9.5**, and the median better than stage 1; mean absolute brightness at most 1.5, cast 1.6, saturation 5 percent. If a value fails, find the difference from the study first. Do not retune.
- [ ] **Step 5:** `examples/compare_exports.rs <out folder>` writes export, stage 2 and stage 1 side by side and a table, for the user's review. The names in the table are numbers.
- [ ] **Step 6: Gate for strong crops.** `reduced` 2 gives a CR3 crop of 3,000 sensor pixels only 1,500 of the 2,560 wanted. Compare such crops with stage 1 at the loupe's size. If fine detail is visibly less, build Task 8's full reading here, for crops below 5,120 sensor pixels only, and report its time. Decide by looking, and put the pictures in front of the user.
- [ ] **Step 7:** Report processor time and peak memory of `develop_raw` at 512 and 2,560 pixels (study, unoptimized: about 0.15 s and 1.3 s). Commit.

### Task 5b: Sharpening

**Files:** create `crates/culler-develop/src/raw/sharpen.rs`; modify `crates/culler-develop/src/raw.rs`, `crates/culler-xmp/src/` where develop settings are read (`Sharpness`, `SharpenRadius`, `SharpenDetail`, `SharpenEdgeMasking`), and the list of edits not shown in `crates/culler-app/src/ui/facts.rs`; tests beside them and in `crates/culler-develop/tests/exports.rs`.

Requirements: "Sharpening" in the spec. The user prefers their exports because they are sharper; all 16 sample sidecars say amount 40, radius 1.0, detail 25, masking 0, with luminance noise reduction 0.

- [ ] **Step 1: A measure.** The scores average 15 x 15 pixels and cannot see sharpness. Add one that can: the strength of fine detail, by size of detail (for example 1 to 2, 2 to 4 and 4 to 8 pixels), in edges and in flat areas apart, export against ours, aligned, at 100% and at 2,560 pixels. Report today's, the new and the export's values for all 16 photos.
- [ ] **Step 2: Write failing tests:** amount 0 changes nothing; flat areas keep their level; an edge gets steeper without a line brighter or darker than a set limit; radius and detail act in the right direction; masking 100 leaves flat areas alone; no color fringes, since only brightness is sharpened; strips give the same as the whole.
- [ ] **Step 3: Implement** on brightness, after the tone, in sensor pixels: at `reduced` 2 or a smaller output the radius shrinks with the picture, as if the full picture had been sharpened and then made smaller. Choose the strength for amount 40 from the measure on half of the photos, and check it on the other half.
- [ ] **Step 4: Look** at real-crop-C6, C3 and one Fujifilm crop at 100%, export, new, today, and whole photos at 2,560 pixels. Grain and color noise must not stand out more than in the export. The color scores stay within their limits. Report time and memory. Commit.

### Task 6: Third look: queue and rendering

**Files:** Modify `crates/culler-app/src/jobs.rs`, `src/jobs/{queue,render}.rs`, `src/cache.rs`; tests beside them.

**Interfaces — Consumes:** `DecoderPool::sensor`, `develop_raw`, `sensor_edge`, `uses_lens_profile`. **Produces:**
```rust
pub enum Look { Edited, Original, Developed }        // Developed: from the RAW. Only the library asks for it.
pub(crate) enum Made { Pixels { image: Arc<PixelBuf>, look: Look }, Unseen, Skipped, /* new: */ NotDevelopable }
```

- [ ] **Step 1:** Write failing queue tests. Among visible photos, all quick images come before the first developed one; the focused photo's developed image comes before other photos' quick ones; for the rest of the folder, metadata, then all thumbnails, then developed thumbnails. No more than two developed jobs run at once, and none when it would take the last worker. A developed job for a photo that left the screen is dropped.
- [ ] **Step 2:** Implement. `Order` gets a flag after `Rank`: developed or not (always false for `Rank::Focused`). `TASKS` gets `Image(Grid | Large, Developed)`; steps are grid, large, metadata, full, developed grid, developed large, so that zooming to 100% never waits for the photo's own development. A development under way for another photo gives way to a waiting job of the focused photo at the points where it already checks whether the user has left. `State` counts developing jobs.
- [ ] **Step 3:** Write failing render tests with a stand-in decoder, as in `tests/support`: a job for `Edited` that finds the developed image in the cache returns that, marked `Developed`; a developed `Large` also stores the developed `Grid`, scaled from it, if missing; `Unsupported`, `Corrupt` and unknown cameras give `NotDevelopable`; `Io` and `Crashed` give `Passing`; the key differs between all three looks, and a rating changes none.
- [ ] **Step 4:** Implement. In `cache::key` the develop fields count for every look but `Original`. `RENDERER_VERSION` becomes 2. Tests pass. Commit.

### Task 7: Library and window

**Files:** Modify `crates/culler-app/src/library.rs`, `src/library/apply.rs`, `src/textures.rs`, `src/ui/{details,status}.rs`; test `crates/culler-app/tests/developed.rs`.

**Interfaces — Consumes:** Task 6. **Produces:**
```rust
impl Library {
  // `image(id, size, Look::Edited)` keeps its signature and gives the developed image once there is one.
  pub fn is_developed(&self, id: PhotoId, size: Size) -> bool;
}
```

- [ ] **Step 1:** Write failing tests. An edited RAW shows `Edited` first and `Developed` later, with no `Loading` between them. A JPEG, a RAW without edits, a crop-only RAW and an unknown camera never ask for `Developed`. After `NotDevelopable` the quick image stays, `photo.problem` stays empty, and nothing asks again until the file changes. `Passing` is tried once more, as for other jobs. A changed sidecar keeps the old picture until the new quick one is there, then develops again. After the image has been dropped from memory but is still compressed, the next one shown is the developed one, without the quick one in between. `Original` is unaffected. A photo that Plan 3 has moved keeps its developed image.
- [ ] **Step 2:** Implement: look for `Developed` of this revision; else ask for it and go on as today. The thumbnail filling of a folder asks for developed grid images last. While a full-size image is wanted and missing (also during the 0.3 s of "Keep zoom"), no developed `Large` is asked for, neither of this photo nor of its neighbors. When the `Large` is wanted, ask only for that, since it brings the grid. `NotDevelopable` is remembered until the file changes.
- [ ] **Step 3:** The badge stays "Edited (approx.)" or "Edited (partial)". Details says "Quick preview" or "Developed from RAW" under the list of edits. The status bar counts developed images still to come only while a photo on screen waits for one.
- [ ] **Step 4:** Tests pass, and existing window tests too. Report the time from opening an edited CR3 and RAF in the loupe to the developed picture. Expected: about 1 s and 3 s on an idle machine. Commit.

### Task 8: Full size at 100%

**Files:** Modify `culler-image` (`sensor` with `reduced` 1), `culler-app` (`Image(Full, Developed)`), the loupe's choice of image; tests beside them.

Today the full-size view uses the camera's JPEG with approximate edits, so zooming in would change the colors back.

- [ ] **Step 1:** Measure first. `reduced` 1 through LibRaw: `output_color = 0`, `use_camera_wb = 0`, all `user_mul` 1, `no_auto_scale = 1`, `highlight = 1`, `user_qual` 0 and 3, `cropbox` set to the crop. Study: 2.8 s and 750 MB for CR3, 8.3 s and 1.6 GB for RAF, before developing (about 0.28 s of processor time per megapixel).
- [ ] **Step 2: Gate.** If an idle Mac needs at most 5 s for a CR3 and 12 s for a RAF, and memory stays below 2.5 GB, build it: the loupe shows the enlarged developed picture with the loading mark until the full one is there. If only developing is too slow, propose the graphics chip for this one size. If reading is too slow, keep the enlarged picture and offer the camera's JPEG by key `O`. Report before building either.
- [ ] **Step 3:** Test: zooming never shows stage 1 colors once the developed `Large` was shown; leaving the photo drops the job; one full develop at a time.

### Task 9: Slider strengths from single-slider exports

**Needs:** exports from the user, see below. **Files:** the numbers in `raw/{camera,tone}.rs` and the tests that quote them; no change of formulas without asking.

- [ ] **Step 1:** Score all new exports with `compare_exports` as they are. Report the table per slider before changing anything.
- [ ] **Step 2:** Tune in this order, each on one camera's photo and checked on the other's: offset, curve, overall saturation and correction on the unedited export; then exposure; then shadows, highlights, whites, blacks, contrast, vibrance, saturation, each from its own pair; white balance shift last. If one number does not fit both directions of a slider, use one for each.
- [ ] **Step 3:** The 16 old exports must still pass Task 5, Step 4. Report old and new scores for both sets. Update the expected levels in the tests, raise `RENDERER_VERSION`. Commit.

### Task 10: Real-shoot check, spec, help

- [ ] **Step 1:** On a copy of a folder with a few hundred edited photos: the spec's targets still hold (grid within 1 s, 60 frames per second while developing, loupe within 100 ms, memory below 4 GB, counting helpers). Report how long until all edited photos are developed.
- [ ] **Step 2:** The user compares at least ten photos with their exports, and notes any that they would have chosen differently.
- [ ] **Step 3:** Update the spec with the departures above that the user accepted, and the help text: which cameras are developed from RAW, what is not shown. Commit.

## What the user should export for Task 9

From Lightroom Classic, JPEG, sRGB, 2,500 pixels, no signature, each with its `.xmp`: one Canon and one Fujifilm photo with skin, a gray or white object and strong colors, each in these versions, made from a reset photo: no edits; exposure -1.5 and +1.5; highlights -100, +50; shadows +100, -50; whites -50, +50; blacks -50, +50; contrast -50, +50; vibrance +50; saturation -30, +30; temperature 4000 and 7500. That is 18 versions each. Also three photos with other lenses, one with a blown-out area, and one taken in warm indoor light.
