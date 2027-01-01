//! Folders of made-up photos, and a stand-in for the window.
#![allow(dead_code, unused_imports)]

mod access;
pub mod exif;
pub mod sharp;

pub use std::collections::HashMap;
pub use std::fs;
pub use std::path::{Path, PathBuf};
pub use std::sync::Arc;
pub use std::time::{Duration, Instant};

pub use crossbeam_channel::{Receiver, unbounded};
pub use culler_app::files::TrashCan;
pub use culler_app::library::{ImageState, Library, LibraryConfig, Look, Size};
pub use culler_core::{Photo, PhotoId};
pub use culler_image::PixelBuf;
pub use culler_xmp::{Change, Label, Rating, parse};
pub use image::codecs::jpeg::JpegEncoder;
pub use image::{ExtendedColorType, ImageEncoder, Rgb, RgbImage};
pub use tempfile::TempDir;

/// Far longer than anything here takes, so that a busy machine is no failure.
pub const LIMIT: Duration = Duration::from_secs(60);
pub const DECODER: &str = env!("CARGO_BIN_EXE_culler-decoder");
pub use access::{date_now, die, has_died, set_access, try_set_access};

/// The path as a text of JSON, with its quotes: Windows writes paths with a
/// sign that JSON does not take as it is.
pub fn in_json(path: &Path) -> String {
    serde_json::to_string(&path.display().to_string()).unwrap()
}

/// Puts the decoder itself at `path`.
pub fn put_decoder(path: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(DECODER, path).unwrap();
    #[cfg(not(unix))]
    fs::copy(DECODER, path).map(drop).unwrap();
}

/// What a stand-in for the decoder is called in its folder.
pub const STAND_IN: &str = if cfg!(windows) {
    "decoder.exe"
} else {
    "decoder"
};

/// Puts a program into `folder` that stands in for the decoder, see
/// `src/bin/culler-stand-in.rs` for the ways it has.
pub fn stand_in(folder: &Path, way: &str, what: &str) -> PathBuf {
    let path = folder.join(STAND_IN);
    fs::copy(env!("CARGO_BIN_EXE_culler-stand-in"), &path).unwrap();
    fs::write(
        folder.join("stand-in.txt"),
        format!("{way}\n{DECODER}\n{what}\n"),
    )
    .unwrap();
    path
}
pub const RED: [u8; 3] = [200, 40, 40];
pub const BLUE: [u8; 3] = [40, 40, 200];
pub const CROP: &str = r#"crs:HasCrop="True" crs:CropLeft="0" crs:CropTop="0" crs:CropRight="0.5" crs:CropBottom="1" crs:CropAngle="0""#;

/// A folder of photos and what outlives the app.
pub struct Fixture {
    pub folder: TempDir,
    pub config: TempDir,
}

impl Fixture {
    pub fn new() -> Self {
        Self {
            folder: tempfile::tempdir().unwrap(),
            config: tempfile::tempdir().unwrap(),
        }
    }

    pub fn with(names: &[&str]) -> Self {
        let fixture = Self::new();
        for name in names {
            fixture.photo(name, RED);
        }
        fixture
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    pub fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    /// A photo of 60 x 40 pixels in one color.
    pub fn photo(&self, name: &str, color: [u8; 3]) -> PathBuf {
        let path = self.path(name);
        RgbImage::from_pixel(60, 40, Rgb(color))
            .save(&path)
            .unwrap();
        date_now(&path);
        path
    }

    pub fn config(&self) -> LibraryConfig {
        LibraryConfig {
            workers: 2,
            sidecar_retry: Duration::from_millis(200),
            trash: TrashCan::new(|_| panic!("nobody asked for the Trash")),
            ..LibraryConfig::new(DECODER.into())
        }
    }

    pub fn open(&self) -> App {
        self.open_with(self.config())
    }

    pub fn open_with(&self, config: LibraryConfig) -> App {
        let mut app = App::new(config);
        app.library.open(self.folder.path().to_owned(), false);
        app
    }
}

/// A decoder that does nothing until its gate is opened.
pub struct Gate {
    pub folder: TempDir,
}

impl Gate {
    pub fn new() -> Self {
        Self::with_plan("start", "")
    }

    /// Only photos in full size wait at this gate.
    pub fn for_full_size() -> Self {
        Self::for_requests(1)
    }

    /// Only RAWs that are opened for their pieces wait.
    pub fn for_unpacking() -> Self {
        Self::for_requests(9)
    }

    /// Only the sharpness waits.
    pub fn for_sharpness() -> Self {
        Self::for_requests(4)
    }

    fn for_requests(what: u8) -> Self {
        Self::with_plan("kind", &what.to_string())
    }

    fn with_plan(way: &str, what: &str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        stand_in(folder.path(), way, what);
        Self { folder }
    }

    pub fn decoder(&self) -> PathBuf {
        self.folder.path().join(STAND_IN)
    }

    pub fn open(&self) {
        fs::write(self.folder.path().join("open"), "").unwrap();
    }
}

impl Drop for Gate {
    /// On Windows the folder stays while a stand-in runs in it. Without its
    /// plan, each one ends and no new one does anything.
    fn drop(&mut self) {
        let _ = fs::remove_file(self.folder.path().join("stand-in.txt"));
    }
}

/// A decoder that writes down what it is asked.
pub struct Recorder {
    folder: TempDir,
}

impl Recorder {
    pub fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        stand_in(folder.path(), "record", "");
        Self { folder }
    }

    pub fn decoder(&self) -> PathBuf {
        self.folder.path().join(STAND_IN)
    }

    /// How often it was asked about files whose path contains `name`: for the
    /// metadata or an image.
    pub fn requests(&self, name: &str) -> usize {
        let all = fs::read(self.folder.path().join("requests")).unwrap();
        // Windows is told paths in its own wide letters.
        let name: Vec<u8> = if cfg!(windows) {
            let name = name.replace('/', "\\");
            name.encode_utf16().flat_map(u16::to_le_bytes).collect()
        } else {
            name.into()
        };
        all.windows(name.len()).filter(|part| *part == name).count()
    }
}

/// Stands in for the window.
pub struct App {
    pub library: Library,
    pub wakes: Receiver<()>,
}

impl App {
    pub fn new(config: LibraryConfig) -> Self {
        let (sender, wakes) = unbounded();
        let wake = move || {
            let _ = sender.send(());
        };
        Self {
            library: Library::new(config, Arc::new(wake)),
            wakes,
        }
    }

    /// Polls until `find` gives something.
    #[track_caller]
    pub fn until<T>(&mut self, what: &str, mut find: impl FnMut(&mut Library) -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            self.library.poll();
            if let Some(found) = find(&mut self.library) {
                return found;
            }
            assert!(start.elapsed() < LIMIT, "waited too long for {what}");
            // The time limit only matters for conditions outside the library.
            let _ = self.wakes.recv_timeout(Duration::from_millis(100));
        }
    }

    #[track_caller]
    pub fn listed(&mut self, count: usize) -> Vec<PhotoId> {
        self.until("the photos", |library| {
            let photos = library.photos();
            (photos.len() == count).then(|| photos.iter().map(|photo| photo.id).collect())
        })
    }

    /// Waits until everything about every photo is loaded.
    #[track_caller]
    pub fn loaded(&mut self, count: usize) -> Vec<PhotoId> {
        let ids = self.listed(count);
        self.until("everything", |library| {
            (library.progress() == (count, count)).then_some(())
        });
        ids
    }

    #[track_caller]
    pub fn image(&mut self, id: PhotoId, size: Size, look: Look) -> Arc<PixelBuf> {
        self.until("an image", |library| match library.image(id, size, look) {
            ImageState::Ready(image) => Some(image),
            ImageState::Failed(why) => panic!("no image: {why}"),
            _ => None,
        })
    }

    #[track_caller]
    pub fn grid(&mut self, id: PhotoId) -> Arc<PixelBuf> {
        self.image(id, Size::Grid, Look::Edited)
    }

    pub fn photo(&self, id: PhotoId) -> &Photo {
        let mut photos = self.library.photos().iter();
        photos.find(|photo| photo.id == id).expect("no such photo")
    }

    pub fn rating(&self, id: PhotoId) -> Option<Rating> {
        self.photo(id).xmp.rating
    }

    #[track_caller]
    pub fn until_rating(&mut self, id: PhotoId, stars: Option<u8>) {
        let stars = stars.map(Rating::Stars);
        self.until("the rating on screen", |library| {
            let photo = library.photos().iter().find(|photo| photo.id == id)?;
            (photo.xmp.rating == stars).then_some(())
        });
    }

    #[track_caller]
    pub fn until_on_disk(&mut self, sidecar: &Path, stars: u8) {
        self.until("the rating on disk", |_| {
            (rating_in(sidecar) == Some(Rating::Stars(stars))).then_some(())
        });
    }
}

pub fn rating_in(sidecar: &Path) -> Option<Rating> {
    parse(&fs::read(sidecar).ok()?).ok()?.rating
}

pub fn rate(stars: u8) -> Change {
    Change {
        rating: Some(Rating::Stars(stars)),
        label: None,
    }
}

pub fn sidecar(attributes: &str) -> String {
    format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/"
   xmlns:tiff="http://ns.adobe.com/tiff/1.0/"
   xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/"
   xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" {attributes}/>
 </rdf:RDF>
</x:xmpmeta>"#
    )
}

/// A sidecar with these keywords, and a copyright notice unless it is empty.
pub fn about(keywords: &[&str], copyright: &str) -> String {
    let keywords = keywords
        .iter()
        .map(|keyword| format!("<rdf:li>{keyword}</rdf:li>"));
    let copyright = match copyright {
        "" => String::new(),
        text => format!(
            r#"<dc:rights><rdf:Alt><rdf:li xml:lang="x-default">{text}</rdf:li></rdf:Alt></dc:rights>"#
        ),
    };
    format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
   <dc:subject><rdf:Bag>{}</rdf:Bag></dc:subject>{copyright}
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#,
        keywords.collect::<String>()
    )
}

/// EXIF with an orientation and nothing else.
pub fn exif(orientation: u8) -> Vec<u8> {
    let mut exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    exif.extend([orientation, 0, 0, 0, 0, 0, 0, 0]);
    exif
}

/// EXIF with a camera model, a lens and an ISO value. As cameras do, it has a
/// high one in a second tag, because the usual one has only 16 bits.
pub fn camera_exif(camera: &str, lens: &str, iso: u32) -> Vec<u8> {
    exposure_exif(camera, lens, iso, &Exposure::default())
}

/// Fractions, or `None` for what the camera did not write.
#[derive(Default)]
pub struct Exposure {
    pub shutter: Option<(u32, u32)>,
    pub aperture: Option<(u32, u32)>,
    pub focal: Option<(u32, u32)>,
    pub program: Option<u16>,
}

/// The same with an exposure.
pub fn exposure_exif(camera: &str, lens: &str, iso: u32, exposure: &Exposure) -> Vec<u8> {
    const TEXT: u16 = 2;
    const SHORT: u16 = 3;
    const LONG: u16 = 4;
    const FRACTION: u16 = 5;
    let short = |value: u16| u32::from(value).to_le_bytes().to_vec();
    let text = |text: &str| format!("{text}\0\0\0\0").into_bytes();
    let fraction = |(a, b): (u32, u32)| [a.to_le_bytes(), b.to_le_bytes()].concat();
    let main = [
        Some((0x0110, TEXT, text(camera))),
        Some((0x8769, LONG, vec![0; 4])),
    ];
    let of_photo = [
        exposure.shutter.map(|it| (0x829A, FRACTION, fraction(it))),
        exposure.aperture.map(|it| (0x829D, FRACTION, fraction(it))),
        exposure.program.map(|it| (0x8822, SHORT, short(it))),
        Some((0x8827, SHORT, short(iso.min(65535) as u16))),
        (iso > 65535).then(|| (0x8832, LONG, iso.to_le_bytes().to_vec())),
        exposure.focal.map(|it| (0x920A, FRACTION, fraction(it))),
        Some((0xA434, TEXT, text(lens))),
    ];
    // A table, then what does not fit into it.
    let table = |start: usize, entries: &[Option<(u16, u16, Vec<u8>)>]| {
        let entries: Vec<_> = entries.iter().flatten().collect();
        let after = start + 2 + entries.len() * 12 + 4;
        let mut table = (entries.len() as u16).to_le_bytes().to_vec();
        let mut data: Vec<u8> = Vec::new();
        for (tag, kind, value) in entries {
            let count = match *kind {
                TEXT => value.len() as u32,
                _ => 1,
            };
            table.extend(tag.to_le_bytes());
            table.extend(kind.to_le_bytes());
            table.extend(count.to_le_bytes());
            if value.len() > 4 {
                table.extend(((after + data.len()) as u32).to_le_bytes());
                data.extend(value);
            } else {
                table.extend(value);
            }
        }
        table.extend([0; 4]);
        table.extend(data);
        table
    };
    let mut first = table(8, &main);
    let next = (8 + first.len()) as u32;
    // The value of the second entry says where the second table is.
    first[2 + 12 + 8..][..4].copy_from_slice(&next.to_le_bytes());
    let second = table(next as usize, &of_photo);
    [b"II*\0\x08\0\0\0".to_vec(), first, second].concat()
}

/// EXIF of a camera that focused on `areas`: width, height, and the center, from
/// the middle of the photo of this `size` to the right and up, in pixels. Written
/// as Canon does.
pub fn focus_exif(
    camera: &str,
    orientation: u8,
    size: (u32, u32),
    areas: &[(i16, i16, i16, i16)],
) -> Vec<u8> {
    const TEXT: u16 = 2;
    const SHORT: u16 = 3;
    const LONG: u16 = 4;
    const BYTES: u16 = 7;
    /// Entries of a tag, a kind, a count and a value, then what follows.
    fn directory(entries: &[(u16, u16, usize, usize)], after: &[u8]) -> Vec<u8> {
        let mut bytes = (entries.len() as u16).to_le_bytes().to_vec();
        for &(tag, kind, count, value) in entries {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(kind.to_le_bytes());
            bytes.extend((count as u32).to_le_bytes());
            bytes.extend((value as u32).to_le_bytes());
        }
        bytes.extend([0; 4]);
        bytes.extend(after);
        bytes
    }
    let length = |entries: usize| 2 + entries * 12 + 4;
    let count = areas.len() as i16;
    let (width, height) = (size.0 as i16, size.1 as i16);
    let mut info = vec![0, 9, count, count, width, height, width, height];
    info.extend(areas.iter().map(|area| area.0));
    info.extend(areas.iter().map(|area| area.1));
    info.extend(areas.iter().map(|area| area.2));
    info.extend(areas.iter().map(|area| area.3));
    info.push((1 << count) - 1);
    info[0] = info.len() as i16 * 2;
    let info: Vec<u8> = info.iter().flat_map(|value| value.to_le_bytes()).collect();

    let camera = format!("{camera}\0\0\0\0").into_bytes();
    let camera_at = 8 + length(3);
    let exif_at = camera_at + camera.len();
    let notes_at = exif_at + length(1);
    let notes = directory(
        &[(0x26, SHORT, info.len() / 2, notes_at + length(1))],
        &info,
    );
    let first = [
        (0x0110, TEXT, camera.len(), camera_at),
        (0x0112, SHORT, 1, orientation.into()),
        (0x8769, LONG, 1, exif_at),
    ];
    [
        b"II*\0\x08\0\0\0".to_vec(),
        directory(&first, &camera),
        directory(&[(0x927C, BYTES, notes.len(), notes_at)], &notes),
    ]
    .concat()
}

pub fn jpeg(image: &RgbImage, exif: Option<Vec<u8>>) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut bytes, 95);
    if let Some(exif) = exif {
        encoder.set_exif_metadata(exif).unwrap();
    }
    encoder
        .write_image(
            image,
            image.width(),
            image.height(),
            ExtendedColorType::Rgb8,
        )
        .unwrap();
    bytes
}

pub fn with_xmp(jpeg: &[u8], xmp: &str) -> Vec<u8> {
    let name = b"http://ns.adobe.com/xap/1.0/\0";
    let length = (2 + name.len() + xmp.len()) as u16;
    let mut bytes = jpeg[..2].to_vec();
    bytes.extend([0xFF, 0xE1]);
    bytes.extend(length.to_be_bytes());
    bytes.extend(name);
    bytes.extend(xmp.as_bytes());
    bytes.extend(&jpeg[2..]);
    bytes
}

pub fn shape(image: &PixelBuf) -> (u32, u32) {
    (image.width, image.height)
}

pub fn is_red(image: &PixelBuf) -> bool {
    image.rgb[0] > 150 && image.rgb[2] < 100
}
