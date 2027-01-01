use culler_image::{FocusArea, Frame as Part, PixelBuf};
use culler_xmp::Crop;
use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use rayon::prelude::*;

/// How a stored image is framed. The crop applies first, then the orientation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geometry {
    /// EXIF orientation. Values outside 1 to 8 mean upright.
    pub orientation: u8,
    pub crop: Option<Crop>,
}

/// A picture whose channels are 8 bits or floats.
#[derive(Clone, Copy)]
pub(crate) struct View<'a, T> {
    pub width: u32,
    pub height: u32,
    pub pixels: &'a [[T; 3]],
}

pub(crate) trait Channel: bytemuck::Pod + Default + Send + Sync + Into<f32> {
    const PIXEL: PixelType;
    fn nearest(value: f32) -> Self;
}

impl Channel for u8 {
    const PIXEL: PixelType = PixelType::U8x3;
    fn nearest(value: f32) -> u8 {
        value.round() as u8
    }
}

impl Channel for f32 {
    const PIXEL: PixelType = PixelType::F32x3;
    fn nearest(value: f32) -> f32 {
        value
    }
}

/// The part of the source to show, in source pixels: a rectangle that starts
/// at `left`, `top` and is turned clockwise around that corner.
pub(crate) struct Frame {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    sin: f64,
    cos: f64,
}

impl Frame {
    pub(crate) fn new((width, height): (u32, u32), crop: Option<&Crop>) -> Frame {
        let (w, h) = (f64::from(width), f64::from(height));
        crop.and_then(|c| Frame::cropped(w, h, c)).unwrap_or(Frame {
            left: 0.0,
            top: 0.0,
            width: w,
            height: h,
            sin: 0.0,
            cos: 1.0,
        })
    }

    /// `None` if the crop has no area.
    fn cropped(w: f64, h: f64, crop: &Crop) -> Option<Frame> {
        let edge = |fraction: f32, size: f64| f64::from(fraction).clamp(0.0, 1.0) * size;
        let (left, right) = (edge(crop.left, w), edge(crop.right, w));
        let (top, bottom) = (edge(crop.top, h), edge(crop.bottom, h));
        let (sin, cos) = f64::from(crop.angle).to_radians().sin_cos();
        // The two stored corners are opposite corners of the turned rectangle.
        let (dx, dy) = (right - left, bottom - top);
        let frame = Frame {
            left,
            top,
            width: dx * cos + dy * sin,
            height: dy * cos - dx * sin,
            sin,
            cos,
        };
        // Not a `<=` test, so that NaN is refused too.
        let has_area = dx > 0.0 && dy > 0.0 && frame.width > 0.0 && frame.height > 0.0;
        has_area.then_some(frame)
    }

    /// Straight, and on the edges of pixels.
    pub(crate) fn whole_pixels(left: u32, top: u32, (width, height): (u32, u32)) -> Frame {
        Frame {
            left: f64::from(left),
            top: f64::from(top),
            width: f64::from(width),
            height: f64::from(height),
            sin: 0.0,
            cos: 1.0,
        }
    }

    pub(crate) fn left(&self) -> f64 {
        self.left
    }

    pub(crate) fn top(&self) -> f64 {
        self.top
    }

    /// What a `part` shows of the frame when that is a picture of this size.
    pub(crate) fn part(&self, size: (u32, u32), part: Part) -> Frame {
        let (across, down) = self.steps(size);
        let (u, v) = (f64::from(part.left), f64::from(part.top));
        let (left, top) = self.point(u / f64::from(size.0), v / f64::from(size.1));
        Frame {
            left,
            top,
            width: f64::from(part.width) * across,
            height: f64::from(part.height) * down,
            ..*self
        }
    }

    /// The pixels of a `part` of the frame, when that is a picture of about its
    /// own `size`. `src` starts at `corner` of the photo. Positions are worked out
    /// in the photo, so that they are the same in every part.
    pub(crate) fn turned<T: Channel>(
        &self,
        src: View<T>,
        corner: (u32, u32),
        size: (u32, u32),
        part: Part,
    ) -> Vec<[T; 3]> {
        let (step_x, step_y) = self.steps(size);
        let mut out = vec![[T::default(); 3]; part.width as usize * part.height as usize];
        let rows = out.par_chunks_exact_mut(part.width as usize);
        rows.zip(part.top..part.top + part.height)
            .for_each(|(row, y)| {
                let v = (f64::from(y) + 0.5) * step_y;
                for (pixel, x) in row.iter_mut().zip(part.left..) {
                    let u = (f64::from(x) + 0.5) * step_x;
                    let sx = self.left + u * self.cos - v * self.sin - 0.5;
                    let sy = self.top + u * self.sin + v * self.cos - 0.5;
                    *pixel = interpolate(src, sx - f64::from(corner.0), sy - f64::from(corner.1));
                }
            });
        out
    }

    pub(crate) fn is_turned(&self) -> bool {
        self.sin != 0.0
    }

    /// Pixels of the picture per pixel of the result.
    pub(crate) fn steps(&self, (width, height): (u32, u32)) -> (f64, f64) {
        (
            self.width / f64::from(width),
            self.height / f64::from(height),
        )
    }

    pub(crate) fn long_edge(&self) -> f64 {
        self.width.max(self.height)
    }

    /// The same frame on a picture that is `by` times smaller.
    pub(crate) fn reduced(&self, by: u32) -> Frame {
        let by = f64::from(by);
        Frame {
            left: self.left / by,
            top: self.top / by,
            width: self.width / by,
            height: self.height / by,
            ..*self
        }
    }

    /// Seen from a part of the picture that starts at `left`, `top`.
    pub(crate) fn moved(&self, left: u32, top: u32) -> Frame {
        Frame {
            left: self.left - f64::from(left),
            top: self.top - f64::from(top),
            ..*self
        }
    }

    /// Cut off at the edges of a picture, unless the frame is turned.
    pub(crate) fn inside(&self, (width, height): (u32, u32)) -> Frame {
        if self.is_turned() {
            return Frame { ..*self };
        }
        let left = self.left.min(f64::from(width) - 1.0);
        let top = self.top.min(f64::from(height) - 1.0);
        Frame {
            left,
            top,
            width: self.width.min(f64::from(width) - left),
            height: self.height.min(f64::from(height) - top),
            ..*self
        }
    }

    /// Where a point of the frame is in the picture. `u` and `v` are fractions
    /// of the frame.
    pub(crate) fn point(&self, u: f64, v: f64) -> (f64, f64) {
        let (u, v) = (u * self.width, v * self.height);
        (
            self.left + u * self.cos - v * self.sin,
            self.top + u * self.sin + v * self.cos,
        )
    }

    /// The size in pixels, reduced to fit `max_edge`.
    pub(crate) fn size(&self, max_edge: Option<u32>) -> (u32, u32) {
        let long = self.width.max(self.height);
        let scale = max_edge.map_or(1.0, |max| (f64::from(max) / long).min(1.0));
        let pixels = |length: f64| ((length * scale).round() as u32).max(1);
        (pixels(self.width), pixels(self.height))
    }
}

pub(crate) fn swaps_axes(orientation: u8) -> bool {
    (5..=8).contains(&orientation)
}

/// The size of a `src` sized image once cropped and turned upright.
pub fn output_size(src: (u32, u32), g: &Geometry) -> (u32, u32) {
    if src.0 == 0 || src.1 == 0 {
        return (0, 0);
    }
    let (width, height) = Frame::new(src, g.crop.as_ref()).size(None);
    if swaps_axes(g.orientation) {
        (height, width)
    } else {
        (width, height)
    }
}

/// Where a point of the stored image is once cropped and turned upright. Both
/// points are fractions of their image, from its left and top. `src` is the
/// size of the stored image, at any scale. `None` if the point is outside the
/// crop.
pub fn map_point(src: (u32, u32), g: &Geometry, (x, y): (f32, f32)) -> Option<(f32, f32)> {
    if src.0 == 0 || src.1 == 0 {
        return None;
    }
    let frame = Frame::new(src, g.crop.as_ref());
    let dx = f64::from(x) * f64::from(src.0) - frame.left;
    let dy = f64::from(y) * f64::from(src.1) - frame.top;
    let across = (dx * frame.cos + dy * frame.sin) / frame.width;
    let down = (dy * frame.cos - dx * frame.sin) / frame.height;
    // Allows for rounding at the very edge.
    let inside = |v: f64| (-1e-6..=1.0 + 1e-6).contains(&v);
    if !inside(across) || !inside(down) {
        return None;
    }
    let (across, down) = (across.clamp(0.0, 1.0) as f32, down.clamp(0.0, 1.0) as f32);
    Some(match g.orientation {
        2 => (1.0 - across, down),
        3 => (1.0 - across, 1.0 - down),
        4 => (across, 1.0 - down),
        5 => (down, across),
        6 => (1.0 - down, across),
        7 => (1.0 - down, 1.0 - across),
        8 => (down, 1.0 - across),
        _ => (across, down),
    })
}

/// Like [`map_point`], for an area where the camera focused: `None` if its
/// center is outside the crop. The result stays upright even if the crop is
/// at an angle, and can reach past the edge of the image.
pub fn map_area(src: (u32, u32), g: &Geometry, area: &FocusArea) -> Option<FocusArea> {
    let (x, y) = map_point(src, g, (area.x, area.y))?;
    let frame = Frame::new(src, g.crop.as_ref());
    let width = (f64::from(area.width) * f64::from(src.0) / frame.width) as f32;
    let height = (f64::from(area.height) * f64::from(src.1) / frame.height) as f32;
    let (width, height) = if swaps_axes(g.orientation) {
        (height, width)
    } else {
        (width, height)
    };
    Some(FocusArea {
        x,
        y,
        width,
        height,
    })
}

/// Crops and turns an image. `max_edge` limits the longer side of the result,
/// which is never enlarged.
pub fn apply_geometry(src: &PixelBuf, g: &Geometry, max_edge: Option<u32>) -> PixelBuf {
    if src.width == 0 || src.height == 0 {
        return PixelBuf::default();
    }
    let frame = Frame::new((src.width, src.height), g.crop.as_ref());
    let size = frame.size(max_edge);
    let view = View {
        width: src.width,
        height: src.height,
        pixels: src.rgb.as_chunks().0,
    };
    let cropped = PixelBuf {
        width: size.0,
        height: size.1,
        rgb: crop_and_scale(view, &frame, size).into_flattened(),
    };
    orient(cropped, g.orientation)
}

/// The same, without a copy of the pixels where they stay as they are.
pub fn into_geometry(src: PixelBuf, g: &Geometry, max_edge: Option<u32>) -> PixelBuf {
    let frame = Frame::new((src.width, src.height), g.crop.as_ref());
    if g.crop.is_none() && frame.size(max_edge) == (src.width, src.height) {
        return orient(src, g.orientation);
    }
    apply_geometry(&src, g, max_edge)
}

/// Cuts out the frame, turns it straight and scales it to `size`.
pub(crate) fn crop_and_scale<T: Channel>(
    src: View<T>,
    frame: &Frame,
    size: (u32, u32),
) -> Vec<[T; 3]> {
    if frame.is_turned() {
        turned_crop(src, frame, size)
    } else {
        straight_crop(src, frame, size)
    }
}

fn straight_crop<T: Channel>(
    src: View<T>,
    frame: &Frame,
    (width, height): (u32, u32),
) -> Vec<[T; 3]> {
    if (f64::from(width), f64::from(height)) != (frame.width.round(), frame.height.round()) {
        let area = (frame.left, frame.top, frame.width, frame.height);
        return resize(src, area, (width, height));
    }
    if (width, height) == (src.width, src.height) {
        return src.pixels.to_vec();
    }
    // Same scale: copy whole pixels, which keeps them exact.
    let left = (frame.left.round() as u32).min(src.width - width) as usize;
    let top = (frame.top.round() as u32).min(src.height - height) as usize;
    let (width, from) = (width as usize, src.width as usize);
    let mut out = vec![[T::default(); 3]; width * height as usize];
    out.par_chunks_exact_mut(width)
        .zip(src.pixels.par_chunks_exact(from).skip(top))
        .for_each(|(out, row)| out.copy_from_slice(&row[left..left + width]));
    out
}

fn turned_crop<T: Channel>(
    src: View<T>,
    frame: &Frame,
    (width, height): (u32, u32),
) -> Vec<[T; 3]> {
    // Source pixels per output pixel.
    let (step_x, step_y) = (
        frame.width / f64::from(width),
        frame.height / f64::from(height),
    );
    // Shrink the area around the crop first, with proper averaging, so that
    // turning it is a plain interpolation. The steps only differ for crops so
    // thin that their size rounds up to a pixel.
    let (shrink_x, shrink_y) = (step_x.max(1.0), step_y.max(1.0));
    let (across_x, across_y) = (frame.width * frame.cos, frame.width * frame.sin);
    let (down_x, down_y) = (-frame.height * frame.sin, frame.height * frame.cos);
    let span = |start: f64, a: f64, b: f64, shrink: f64, limit: u32| {
        let margin = 3.0 * shrink;
        let low = start + a.min(0.0) + b.min(0.0) - margin;
        let high = start + a.max(0.0) + b.max(0.0) + margin;
        let limit = f64::from(limit);
        // The crop starts inside the image, so at least one pixel remains.
        (low.floor().max(0.0), high.ceil().min(limit))
    };
    let (x0, x1) = span(frame.left, across_x, down_x, shrink_x, src.width);
    let (y0, y1) = span(frame.top, across_y, down_y, shrink_y, src.height);
    let shrunk;
    let (area, x0, y0, scale_x, scale_y) = if shrink_x > 1.0 || shrink_y > 1.0 {
        let pixels = |length: f64, shrink: f64| ((length / shrink).round() as u32).max(1);
        let size = (pixels(x1 - x0, shrink_x), pixels(y1 - y0, shrink_y));
        shrunk = resize(src, (x0, y0, x1 - x0, y1 - y0), size);
        let shrunk = View {
            width: size.0,
            height: size.1,
            pixels: &shrunk,
        };
        let scale_x = f64::from(size.0) / (x1 - x0);
        let scale_y = f64::from(size.1) / (y1 - y0);
        (shrunk, x0, y0, scale_x, scale_y)
    } else {
        (src, 0.0, 0.0, 1.0, 1.0)
    };

    let mut out = vec![[T::default(); 3]; width as usize * height as usize];
    out.par_chunks_exact_mut(width as usize)
        .enumerate()
        .for_each(|(y, row)| {
            let v = (y as f64 + 0.5) * step_y;
            for (x, pixel) in row.iter_mut().enumerate() {
                let u = (x as f64 + 0.5) * step_x;
                let sx = frame.left + u * frame.cos - v * frame.sin;
                let sy = frame.top + u * frame.sin + v * frame.cos;
                let (sx, sy) = ((sx - x0) * scale_x - 0.5, (sy - y0) * scale_y - 0.5);
                *pixel = interpolate(area, sx, sy);
            }
        });
    out
}

/// The color at a position between pixel centres. Beyond the edge, the edge
/// pixels continue.
fn interpolate<T: Channel>(src: View<T>, x: f64, y: f64) -> [T; 3] {
    let (column, row) = (x.floor(), y.floor());
    let weights_x = catmull_rom((x - column) as f32);
    let weights_y = catmull_rom((y - row) as f32);
    let clamp = |i: i64, size: u32| i.clamp(0, i64::from(size) - 1) as usize;
    let columns = [-1, 0, 1, 2].map(|i| clamp(column as i64 + i, src.width));
    let mut sum = [0.0; 3];
    for (i, weight_y) in (-1..).zip(weights_y) {
        let start = clamp(row as i64 + i, src.height) * src.width as usize;
        for (column, weight_x) in columns.iter().zip(weights_x) {
            let pixel = src.pixels[start + column];
            for (sum, value) in sum.iter_mut().zip(pixel) {
                *sum += value.into() * weight_x * weight_y;
            }
        }
    }
    sum.map(T::nearest)
}

/// Weights of the four samples around a position `t` past the second one.
fn catmull_rom(t: f32) -> [f32; 4] {
    let (t2, t3) = (t * t, t * t * t);
    [
        (-t3 + 2.0 * t2 - t) / 2.0,
        (3.0 * t3 - 5.0 * t2 + 2.0) / 2.0,
        (-3.0 * t3 + 4.0 * t2 + t) / 2.0,
        (t3 - t2) / 2.0,
    ]
}

/// Scales the `left, top, width, height` area of an image to `size`.
///
/// Values are averaged as they are: sRGB encoded ones in 8 bits, linear light in
/// sensor data. Linear light is more exact where fine light and dark detail
/// alternates, but for 8 bits that would be slower and is hard to see.
fn resize<T: Channel>(
    src: View<T>,
    area: (f64, f64, f64, f64),
    (width, height): (u32, u32),
) -> Vec<[T; 3]> {
    let view = ImageRef::new(
        src.width,
        src.height,
        bytemuck::cast_slice(src.pixels),
        T::PIXEL,
    )
    .expect("a picture holds width x height pixels");
    let mut pixels = vec![[T::default(); 3]; width as usize * height as usize];
    let bytes = bytemuck::cast_slice_mut(&mut pixels);
    let mut out = Image::from_slice_u8(width, height, bytes, T::PIXEL)
        .expect("there is room for width x height pixels");
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(FilterType::CatmullRom))
        .crop(area.0, area.1, area.2, area.3);
    Resizer::new()
        .resize(&view, &mut out, &options)
        .expect("the area lies inside the image");
    pixels
}

/// Turns or mirrors stored pixels as the EXIF orientation asks.
pub(crate) fn orient(src: PixelBuf, orientation: u8) -> PixelBuf {
    if !(2..=8).contains(&orientation) {
        return src;
    }
    let (w, h) = (src.width as usize, src.height as usize);
    let (width, height) = if swaps_axes(orientation) {
        (h, w)
    } else {
        (w, h)
    };
    let pixels = src.rgb.as_chunks::<3>().0;
    let mut rgb = vec![0; src.rgb.len()];
    rgb.par_chunks_exact_mut(width * 3)
        .enumerate()
        .for_each(|(y, row)| {
            for (x, pixel) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                let (sx, sy) = match orientation {
                    2 => (w - 1 - x, y),
                    3 => (w - 1 - x, h - 1 - y),
                    4 => (x, h - 1 - y),
                    5 => (y, x),
                    6 => (y, h - 1 - x),
                    7 => (w - 1 - y, h - 1 - x),
                    _ => (w - 1 - y, x),
                };
                *pixel = pixels[sy * w + sx];
            }
        });
    PixelBuf {
        width: width as u32,
        height: height as u32,
        rgb,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(orientation: u8) -> Geometry {
        Geometry {
            orientation,
            crop: None,
        }
    }

    fn crop(left: f32, top: f32, right: f32, bottom: f32, angle: f32) -> Geometry {
        Geometry {
            orientation: 1,
            crop: Some(Crop {
                left,
                top,
                right,
                bottom,
                angle,
            }),
        }
    }

    /// An image whose pixels are given by a function of the pixel position.
    fn image(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> PixelBuf {
        let rgb = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .flat_map(|(x, y)| pixel(x, y))
            .collect();
        PixelBuf { width, height, rgb }
    }

    fn at(image: &PixelBuf, x: u32, y: u32) -> [u8; 3] {
        let i = (y * image.width + x) as usize * 3;
        image.rgb[i..i + 3].try_into().unwrap()
    }

    fn reds(image: &PixelBuf) -> Vec<u8> {
        image.rgb.chunks(3).map(|p| p[0]).collect()
    }

    #[test]
    fn an_image_given_away_comes_out_the_same() {
        let source = image(40, 30, |x, y| [x as u8 * 5, y as u8 * 7, 90]);
        let mut all: Vec<_> = (0..=9).map(plain).collect();
        all.push(crop(0.0, 0.0, 1.0, 1.0, 0.0));
        all.push(crop(0.2, 0.1, 0.8, 0.9, 3.0));
        for geometry in all {
            for edge in [None, Some(100), Some(40), Some(17)] {
                let expected = apply_geometry(&source, &geometry, edge);
                let found = into_geometry(source.clone(), &geometry, edge);
                assert_eq!(found, expected, "{geometry:?} {edge:?}");
            }
        }
        let nothing = into_geometry(PixelBuf::default(), &plain(6), Some(9));
        assert_eq!(nothing, PixelBuf::default());
    }

    /// The crop of a rectangle turned by `angle` around `centre`, from the
    /// definition: its first and third corners, as fractions of the image.
    fn crop_of(src: (u32, u32), centre: (f64, f64), size: (f64, f64), angle: f64) -> Geometry {
        let (sin, cos) = angle.to_radians().sin_cos();
        let (hw, hh) = (size.0 / 2.0, size.1 / 2.0);
        let (dx, dy) = (hw * cos - hh * sin, hw * sin + hh * cos);
        let (w, h) = (f64::from(src.0), f64::from(src.1));
        crop(
            ((centre.0 - dx) / w) as f32,
            ((centre.1 - dy) / h) as f32,
            ((centre.0 + dx) / w) as f32,
            ((centre.1 + dy) / h) as f32,
            angle as f32,
        )
    }

    #[test]
    fn all_orientations() {
        // 1 2
        // 3 4
        // 5 6
        let src = image(2, 3, |x, y| [(y * 2 + x + 1) as u8; 3]);
        let expected: [(u8, u32, u32, [u8; 6]); 8] = [
            (1, 2, 3, [1, 2, 3, 4, 5, 6]),
            (2, 2, 3, [2, 1, 4, 3, 6, 5]),
            (3, 2, 3, [6, 5, 4, 3, 2, 1]),
            (4, 2, 3, [5, 6, 3, 4, 1, 2]),
            (5, 3, 2, [1, 3, 5, 2, 4, 6]),
            (6, 3, 2, [5, 3, 1, 6, 4, 2]),
            (7, 3, 2, [6, 4, 2, 5, 3, 1]),
            (8, 3, 2, [2, 4, 6, 1, 3, 5]),
        ];
        for (orientation, width, height, pixels) in expected {
            let g = plain(orientation);
            let out = apply_geometry(&src, &g, None);
            assert_eq!((out.width, out.height), (width, height), "{orientation}");
            assert_eq!(reds(&out), pixels, "{orientation}");
            assert_eq!(output_size((2, 3), &g), (width, height), "{orientation}");
        }
    }

    #[test]
    fn unknown_orientation_is_upright() {
        let src = image(2, 3, |x, y| [(y * 2 + x) as u8; 3]);
        for orientation in [0, 9] {
            assert_eq!(apply_geometry(&src, &plain(orientation), None), src);
        }
    }

    #[test]
    fn crop_is_taken_before_orientation() {
        let src = image(4, 2, |x, y| [(y * 4 + x) as u8; 3]);
        // The left half, turned a quarter turn counterclockwise.
        let g = Geometry {
            orientation: 8,
            ..crop(0.0, 0.0, 0.5, 1.0, 0.0)
        };
        let out = apply_geometry(&src, &g, None);
        assert_eq!((out.width, out.height), (2, 2));
        assert_eq!(reds(&out), [1, 5, 0, 4]);

        let g = Geometry {
            orientation: 8,
            ..crop(0.0, 0.0, 1.0, 0.5, 0.0)
        };
        assert_eq!(output_size((400, 200), &g), (100, 400));
    }

    #[test]
    fn angled_crop_keeps_its_ratio() {
        for angle in [3.32, -3.85] {
            let g = crop_of((6000, 4000), (3000.0, 1900.0), (4000.0, 2500.0), angle);
            let (w, h) = output_size((6000, 4000), &g);
            let ratio = f64::from(w) / f64::from(h);
            assert!((ratio - 1.6).abs() < 0.003, "{angle}: {w}x{h}");
        }
    }

    /// Draws a rectangle turned by the angle, each quarter in its own color,
    /// and expects the crop to return exactly that rectangle, upright.
    #[test]
    fn angled_crop_returns_the_rectangle_upright() {
        const QUARTERS: [[u8; 3]; 4] =
            [[220, 30, 30], [30, 220, 30], [30, 30, 220], [220, 220, 30]];
        let (centre, size) = ((290.0, 210.0), (320.0, 200.0));
        for angle in [3.32_f64, -3.85, 20.0] {
            let (sin, cos) = angle.to_radians().sin_cos();
            let src = image(600, 400, |x, y| {
                let (dx, dy) = (f64::from(x) + 0.5 - centre.0, f64::from(y) + 0.5 - centre.1);
                let (u, v) = (dx * cos + dy * sin, -dx * sin + dy * cos);
                if u.abs() > size.0 / 2.0 || v.abs() > size.1 / 2.0 {
                    return [128; 3];
                }
                QUARTERS[usize::from(u > 0.0) + 2 * usize::from(v > 0.0)]
            });
            let upright = crop_of((600, 400), centre, size, angle);
            for (max_edge, orientation) in [
                (None, 1),
                (Some(160), 1),
                (None, 6),
                (Some(160), 6),
                (None, 8),
                (Some(160), 8),
            ] {
                let g = Geometry {
                    orientation,
                    ..upright
                };
                let out = apply_geometry(&src, &g, max_edge);
                let scale = if max_edge.is_some() { 2 } else { 1 };
                let (width, height) = (320 / scale, 200 / scale);
                let expected = if orientation == 1 {
                    (width, height)
                } else {
                    (height, width)
                };
                assert_eq!((out.width, out.height), expected);
                for y in 0..out.height {
                    for x in 0..out.width {
                        let (cx, cy) = (out.width / 2, out.height / 2);
                        // Blending is expected within 3 pixels of an edge.
                        let near =
                            |v: u32, mid: u32| v < 3 || v + 3 >= mid * 2 || v.abs_diff(mid) < 3;
                        if near(x, cx) || near(y, cy) {
                            continue;
                        }
                        // Which half of the drawn rectangle this shows.
                        let (right, lower) = match orientation {
                            6 => (y > cy, x < cx),
                            8 => (y < cy, x > cx),
                            _ => (x > cx, y > cy),
                        };
                        let want = QUARTERS[usize::from(right) + 2 * usize::from(lower)];
                        let got = at(&out, x, y);
                        assert!(
                            got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 3),
                            "{angle} {max_edge:?} {orientation} at {x},{y}: {got:?}, not {want:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn angled_crop_samples_positions_precisely() {
        // Brightness is the x position, so an offset or scale error shows up
        // directly in the levels.
        let src = image(250, 200, |x, _| [x as u8; 3]);
        let angle = 5.0_f64;
        let (sin, cos) = angle.to_radians().sin_cos();
        let g = crop_of((250, 200), (125.0, 100.0), (160.0, 100.0), angle);
        for (max_edge, step) in [(None, 1.0), (Some(80), 2.0)] {
            let out = apply_geometry(&src, &g, max_edge);
            for (x, y) in [(10, 10), (60, 15), (15, 40), (40, 25)] {
                let u = (f64::from(x) + 0.5) * step - 80.0;
                let v = (f64::from(y) + 0.5) * step - 50.0;
                let want = 125.0 + u * cos - v * sin - 0.5;
                let got = f64::from(at(&out, x, y)[0]);
                assert!((got - want).abs() <= 1.0, "{x},{y}: {got}, not {want}");
            }
        }
    }

    /// A crop reduced to a line is shrunk far more along it than across it.
    #[test]
    fn thin_angled_crop_averages_its_detail() {
        let src = image(1000, 60, |x, _| [if x / 5 % 2 == 0 { 0 } else { 255 }; 3]);
        let g = crop_of((1000, 60), (500.0, 30.0), (900.0, 4.0), 2.0);
        let out = apply_geometry(&src, &g, Some(50));
        assert_eq!((out.width, out.height), (50, 1));
        let levels = reds(&out);
        assert!(levels.iter().all(|v| v.abs_diff(128) < 45), "{levels:?}");
    }

    #[test]
    fn crop_outside_the_image_is_clamped() {
        let src = image(10, 8, |x, y| [(y * 10 + x) as u8; 3]);
        let out = apply_geometry(&src, &crop(-0.01, -0.02, 1.01, 1.0001, 0.0), None);
        assert_eq!(out, src);
        // An angled one has nothing to show beyond the edge, but must not fail.
        let g = crop(-0.01, -0.02, 1.01, 1.02, 4.0);
        let out = apply_geometry(&src, &g, None);
        assert_eq!((out.width, out.height), output_size((10, 8), &g));
    }

    #[test]
    fn unusable_crop_is_ignored() {
        let src = image(10, 8, |x, y| [(y * 10 + x) as u8; 3]);
        for g in [
            crop(0.5, 0.2, 0.5, 0.8, 0.0),
            crop(0.2, 0.5, 0.8, 0.5, 0.0),
            crop(0.8, 0.2, 0.2, 0.8, 0.0),
            crop(1.2, 0.0, 1.5, 1.0, 0.0),
            crop(0.1, 0.1, 0.9, 0.9, 90.0),
            crop(f32::NAN, 0.1, 0.9, 0.9, 0.0),
        ] {
            assert_eq!(output_size((10, 8), &g), (10, 8), "{g:?}");
            assert_eq!(apply_geometry(&src, &g, None), src, "{g:?}");
        }
    }

    #[test]
    fn crop_applies_equally_to_a_small_preview() {
        let pattern = |width, height| {
            image(width, height, |x, y| {
                [(x * 240 / width) as u8, (y * 240 / height) as u8, 90]
            })
        };
        for angle in [0.0, -1.41] {
            let g = crop(0.2, 0.1, 0.9, 0.8, angle);
            let from_large = apply_geometry(&pattern(1800, 1200), &g, Some(200));
            let from_small = apply_geometry(&pattern(600, 400), &g, Some(200));
            assert_eq!(from_large.width, from_small.width);
            assert_eq!(from_large.height, from_small.height);
            let worst = from_large
                .rgb
                .iter()
                .zip(&from_small.rgb)
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            assert!(worst <= Some(3), "{angle}: {worst:?}");
        }
    }

    #[test]
    fn max_edge_shrinks_but_never_enlarges() {
        let src = image(300, 200, |x, y| [x as u8, y as u8, 0]);
        for g in [plain(1), plain(6)] {
            let out = apply_geometry(&src, &g, Some(150));
            assert_eq!(out.width.max(out.height), 150);
            assert_eq!(out.width.min(out.height), 100);
            let full = apply_geometry(&src, &g, None);
            assert_eq!(apply_geometry(&src, &g, Some(300)), full);
            assert_eq!(apply_geometry(&src, &g, Some(4000)), full);
        }
        let angled = crop(0.1, 0.1, 0.9, 0.9, 2.0);
        assert_eq!(
            apply_geometry(&src, &angled, Some(4000)),
            apply_geometry(&src, &angled, None)
        );
        // The crop is what must fit, not the image around it.
        let half = crop(0.0, 0.0, 0.5, 0.5, 0.0);
        assert_eq!(apply_geometry(&src, &half, Some(150)).width, 150);
        // Even an extreme shape keeps at least one pixel.
        let line = image(300, 1, |x, _| [x as u8; 3]);
        let out = apply_geometry(&line, &plain(1), Some(10));
        assert_eq!((out.width, out.height), (10, 1));
    }

    #[test]
    fn empty_image_stays_empty() {
        let out = apply_geometry(
            &PixelBuf::default(),
            &crop(0.1, 0.1, 0.9, 0.9, 2.0),
            Some(9),
        );
        assert_eq!(out, PixelBuf::default());
    }

    /// Draws a spot and expects it where the point is said to be shown.
    #[test]
    fn a_point_is_where_the_image_shows_it() {
        let size = (240, 160);
        for (x, y) in [(90, 70), (150, 100)] {
            let src = image(size.0, size.1, |px, py| {
                [if px.abs_diff(x) <= 2 && py.abs_diff(y) <= 2 {
                    255
                } else {
                    0
                }; 3]
            });
            let point = (
                (x as f32 + 0.5) / size.0 as f32,
                (y as f32 + 0.5) / size.1 as f32,
            );
            for orientation in 1..=8 {
                for framed in [
                    plain(1),
                    crop(0.2, 0.3, 0.8, 0.9, 0.0),
                    crop_of(size, (120.0, 85.0), (150.0, 90.0), 12.0),
                    crop_of(size, (120.0, 85.0), (150.0, 90.0), -7.0),
                ] {
                    let g = Geometry {
                        orientation,
                        ..framed
                    };
                    let out = apply_geometry(&src, &g, None);
                    let (mut sum, mut at_x, mut at_y) = (0.0, 0.0, 0.0);
                    for py in 0..out.height {
                        for px in 0..out.width {
                            let level = f64::from(at(&out, px, py)[0]);
                            sum += level;
                            at_x += level * (f64::from(px) + 0.5);
                            at_y += level * (f64::from(py) + 0.5);
                        }
                    }
                    let (shown_x, shown_y) = map_point(size, &g, point).unwrap();
                    let off_x = at_x / sum - f64::from(shown_x) * f64::from(out.width);
                    let off_y = at_y / sum - f64::from(shown_y) * f64::from(out.height);
                    assert!(
                        off_x.abs() < 0.6 && off_y.abs() < 0.6,
                        "{g:?} {x},{y}: off by {off_x}, {off_y}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_point_that_was_cropped_away_is_none() {
        let size = (300, 200);
        for orientation in [1, 6, 8] {
            let g = Geometry {
                orientation,
                ..crop(0.5, 0.25, 1.0, 0.75, 0.0)
            };
            assert!(map_point(size, &g, (0.51, 0.26)).is_some());
            assert!(map_point(size, &g, (0.5, 0.25)).is_some(), "on the corner");
            for outside in [(0.49, 0.5), (0.7, 0.24), (0.7, 0.76), (1.1, 0.5)] {
                assert_eq!(map_point(size, &g, outside), None, "{outside:?}");
            }
        }
        // Inside the upright rectangle around the turned one, but not in it.
        let g = crop_of(size, (150.0, 100.0), (200.0, 100.0), 20.0);
        assert!(map_point(size, &g, (0.5, 0.5)).is_some());
        assert!(map_point(size, &g, (0.25, 0.3)).is_some());
        assert_eq!(map_point(size, &g, (0.79, 0.3)), None);
        assert_eq!(map_point(size, &g, (f32::NAN, 0.5)), None);
        assert_eq!(map_point((0, 0), &plain(1), (0.5, 0.5)), None);
    }

    #[test]
    fn an_area_is_scaled_to_the_crop_and_turned() {
        let area = FocusArea {
            x: 0.5,
            y: 0.5,
            width: 0.1,
            height: 0.2,
        };
        let halved = crop(0.25, 0.0, 0.75, 1.0, 0.0);
        let shown = map_area((300, 200), &halved, &area).unwrap();
        assert_eq!((shown.x, shown.y), (0.5, 0.5));
        assert!((shown.width - 0.2).abs() < 1e-6 && (shown.height - 0.2).abs() < 1e-6);
        let turned = Geometry {
            orientation: 6,
            crop: None,
        };
        let shown = map_area((300, 200), &turned, &area).unwrap();
        assert_eq!((shown.width, shown.height), (0.2, 0.1));
        let away = FocusArea { x: 0.1, ..area };
        assert_eq!(map_area((300, 200), &halved, &away), None);
    }
}
