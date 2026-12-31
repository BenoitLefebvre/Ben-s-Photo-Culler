//! Photos with their exports from Lightroom, and today's quick version.

use culler_develop::{
    Geometry, Params, WhitePoint, apply_geometry, develop_preview, develop_raw, sensor_edge,
    sensor_part, uses_lens_profile,
};
use culler_image::{DecoderPool, PixelBuf, Sensor, Want};
use culler_xmp::Develop;
use std::path::{Path, PathBuf};

pub struct Shot {
    pub is_canon: bool,
    raw: PathBuf,
    export: PathBuf,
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
                export: find(format!("{stem}.lightroom.jpg")),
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

    pub fn export(&self) -> PixelBuf {
        let image = image::open(&self.export).unwrap().into_rgb8();
        PixelBuf {
            width: image.width(),
            height: image.height(),
            rgb: image.into_raw(),
        }
    }

    /// As much as the app reads for a picture of this size.
    pub fn sensor(&self, pool: &DecoderPool, full_size: (u32, u32), edge: u32) -> Sensor {
        let geometry = self.geometry(1);
        match sensor_part(full_size, &geometry, edge) {
            Some(part) => pool.sensor_part(&self.raw, part),
            None => pool.sensor(&self.raw, sensor_edge(full_size, &geometry, edge)),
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

    /// The camera's JPEG with the edits, as shown first. Also gives the full
    /// size of the photo.
    pub fn quick(&self, pool: &DecoderPool, edge: u32) -> (PixelBuf, (u32, u32)) {
        let decoded = pool
            .image(&self.raw, Want::Preview { min_edge: 4000 })
            .unwrap();
        let geometry = self.geometry(decoded.orientation);
        let image = apply_geometry(&decoded.pixels, &geometry, Some(edge));
        let white = decoded.as_shot_kelvin.map(|kelvin| WhitePoint {
            kelvin,
            tint: decoded.as_shot_tint,
        });
        (
            develop_preview(&image, &self.params(), white),
            decoded.full_size,
        )
    }
}
