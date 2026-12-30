use culler_image::ImageError;
use culler_image::raw::RawFile;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Held while decoding. LibRaw already uses every core for one decode; several
/// at once in one process are many times slower and take gigabytes of memory.
fn take_turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Every sample with one of these extensions. Panics if there are none, so a
/// missing sample folder can never look like a pass.
fn samples(extension: &str) -> Vec<PathBuf> {
    let dir = std::env::var_os("CULLER_SAMPLES").expect("CULLER_SAMPLES must name a folder");
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("CULLER_SAMPLES must be readable")
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(extension))
        })
        .collect();
    found.sort();
    assert!(!found.is_empty(), "no {extension} files in CULLER_SAMPLES");
    found
}

fn check_all(extension: &str) {
    let _turn = take_turn();
    for path in samples(extension) {
        let name = path.display();
        let mut raw = RawFile::open(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let info = raw.info().clone();
        assert!(info.width > 5000, "{name}: width {}", info.width);
        assert!(!info.make.is_empty(), "{name}: no make");
        assert!(!info.model.is_empty(), "{name}: no model");
        assert!((1..=8).contains(&info.orientation), "{name}: orientation");

        let large = info
            .thumbs
            .iter()
            .find(|t| t.is_jpeg && t.width.max(t.height) >= 1600)
            .unwrap_or_else(|| panic!("{name}: no large JPEG in {:?}", info.thumbs));
        let jpeg = raw.thumb(large.index).unwrap();
        assert!(jpeg.starts_with(&[0xFF, 0xD8]), "{name}: not a JPEG");

        let half = raw.decode(true).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(half.width, info.width.div_ceil(2), "{name}");
        assert_eq!(half.height, info.height.div_ceil(2), "{name}");
        assert_eq!(
            half.rgb.len(),
            half.width as usize * half.height as usize * 3
        );
        let mean = half.rgb.iter().map(|&v| u64::from(v)).sum::<u64>() / half.rgb.len() as u64;
        assert!(mean > 0 && mean < 65535, "{name}: mean {mean}");
    }
}

fn check_full_after_half(extension: &str) {
    let _turn = take_turn();
    let path = &samples(extension)[0];
    let mut raw = RawFile::open(path).unwrap();
    raw.decode(true).unwrap();
    let full = raw.decode(false).unwrap();
    assert_eq!(full.width, raw.info().width);
    assert_eq!(full.height, raw.info().height);
    assert_eq!(
        full.rgb.len(),
        full.width as usize * full.height as usize * 3
    );
    assert!(full.rgb.iter().any(|&v| v > 0));
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn cr3_samples_open_and_decode() {
    check_all("cr3");
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn raf_samples_open_and_decode() {
    check_all("raf");
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn one_file_decodes_at_half_then_full_size() {
    check_full_after_half("cr3");
    check_full_after_half("raf");
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn unlisted_thumb_is_no_preview() {
    let mut raw = RawFile::open(&samples("cr3")[0]).unwrap();
    assert!(matches!(raw.thumb(-1), Err(ImageError::NoPreview)));
    assert!(matches!(raw.thumb(999), Err(ImageError::NoPreview)));
}

#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn thumbs_can_be_read_after_decoding() {
    let _turn = take_turn();
    for extension in ["cr3", "raf"] {
        let mut raw = RawFile::open(&samples(extension)[0]).unwrap();
        let indexes: Vec<i32> = raw.info().thumbs.iter().map(|t| t.index).collect();
        let before: Vec<_> = indexes.iter().map(|&i| raw.thumb(i).unwrap()).collect();
        let decoded = raw.decode(true).unwrap();
        let after: Vec<_> = indexes.iter().map(|&i| raw.thumb(i).unwrap()).collect();
        assert!(before == after, "{extension}");
        assert!(raw.decode(true).unwrap() == decoded, "{extension}");
    }
}

/// As when a photo is still being copied into the folder.
#[test]
#[ignore = "needs CULLER_SAMPLES"]
fn cut_short_files_are_errors_not_garbage() {
    let _turn = take_turn();
    let dir = tempfile::tempdir().unwrap();
    for extension in ["cr3", "raf"] {
        let mut bytes = std::fs::read(&samples(extension)[0]).unwrap();
        bytes.truncate(bytes.len() / 10 * 9);
        let path = dir.path().join("cut").with_extension(extension);
        std::fs::write(&path, bytes).unwrap();
        let mut raw = RawFile::open(&path).unwrap();
        for attempt in 0..2 {
            let result = raw.decode(true);
            assert!(result.is_err(), "{extension}, attempt {attempt}");
        }
    }
}

#[test]
fn text_and_empty_files_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    let text = dir.path().join("text.cr3");
    std::fs::write(&text, "this is not a photo\n".repeat(500)).unwrap();
    let empty = dir.path().join("empty.cr3");
    std::fs::write(&empty, "").unwrap();

    assert!(matches!(
        RawFile::open(&text),
        Err(ImageError::Unsupported(_))
    ));
    assert!(RawFile::open(&empty).is_err());
}

#[test]
fn missing_file_is_an_io_error() {
    let dir = tempfile::tempdir().unwrap();
    let Err(ImageError::Io(err)) = RawFile::open(&dir.path().join("gone.cr3")) else {
        panic!("expected an I/O error");
    };
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
}
