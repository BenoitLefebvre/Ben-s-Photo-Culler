//! EXIF of made-up photos.

const ASCII: u16 = 2;
const SHORT: u16 = 3;
const LONG: u16 = 4;
const BYTES: u16 = 7;

/// A photo of one minute in 2024, by default with a fraction of the second and
/// a model, but no serial number.
#[derive(Clone)]
pub struct Exif {
    millis: u32,
    has_time: bool,
    has_fraction: bool,
    model: String,
    serial: Option<String>,
    lens: Option<String>,
    /// Instead of the time in that minute.
    taken: Option<String>,
    /// As Canon writes it: the size of the photo, then the area with its center
    /// from the middle to the right and up.
    focus: Option<[i16; 6]>,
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
            lens: None,
            taken: None,
            focus: None,
        }
    }

    pub fn millis(mut self, millis: u32) -> Self {
        self.millis = millis;
        self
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

    pub fn focus(mut self, size: (i16, i16), area: [i16; 4]) -> Self {
        let [width, height, right, up] = area;
        self.model = "Canon EOS R5".into();
        self.focus = Some([size.0, size.1, width, height, right, up]);
        self
    }

    pub fn serial(mut self, serial: &str) -> Self {
        self.serial = Some(serial.into());
        self
    }

    pub fn lens(mut self, lens: &str) -> Self {
        self.lens = Some(lens.into());
        self
    }

    /// At this time, written as in EXIF: `2026:01:15 14:30:05`.
    pub fn taken(mut self, time: &str) -> Self {
        self.taken = Some(time.into());
        self
    }

    pub fn bytes(&self) -> Vec<u8> {
        let seconds = self.millis / 1000;
        let time = format!("2024:02:03 04:{:02}:{:02}", seconds / 60, seconds % 60);
        let time = self.taken.clone().unwrap_or(time);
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
        if let Some(lens) = &self.lens {
            exif.push((0xA434, lens.clone()));
        }
        let mut bytes = b"II*\0\x08\0\0\0".to_vec();
        let model = [(0x0110, self.model.clone())];
        // The second list comes right after the first.
        let first = list(8, &model, None);
        let second = 8 + first.len() as u32 + 12;
        bytes.extend(list(8, &model, Some((0x8769, LONG, 1, second))));
        let Some([width, height, area_width, area_height, right, up]) = self.focus else {
            bytes.extend(list(second, &exif, None));
            return bytes;
        };
        let info = [
            26,
            9,
            1,
            1,
            width,
            height,
            width,
            height,
            area_width,
            area_height,
            right,
            up,
            1,
        ];
        let info: Vec<u8> = info.iter().flat_map(|value| value.to_le_bytes()).collect();
        let notes_at = second + list(second, &exif, None).len() as u32 + 12;
        let head = list(notes_at, &[], Some((0, 0, 0, 0))).len() as u32;
        let area = (0x26, SHORT, info.len() as u32 / 2, notes_at + head);
        let notes = [list(notes_at, &[], Some(area)), info].concat();
        let notes_entry = (0x927C, BYTES, notes.len() as u32, notes_at);
        bytes.extend(list(second, &exif, Some(notes_entry)));
        bytes.extend(notes);
        bytes
    }
}

/// A list of texts that begins at `start`, and in it where something else is: its
/// tag, kind, count and place.
fn list(start: u32, texts: &[(u16, String)], other: Option<(u16, u16, u32, u32)>) -> Vec<u8> {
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
    if let Some((tag, kind, count, place)) = other {
        entry(tag, kind, count, place.to_le_bytes());
    }
    bytes.extend([0; 4]);
    bytes.extend(data);
    bytes
}
