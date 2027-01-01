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

/// What a scan found out about `NAME.xmp`, for the photos called NAME.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SharedSidecar {
    /// There is none.
    #[default]
    None,
    /// It belongs to one of them, or to the only one.
    Known,
    /// It names a file type that none of them has.
    Unclear,
    /// This one cannot be read. It can have the rating of any of them.
    Unreadable(PathBuf),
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
    /// Size of all files in `paired` together.
    pub paired_size: u64,
    /// Modification time of `primary`.
    pub modified: SystemTime,
    /// When `primary` was created, if the drive keeps that.
    pub created: Option<SystemTime>,
    /// The local calendar day of `modified`, in days since the start of 1970. Set
    /// by the app, as this crate knows no time zones.
    pub modified_day: i64,
    pub sidecar: SidecarPath,
    pub shared_sidecar: SharedSidecar,
    pub xmp: XmpData,
    /// Capture time in seconds, once the metadata has been read. This is the
    /// right time: if the camera's clock has a correction, it is in here.
    pub captured: Option<i64>,
    /// How far into that second, in billionths. `None` if the file does not
    /// say, which is not the same as 0.
    pub captured_nanos: Option<u32>,
    /// Why the file cannot be shown.
    pub problem: Option<String>,
    /// A warning about the sidecar of a photo that may display normally.
    pub sidecar_problem: Option<String>,
}
