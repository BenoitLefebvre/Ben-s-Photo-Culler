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

/// These systems are not told which colors the window has. See the README.
pub fn tag_display_p3(_: &eframe::Frame) {}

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
    thread::spawn(move || chosen(dialog.pick_folder()));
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
