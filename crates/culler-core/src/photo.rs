use std::path::PathBuf;
use std::time::SystemTime;

use culler_xmp::XmpData;

use crate::FileKind;

/// Identifies a photo within one scan.
#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct PhotoId(pub u32);

/// Where a photo's sidecar is, or where a new one belongs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarPath {
    pub path: PathBuf,
    pub exists: bool,
}

/// What a scan found out about `NAME.xmp`, for several photos called NAME.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SharedSidecar {
    /// There is none, or only one photo has this name.
    #[default]
    None,
    /// It belongs to one of them.
    Known,
    /// It cannot be read, or names a file type that none of them has.
    Unclear,
}

/// One cell of the grid: a file, together with the files paired to it.
#[derive(Debug, Clone, PartialEq)]
pub struct Photo {
    pub id: PhotoId,
    /// The file that is displayed. Of a pair, the RAW.
    pub primary: PathBuf,
    /// The JPEG and HEIF files rated together with `primary`.
    pub paired: Vec<PathBuf>,
    pub kind: FileKind,
    /// Size of `primary` in bytes.
    pub size: u64,
    /// Modification time of `primary`.
    pub modified: SystemTime,
    pub sidecar: SidecarPath,
    pub shared_sidecar: SharedSidecar,
    pub xmp: XmpData,
    /// Capture time in seconds, once the metadata has been read.
    pub captured: Option<i64>,
    /// Why the file cannot be shown.
    pub problem: Option<String>,
    /// A warning about the sidecar of a photo that may display normally.
    pub sidecar_problem: Option<String>,
}
