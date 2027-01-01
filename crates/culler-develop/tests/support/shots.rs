//! Photos with their exports from Lightroom, and today's quick version.

use culler_develop::{
    Geometry, Params, WhitePoint, aligns_colors, apply_geometry, develop_preview, develop_raw,
    sensor_edge, sensor_part, uses_lens_profile, white_balance,
};
use culler_image::{DecoderPool, PixelBuf, Sensor, Want};
use culler_xmp::Develop;
use std::path::{Path, PathBuf};

pub struct Shot {
    pub is_canon: bool,
    raw: PathBuf,
    export_path: PathBuf,
    settings: Develop,
    orientation: Option<u8>,
}

/// Every photo in `CULLER_EXPORTS`, in the order of their names: `NAME.CR3`
/// or `NAME.RAF`, `NAME.xmp` and `NAME.lightroom.jpg`, in any case.
pub fn shots() -> Vec<Shot> {
    let folder = std::env::var_os("CULLER_EXPORTS").expect("CULLER_EXPORTS must name a folder");
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .expect("CULLER_EXPORTS must be readable")
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    let name = |path: &Path| path.file_name().unwrap().to_string_lossy().to_lowercase();
    let find = |wanted: String| {
        let found = files.iter().find(|path| name(path) == wanted);
        found.expect("each RAW has a sidecar and an export").clone()
    };
    let shots: Vec<Shot> = files
        .iter()
        .filter_map(|raw| {
            let name = name(raw);
            let (stem, extension) = name.rsplit_once('.')?;
            if !["cr3", "raf"].contains(&extension) {
                return None;
            }
            let sidecar = std::fs::read(find(format!("{stem}.xmp"))).unwrap();
            let xmp = culler_xmp::parse(&sidecar).expect("a sidecar can be read");
            Some(Shot {
                is_canon: extension == "cr3",
                raw: raw.clone(),
                export_path: find(format!("{stem}.lightroom.jpg")),
                settings: xmp.develop.expect("a sidecar has settings"),
                orientation: xmp.orientation,
            })
        })
        .collect();
    assert!(!shots.is_empty(), "no photos in CULLER_EXPORTS");
    shots
}

/// C1, C2 and so on for Canon, F1 and so on for Fujifilm.
pub fn labels(shots: &[Shot]) -> Vec<String> {
    let mut counts = [0; 2];
    shots
        .iter()
        .map(|shot| {
            let count = &mut counts[usize::from(shot.is_canon)];
            *count += 1;
            format!("{}{count}", if shot.is_canon { 'C' } else { 'F' })
        })
        .collect()
}

impl Shot {
    pub fn params(&self) -> Params {
        Params::from_develop(&self.settings)
    }

    pub fn geometry(&self, orientation: u8) -> Geometry {
        Geometry {
            orientation: self.orientation.unwrap_or(orientation),
            crop: self.settings.crop,
        }
    }

    /// In sRGB, which everything that compares relies on.
    pub fn export(&self) -> PixelBuf {
        let profile = self.export_profile();
        assert!(
            profile.windows(4).any(|name| name == b"sRGB"),
            "an export is not sRGB"
        );
        let image = image::open(&self.export_path).unwrap().into_rgb8();
        PixelBuf {
            width: image.width(),
            height: image.height(),
            rgb: image.into_raw(),
        }
    }

    /// The ICC profile stored in the export.
    pub fn export_profile(&self) -> Vec<u8> {
        let reader = image::ImageReader::open(&self.export_path).unwrap();
        let mut decoder = reader.into_decoder().unwrap();
        let profile = image::ImageDecoder::icc_profile(&mut decoder).unwrap();
        profile.expect("an export has a color profile")
    }

    /// As much as the app reads for a picture of this size.
    pub fn sensor(&self, pool: &DecoderPool, full_size: (u32, u32), edge: u32) -> Sensor {
        let geometry = self.geometry(1);
        let colors = pool.sensor_colors(&self.raw).unwrap();
        let balance = white_balance(&colors, &self.params()).unwrap();
        let aligns = aligns_colors(&self.settings);
        match sensor_part(full_size, &geometry, edge) {
            Some(part) => pool.sensor_part(&self.raw, part, balance, aligns),
            None => {
                let edge = sensor_edge(full_size, &geometry, edge);
                pool.sensor_for(&self.raw, edge, balance, aligns)
            }
        }
        .unwrap()
    }

    pub fn develop(&self, sensor: &Sensor, edge: u32) -> PixelBuf {
        develop_raw(
            sensor,
            &self.geometry(sensor.orientation),
            &self.params(),
            Some(edge),
            uses_lens_profile(&self.settings),
        )
        .expect("the camera is known")
    }

    /// As much of the camera's JPEG as the crop needs to be `edge` pixels long.
    pub fn enough(&self, pool: &DecoderPool, edge: u32) -> Want {
        let full_size = pool.metadata(&self.raw).unwrap().dimensions;
        Want::Preview {
            min_edge: sensor_edge(full_size, &self.geometry(1), edge),
        }
    }

    /// The camera's JPEG with the edits, as shown first. Also gives the full
    /// size of the photo.
    pub fn quick(&self, pool: &DecoderPool, want: Want, edge: u32) -> (PixelBuf, (u32, u32)) {
        let decoded = pool.image(&self.raw, want).unwrap();
        let geometry = self.geometry(decoded.orientation);
        let image = apply_geometry(&decoded.pixels, &geometry, Some(edge));
        let white = decoded.as_shot_kelvin.map(|kelvin| WhitePoint {
            kelvin,
            tint: decoded.as_shot_tint,
        });
        (
            develop_preview(image, &self.params(), white),
            decoded.full_size,
        )
    }
}
