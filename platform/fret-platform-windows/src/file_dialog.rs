//! COM shell dialogs for a dedicated single-threaded apartment.
use std::path::{Path, PathBuf};
/// Operation requested from the native file chooser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Choose one existing file.
    OpenSingle,
    /// Choose one or more existing files.
    OpenMultiple,
    /// Choose an existing directory.
    PickFolder,
    /// Choose a destination for a new file.
    Save,
}

struct Request<'a> {
    kind: Kind,
    title: Option<&'a str>,
    default_name: Option<&'a str>,
    default_directory: Option<&'a Path>,
    filters: &'a [(String, String)],
}

/// Run a modal shell dialog on the calling STA worker. Each filter pairs a label
/// with a semicolon-separated wildcard pattern. Cancellation returns `Ok(None)`.
pub fn choose_paths(
    kind: Kind,
    title: Option<&str>,
    default_name: Option<&str>,
    default_directory: Option<&Path>,
    filters: &[(String, String)],
) -> Result<Option<Vec<PathBuf>>, String> {
    use winsafe::{self as w, co, prelude::*};
    fn show(dialog: &impl shell_IFileDialog, request: &Request<'_>) -> w::HrResult<bool> {
        use co::FOS;
        let common = FOS::FORCEFILESYSTEM | FOS::PATHMUSTEXIST;
        dialog.SetOptions(
            common
                | match request.kind {
                    Kind::OpenSingle => FOS::FILEMUSTEXIST,
                    Kind::OpenMultiple => FOS::FILEMUSTEXIST | FOS::ALLOWMULTISELECT,
                    Kind::PickFolder => FOS::FILEMUSTEXIST | FOS::PICKFOLDERS,
                    Kind::Save => FOS::OVERWRITEPROMPT,
                },
        )?;
        if let Some(title) = request.title {
            dialog.SetTitle(title)?;
        }
        if let Some(name) = request.default_name {
            dialog.SetFileName(name)?;
        }
        if let Some(dir) = request.default_directory {
            let folder = w::SHCreateItemFromParsingName::<w::IShellItem>(
                &dir.to_string_lossy(),
                None::<&w::IBindCtx>,
            )?;
            dialog.SetFolder(&folder)?;
        }
        if request.kind != Kind::PickFolder && !request.filters.is_empty() {
            dialog.SetFileTypes(request.filters)?;
        }
        dialog.Show(&w::HWND::NULL)
    }
    fn choose(request: &Request<'_>) -> w::HrResult<Option<Vec<PathBuf>>> {
        let _sta = w::CoInitializeEx(co::COINIT::APARTMENTTHREADED | co::COINIT::DISABLE_OLE1DDE)?;
        let path = |item: w::IShellItem| {
            item.GetDisplayName(co::SIGDN::FILESYSPATH)
                .map(std::path::PathBuf::from)
        };
        let server = co::CLSCTX::INPROC_SERVER;
        let item = if request.kind == Kind::Save {
            let dialog = w::CoCreateInstance::<w::IFileSaveDialog>(
                &co::CLSID::FileSaveDialog,
                None::<&w::IUnknown>,
                server,
            )?;
            if !show(&dialog, request)? {
                return Ok(None);
            }
            dialog.GetResult()?
        } else {
            let dialog = w::CoCreateInstance::<w::IFileOpenDialog>(
                &co::CLSID::FileOpenDialog,
                None::<&w::IUnknown>,
                server,
            )?;
            if !show(&dialog, request)? {
                return Ok(None);
            }
            if request.kind == Kind::OpenMultiple {
                return dialog
                    .GetResults()?
                    .iter()?
                    .map(|item| item.and_then(path))
                    .collect::<w::HrResult<Vec<_>>>()
                    .map(Some);
            }
            dialog.GetResult()?
        };
        Ok(Some(vec![path(item)?]))
    }
    choose(&Request {
        kind,
        title,
        default_name,
        default_directory,
        filters,
    })
    .map_err(|error| error.to_string())
}
