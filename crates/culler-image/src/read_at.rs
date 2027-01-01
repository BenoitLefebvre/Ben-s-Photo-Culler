//! Reading at a place in a file without moving the file's own place.

#[cfg(unix)]
pub(crate) use std::os::unix::fs::FileExt as ReadAt;

#[cfg(windows)]
pub(crate) trait ReadAt {
    fn read_exact_at(&self, bytes: &mut [u8], at: u64) -> std::io::Result<()>;
}

#[cfg(windows)]
impl ReadAt for std::fs::File {
    fn read_exact_at(&self, bytes: &mut [u8], at: u64) -> std::io::Result<()> {
        crate::windows::read_exact_at(self, bytes, at)
    }
}
