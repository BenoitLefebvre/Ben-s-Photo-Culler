use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FileKind {
    Raw,
    Jpeg,
    Heif,
    Png,
    Tiff,
    WebP,
    Gif,
    Bmp,
    Avif,
    Psd,
}

/// The kind of photo `path` names, judged by its extension alone.
pub fn kind_of(path: &Path) -> Option<FileKind> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "3fr" | "ari" | "arw" | "bay" | "cap" | "cr2" | "cr3" | "crw" | "dcr" | "dcs" | "dng"
        | "drf" | "eip" | "erf" | "fff" | "gpr" | "iiq" | "k25" | "kdc" | "mef" | "mos" | "mrw"
        | "nef" | "nrw" | "orf" | "pef" | "ptx" | "pxn" | "raf" | "raw" | "rw2" | "rwl" | "rwz"
        | "sr2" | "srf" | "srw" | "x3f" => FileKind::Raw,
        "jpg" | "jpeg" | "jpe" => FileKind::Jpeg,
        "heic" | "heif" | "hif" => FileKind::Heif,
        "png" => FileKind::Png,
        "tif" | "tiff" => FileKind::Tiff,
        "webp" => FileKind::WebP,
        "gif" => FileKind::Gif,
        "bmp" => FileKind::Bmp,
        "avif" => FileKind::Avif,
        "psd" | "psb" => FileKind::Psd,
        _ => return None,
    })
}
