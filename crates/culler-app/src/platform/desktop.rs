//! What Windows and Linux do alike.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::Duration;

use eframe::egui::{ColorImage, Modifiers, Pos2, RawInput};
use ureq::http::Uri;

use super::DragResult;
use crate::icons::IconSize;
use crate::tree::Chosen;
use crate::update::Answered;

/// For all of one request.
const TIME_LIMIT: Duration = Duration::from_secs(10);
/// How often GitHub may send a request on, as when a repository got another
/// name.
const MOST_STEPS: usize = 5;

/// The window has the name already.
pub fn name_app(_: &str) {}

/// The bar of the system stays as it is, and the menu has no "Quit" of its own
/// to follow.
pub fn prepare_window(
    _: &eframe::CreationContext<'_>,
    _: Arc<AtomicBool>,
    _: Arc<AtomicBool>,
    _: Arc<AtomicBool>,
) {
}

/// These systems are not told which colors the window has: see `for_display`.
pub fn tag_display_p3(_: &eframe::Frame) {}

/// Makes the Display P3 colors of a photo those of a usual display (sRGB),
/// since these systems show the numbers as they are. What such a display
/// cannot show becomes the nearest color that it can. The colors of the app
/// itself stay as written.
pub fn for_display(image: &mut ColorImage) {
    use rayon::prelude::*;
    let tables = &*TABLES;
    image.pixels_mut().par_iter_mut().for_each(|pixel| {
        let [r, g, b, a] = pixel.to_array();
        let light = [r, g, b].map(|value| tables.light[usize::from(value)]);
        let [r, g, b] = TO_SRGB.map(|row| {
            let mixed = row[0] * light[0] + row[1] * light[1] + row[2] * light[2];
            tables.coded[(mixed.clamp(0.0, 1.0) * STEPS as f32 + 0.5) as usize]
        });
        *pixel = eframe::egui::Color32::from_rgba_premultiplied(r, g, b, a);
    });
}

/// Linear Display P3 to linear sRGB, which have the same white.
const TO_SRGB: [[f32; 3]; 3] = [
    [1.224_940_2, -0.224_940_4, 0.0],
    [-0.042_056_9, 1.042_057_1, 0.0],
    [-0.019_637_6, -0.078_636_1, 1.098_273_5],
];
/// How finely light is told apart before it is written as a number again.
const STEPS: usize = 4095;

/// Both kinds of colors are written with the same curve.
struct Tables {
    light: [f32; 256],
    coded: Vec<u8>,
}

static TABLES: std::sync::LazyLock<Tables> = std::sync::LazyLock::new(|| {
    let to_light = |coded: f32| match coded <= 0.040_45 {
        true => coded / 12.92,
        false => ((coded + 0.055) / 1.055).powf(2.4),
    };
    let to_coded = |light: f32| match light <= 0.003_130_8 {
        true => light * 12.92,
        false => 1.055 * light.powf(1.0 / 2.4) - 0.055,
    };
    let mut light = [0.0; 256];
    for (value, light) in light.iter_mut().enumerate() {
        *light = to_light(value as f32 / 255.0);
    }
    let coded =
        (0..=STEPS).map(|step| (to_coded(step as f32 / STEPS as f32) * 255.0).round() as u8);
    Tables {
        light,
        coded: coded.collect(),
    }
});

/// Only macOS shows a folder as a single file.
pub fn is_package(_: &Path) -> bool {
    false
}

/// Lets the user choose a folder in a window of the system, beginning in
/// `start`. `message` says what it is for. Returns at once.
pub fn choose_folder(start: &Path, message: &str, chosen: Chosen) {
    let dialog = rfd::FileDialog::new()
        .set_title(message)
        .set_directory(start);
    thread::spawn(move || {
        let start = std::time::Instant::now();
        let folder = dialog.pick_folder();
        // Nobody calls a window off this quickly: it never opened. Windows
        // always has one.
        if cfg!(target_os = "linux") && folder.is_none() && start.elapsed() < NEVER_SHOWN {
            note(NO_CHOOSER);
        }
        chosen(folder);
    });
}

/// A window of the system that is called off sooner than this was never there.
pub(super) const NEVER_SHOWN: std::time::Duration = std::time::Duration::from_millis(400);
pub(super) const NO_CHOOSER: &str = "The window for choosing could not open. It needs \
    xdg-desktop-portal with a part for files, such as xdg-desktop-portal-gtk, or zenity.";
static NOTICE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn notice() -> std::sync::MutexGuard<'static, Option<String>> {
    NOTICE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Leaves `text` for the user to read.
pub(super) fn note(text: &str) {
    *notice() = Some(text.to_owned());
}

/// What the system could not do since the last call, for the user to read. The
/// window shows it when it is next drawn.
pub fn take_notice() -> Option<String> {
    notice().take()
}

/// Dragging photos to other apps is left out on these systems: no drag of the
/// system starts, and the drag stays one within the window.
pub fn start_drag(
    _: &eframe::Frame,
    _: &[PathBuf],
    _: &str,
    _: Box<dyn FnOnce(DragResult)>,
) -> bool {
    false
}

/// Never asked, as no drag of the system starts.
pub fn modifiers() -> Modifiers {
    Modifiers::NONE
}

pub fn end_drag_input(_: &mut RawInput) {}

/// The bar of the system is not joined with that of the app.
pub fn title_bar(_: &eframe::Frame) -> Option<crate::title_bar::TitleBar> {
    None
}

/// The app draws its own picture of a folder.
pub fn icon(_: &Path, _: IconSize) -> Option<ColorImage> {
    None
}

/// Only needed while a drag of the system goes on.
pub fn pointer(_: &eframe::Frame) -> Option<Pos2> {
    None
}

/// Gets what is at `address`. `answered` is called on another thread, with
/// `None` if that fails, takes too long, is longer than `limit` bytes or is not
/// at GitHub any more. Nothing is kept on the disk, and nothing about the user
/// is sent.
pub fn fetch(address: &str, limit: usize, answered: Answered) {
    let address = address.to_owned();
    thread::spawn(move || answered(get(&address, limit)));
}

fn get(address: &str, limit: usize) -> Option<Vec<u8>> {
    // The one set of ciphers that is built in.
    #[allow(
        deprecated,
        reason = "its successor needs a C library that is built with more tools"
    )]
    let ciphers = Arc::new(rustls::crypto::ring::default_provider());
    let secure = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(ciphers)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(secure)
        .timeout_global(Some(TIME_LIMIT))
        .https_only(true)
        // Each step is looked at here.
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .build()
        .into();
    let mut address = address.to_owned();
    for _ in 0..=MOST_STEPS {
        if !is_github(&address) {
            return None;
        }
        let mut response = agent
            .get(&address)
            .header("User-Agent", "BenPhotoCuller")
            .header("Accept", "application/vnd.github+json")
            .header("Accept-Language", "en")
            .call()
            .ok()?;
        match response.status().as_u16() {
            200 => {
                let body = response.body_mut().with_config().limit(limit as u64);
                return body.read_to_vec().ok();
            }
            301 | 302 | 307 | 308 => {
                let next = response.headers().get("location")?.to_str().ok()?;
                address = next.to_owned();
            }
            _ => return None,
        }
    }
    None
}

/// Whether the address is one of GitHub's interface, and nothing else.
fn is_github(address: &str) -> bool {
    let Ok(address) = address.parse::<Uri>() else {
        return false;
    };
    let is_plain = address
        .authority()
        .is_some_and(|authority| !authority.as_str().contains('@'));
    is_plain
        && address.scheme_str() == Some("https")
        && address
            .host()
            .is_some_and(|host| host.eq_ignore_ascii_case("api.github.com"))
        && address.port_u16().is_none_or(|port| port == 443)
}

/// Whether the address is a page of the web, and nothing that the system would
/// start.
pub(super) fn is_page(address: &str) -> bool {
    let is_plain = !address.chars().any(|c| c.is_control() || c.is_whitespace());
    is_plain && address.starts_with("https://")
}

/// The app measures this only on the Mac.
pub fn child_processes() -> Vec<u32> {
    Vec::new()
}

pub fn memory_of(_: u32) -> Option<u64> {
    None
}

/// What a message calls `file`.
pub(super) fn file_name(file: &Path) -> String {
    let name = file.file_name().unwrap_or(file.as_os_str());
    name.to_string_lossy().into_owned()
}

/// Why `file` cannot be opened, if it is not there.
pub(super) fn problem_of(file: &Path) -> Option<String> {
    let (error, name) = (file.symlink_metadata().err()?, file_name(file));
    Some(match error.kind() {
        std::io::ErrorKind::NotFound => format!("“{name}” is no longer there."),
        _ => format!("“{name}”: {error}."),
    })
}

/// Not if its drive does not answer, or if it is not allowed to look.
pub(super) fn is_gone(file: &Path) -> bool {
    let answer = file.symlink_metadata();
    answer.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_goes_to_github_only() {
        for (address, expected) in [
            (
                "https://api.github.com/repositories/1/releases/latest",
                true,
            ),
            ("https://API.github.com:443/repositories/1", true),
            ("http://api.github.com/repositories/1", false),
            ("https://api.github.com:8443/repositories/1", false),
            ("https://github.com/repositories/1", false),
            ("https://api.github.com.example.com/", false),
            ("https://api.github.com@example.com/", false),
            ("https://name:word@api.github.com/", false),
            ("https://example.com/api.github.com", false),
            ("", false),
        ] {
            assert_eq!(is_github(address), expected, "{address}");
        }
    }

    #[test]
    fn the_colors_of_a_photo_become_those_of_a_usual_display() {
        use eframe::egui::Color32;
        let colors = [
            // Grays stay, as both have the same white.
            ([0, 0, 0], [0, 0, 0]),
            ([128, 128, 128], [128, 128, 128]),
            ([255, 255, 255], [255, 255, 255]),
            // The reddest of Display P3 is beyond sRGB, and becomes its reddest.
            ([255, 0, 0], [255, 0, 0]),
            // The reddest of sRGB, as Display P3 writes it.
            ([234, 51, 35], [255, 0, 0]),
            ([200, 100, 50], [215, 93, 31]),
        ];
        let pixels = colors.map(|([r, g, b], _)| Color32::from_rgb(r, g, b));
        let mut image = ColorImage::new([colors.len(), 1], pixels.to_vec());
        for_display(&mut image);
        for (pixel, (from, expected)) in image.pixels().iter().zip(colors) {
            let [r, g, b, _] = pixel.to_array();
            let near = |a: u8, b: u8| a.abs_diff(b) <= 2;
            assert!(
                near(r, expected[0]) && near(g, expected[1]) && near(b, expected[2]),
                "{from:?} became {:?}, not {expected:?}",
                [r, g, b]
            );
        }
    }

    #[test]
    fn only_a_page_of_the_web_is_opened() {
        assert!(is_page("https://github.com/a/b/releases/tag/v1"));
        for address in [
            "http://a",
            "file:///a",
            "https://a b",
            "cmd /c x",
            "https://a\nb",
        ] {
            assert!(!is_page(address), "{address}");
        }
    }
}
