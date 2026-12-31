//! Nonblocking asset reads and descriptor validation on Linux.
use std::{
    fs::File,
    io,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::Path,
};

/// Open an asset for reading without blocking if a FIFO replaced it after inspection.
pub fn open_asset(path: &Path) -> io::Result<File> {
    const O_NONBLOCK: i32 = if cfg!(any(target_arch = "mips", target_arch = "mips64")) {
        0x80
    } else if cfg!(target_arch = "sparc64") {
        0x4000
    } else {
        0x800
    };
    File::options()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
}

/// Check the open descriptor against the canonical path supplied by the host.
pub fn matches_open_path(file: &File, path: &Path) -> io::Result<bool> {
    let descriptor = Path::new("/proc/self/fd").join(file.as_raw_fd().to_string());
    Ok(descriptor.read_link()? == path)
}
