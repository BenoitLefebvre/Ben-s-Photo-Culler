//! How corrections of camera clocks are written down.

use std::path::PathBuf;

use culler_core::{CameraKey, Clocks, Correction};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

#[derive(Serialize, Deserialize)]
struct Entry {
    folder: PathBuf,
    model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    serial: Option<String>,
    /// To add to the time of the camera's clock.
    seconds: i64,
}

pub fn serialize<S: Serializer>(clocks: &Clocks, serializer: S) -> Result<S::Ok, S::Error> {
    let entries = clocks
        .all()
        .into_iter()
        .map(|(folder, camera, correction)| {
            let text = camera.text();
            let (model, serial) = text.split_once('\n').unzip();
            Entry {
                folder: folder.to_owned(),
                model: model.unwrap_or(text).to_owned(),
                serial: serial.map(str::to_owned),
                seconds: correction.seconds(),
            }
        });
    serializer.collect_seq(entries)
}

/// One that cannot be read loses only itself.
pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Clocks, D::Error> {
    let mut clocks = Clocks::default();
    for value in Vec::<Value>::deserialize(deserializer)? {
        let Ok(entry) = serde_json::from_value::<Entry>(value) else {
            continue;
        };
        let camera = CameraKey::new(&entry.model, entry.serial.as_deref());
        let correction = Correction::from_seconds(entry.seconds);
        if correction.is_some() && camera != CameraKey::default() {
            clocks.put(&entry.folder, &camera, correction);
        }
    }
    Ok(clocks)
}
