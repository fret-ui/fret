//! Windows filesystem helpers that isolate audited Win32/NT status checks from `fret-host`.

use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::Path;

use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ, FILE_SHARE_MODE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::core::PCWSTR;

/// NT kernel status returned when opening a file whose deletion has been requested while another
/// handle is still closing (`Win32` folds this into `ERROR_ACCESS_DENIED`).
const STATUS_DELETE_PENDING: i32 = 0xC000_0056_u32 as i32;
const FACILITY_WIN32_MASK: u32 = 0xFFFF_0000;
const FACILITY_WIN32_PREFIX: u32 = 0x8007_0000;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlGetLastNtStatus() -> i32;
}

/// Compare native file creation timestamps without converting them to wall-clock time.
pub fn same_creation_time(expected: &std::fs::Metadata, actual: &std::fs::Metadata) -> bool {
    expected.creation_time() == actual.creation_time()
}

/// An opened regular asset file paired with open handles to every ancestor directory under its
/// confined root so directory renames cannot escape the verified path during readback.
#[derive(Debug)]
pub struct PinnedAssetFile {
    file: File,
    _parents: Vec<File>,
}

impl PinnedAssetFile {
    /// Returns the opened asset file handle while keeping ancestor directory pins alive.
    #[must_use]
    pub fn file(&self) -> &File {
        &self.file
    }

    /// Returns the number of pinned ancestor directory handles kept open under the confined root.
    #[must_use]
    pub fn pinned_ancestor_count(&self) -> usize {
        self._parents.len()
    }
}

/// Opens `path` under `root` while pinning every ancestor directory up to `root`, refusing
/// reparse points and device files, and distinguishing transient `STATUS_DELETE_PENDING` from
/// genuine ACL `ERROR_ACCESS_DENIED`.
pub fn open_pinned_asset(root: &Path, path: &Path) -> io::Result<PinnedAssetFile> {
    let parent = path
        .parent()
        .filter(|parent| parent.starts_with(root))
        .ok_or_else(changed_during_read)?;
    let ancestors: Vec<_> = parent
        .ancestors()
        .take_while(|ancestor| ancestor.starts_with(root))
        .collect();
    let mut parents = Vec::with_capacity(ancestors.len());
    for ancestor in ancestors.into_iter().rev() {
        let directory = open_raw_file(
            ancestor,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        )?;
        let metadata = directory.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(changed_during_read());
        }
        parents.push(directory);
    }

    let file = open_raw_file(path, FILE_SHARE_READ, FILE_FLAG_OPEN_REPARSE_POINT)?;
    let attributes = file.metadata()?.file_attributes();
    if attributes & (FILE_ATTRIBUTE_REPARSE_POINT.0 | FILE_ATTRIBUTE_DEVICE.0) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular asset file",
        ));
    }

    Ok(PinnedAssetFile {
        file,
        _parents: parents,
    })
}

fn open_raw_file(
    path: &Path,
    share_mode: FILE_SHARE_MODE,
    flags: FILE_FLAGS_AND_ATTRIBUTES,
) -> io::Result<File> {
    let mut wide = Vec::with_capacity(path.as_os_str().len() + 1);
    for unit in path.as_os_str().encode_wide() {
        if unit == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "asset path contains an interior NUL character",
            ));
        }
        wide.push(unit);
    }
    wide.push(0);

    // SAFETY: `wide` is NUL-terminated UTF-16 valid for the duration of `CreateFileW`.
    let opened = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_GENERIC_READ.0,
            share_mode,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    };
    match opened {
        Ok(handle) => {
            // SAFETY: `CreateFileW` returned a fresh valid kernel file handle owned exclusively
            // by this call; transferring it into `OwnedHandle` guarantees RAII `CloseHandle`.
            let owned = unsafe { OwnedHandle::from_raw_handle(handle.0) };
            Ok(File::from(owned))
        }
        Err(error) => {
            // Read the thread's last NT status immediately before any other Win32 call so
            // `STATUS_DELETE_PENDING` (transient unlink race) is separated from true ACL denial.
            // SAFETY: `RtlGetLastNtStatus` reads the current thread's TEB `LastStatusValue`.
            let nt_status = unsafe { RtlGetLastNtStatus() };
            if error.code() == ERROR_ACCESS_DENIED.to_hresult()
                && nt_status == STATUS_DELETE_PENDING
            {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "asset is pending deletion",
                ));
            }
            Err(hresult_to_io_error(error))
        }
    }
}

fn hresult_to_io_error(error: windows::core::Error) -> io::Error {
    let raw = error.code().0 as u32;
    if (raw & FACILITY_WIN32_MASK) == FACILITY_WIN32_PREFIX {
        io::Error::from_raw_os_error((raw & 0xFFFF) as i32)
    } else {
        io::Error::other(error.to_string())
    }
}

fn changed_during_read() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "asset changed during read")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, OpenOptions};
    use std::io::Read;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };

    #[test]
    fn open_pinned_asset_maps_kernel_delete_pending_to_interrupted() {
        let base = std::env::temp_dir().join(format!(
            "fret-platform-win-fs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let root = base.canonicalize().unwrap();
        let path = root.join("pending.fret");
        fs::write(&path, b"hello").unwrap();

        // Sanity check: regular open succeeds and reads exact contents.
        {
            let pinned = open_pinned_asset(&root, &path).unwrap();
            let mut text = String::new();
            pinned
                .file()
                .try_clone()
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            assert_eq!(text, "hello");
        }

        // Hold an open handle with `DELETE` access and set classic non-POSIX `FileDispositionInfo`
        // so NTFS places the file into genuine kernel `STATUS_DELETE_PENDING` until `holder` drops.
        const SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
        let holder = OpenOptions::new()
            .access_mode(FILE_GENERIC_READ.0 | DELETE.0)
            .share_mode(SHARE_ALL)
            .open(&path)
            .unwrap();
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: `holder` is a valid file handle and `info` has the exact layout expected by
        // `FileDispositionInfo`.
        unsafe {
            SetFileInformationByHandle(
                HANDLE(holder.as_raw_handle()),
                FileDispositionInfo,
                std::ptr::from_ref(&info).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        }
        .unwrap();

        let std_err = File::open(&path).unwrap_err();
        assert_eq!(std_err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(std_err.raw_os_error(), Some(ERROR_ACCESS_DENIED.0 as i32));

        let pinned_err = open_pinned_asset(&root, &path).unwrap_err();
        assert_eq!(pinned_err.kind(), io::ErrorKind::Interrupted);

        drop(holder);
        let gone_err = open_pinned_asset(&root, &path).unwrap_err();
        assert_eq!(gone_err.kind(), io::ErrorKind::NotFound);

        let _ = fs::remove_dir_all(&base);
    }
}
