//! EXIF of made-up photos.

const ASCII: u16 = 2;
const LONG: u16 = 4;

/// A photo of one minute in 2024, by default with a fraction of the second and
/// a model, but no serial number.
#[derive(Clone)]
pub struct Exif {
    millis: u32,
    has_time: bool,
    has_fraction: bool,
    model: String,
    serial: Option<String>,
}

impl Exif {
    /// So many milliseconds after the start of the minute.
    pub fn at(millis: u32) -> Self {
        Self {
            millis,
            has_time: true,
            has_fraction: true,
            model: "Test Camera".into(),
            serial: None,
        }
    }

    pub fn without_time(mut self) -> Self {
        self.has_time = false;
        self.without_fraction()
    }

    pub fn without_fraction(mut self) -> Self {
        self.has_fraction = false;
        self
    }

    pub fn model(mut self, model: &str) -> Self {
        self.model = model.into();
        self
    }

    pub fn serial(mut self, serial: &str) -> Self {
        self.serial = Some(serial.into());
        self
    }

    pub fn bytes(&self) -> Vec<u8> {
        let seconds = self.millis / 1000;
        let time = format!("2024:02:03 04:{:02}:{:02}", seconds / 60, seconds % 60);
        let mut exif = Vec::new();
        if self.has_time {
            exif.push((0x9003, time));
        }
        if self.has_fraction {
            exif.push((0x9291, format!("{:03}", self.millis % 1000)));
        }
        if let Some(serial) = &self.serial {
            exif.push((0xA431, serial.clone()));
        }
        let mut bytes = b"II*\0\x08\0\0\0".to_vec();
        let model = [(0x0110, self.model.clone())];
        // The second list comes right after the first.
        let first = list(8, &model, None);
        let second = 8 + first.len() as u32;
        bytes.extend(list(8, &model, Some(second + 12)));
        bytes.extend(list(second + 12, &exif, None));
        bytes
    }
}

/// A list of texts that begins at `start`, and in it where another one is.
fn list(start: u32, texts: &[(u16, String)], other: Option<u32>) -> Vec<u8> {
    let count = texts.len() + usize::from(other.is_some());
    let mut data_at = start + 2 + 12 * count as u32 + 4;
    let mut bytes = (count as u16).to_le_bytes().to_vec();
    let mut data = Vec::new();
    let mut entry = |tag: u16, kind: u16, count: u32, value: [u8; 4]| {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(kind.to_le_bytes());
        bytes.extend(count.to_le_bytes());
        bytes.extend(value);
    };
    for (tag, text) in texts {
        let mut text = text.clone().into_bytes();
        text.push(0);
        let length = text.len() as u32;
        if text.len() <= 4 {
            text.resize(4, 0);
            entry(*tag, ASCII, length, text.try_into().unwrap());
        } else {
            entry(*tag, ASCII, length, data_at.to_le_bytes());
            data_at += length;
            data.extend(text);
        }
    }
    if let Some(other) = other {
        entry(0x8769, LONG, 1, other.to_le_bytes());
    }
    bytes.extend([0; 4]);
    bytes.extend(data);
    bytes
}
