//! Synchronous AppKit file and folder panels.
use std::path::{Path, PathBuf};

use objc2::{MainThreadMarker, rc::autoreleasepool};
use objc2_app_kit::{NSModalResponseCancel, NSModalResponseOK, NSOpenPanel, NSSavePanel};
use objc2_foundation::{NSArray, NSString, NSURL};

/// Selection mode for a native panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Choose one existing file.
    OpenSingle,
    /// Choose one or more existing files.
    OpenMultiple,
    /// Select a destination filename.
    Save,
    /// Choose one directory, ignoring extension filters.
    PickFolder,
}

/// Result of a modal panel invocation.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Local paths accepted by the user.
    Selected(Vec<PathBuf>),
    /// The user dismissed the panel.
    Cancelled,
    /// The calling thread cannot present a panel.
    Unavailable,
    /// The panel failed or a file URL could not be converted.
    Error(String),
}

/// Run a panel on the main thread with optional defaults and bare file extensions.
/// The modal loop can dispatch application events before this call returns.
pub fn run_panel(
    kind: Kind,
    title: Option<&str>,
    default_name: Option<&str>,
    default_directory: Option<&Path>,
    extensions: &[&str],
) -> Outcome {
    let Some(mtm) = MainThreadMarker::new() else {
        return Outcome::Unavailable;
    };
    autoreleasepool(|_| {
        let open = (kind != Kind::Save).then(|| NSOpenPanel::openPanel(mtm));
        let save;
        let panel: &NSSavePanel = if let Some(chooser) = &open {
            let folder = kind == Kind::PickFolder;
            chooser.setCanChooseFiles(!folder);
            chooser.setCanChooseDirectories(folder);
            chooser.setAllowsMultipleSelection(kind == Kind::OpenMultiple);
            chooser
        } else {
            save = NSSavePanel::savePanel(mtm);
            &save
        };
        if let Some(title) = title {
            panel.setTitle(Some(&NSString::from_str(title)));
        }
        if let Some(name) = default_name {
            panel.setNameFieldStringValue(&NSString::from_str(name));
        }
        if let Some(dir) = default_directory {
            let Some(url) = NSURL::from_path(dir, true, None) else {
                return Outcome::Error("Invalid file panel directory".into());
            };
            panel.setDirectoryURL(Some(&url));
        }
        if !extensions.is_empty() && kind != Kind::PickFolder {
            let extensions: Vec<_> = extensions.iter().map(|s| NSString::from_str(s)).collect();
            // AppKit's extension API avoids a dependency on UniformTypeIdentifiers.
            #[allow(deprecated)]
            panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&extensions)));
        }
        let response = panel.runModal();
        if response == NSModalResponseCancel {
            return Outcome::Cancelled;
        }
        if response != NSModalResponseOK {
            return Outcome::Error("AppKit panel failed".into());
        }
        let paths = if let Some(chooser) = &open {
            chooser
                .URLs()
                .iter()
                .map(|url| url.to_file_path())
                .collect::<Option<Vec<_>>>()
        } else {
            panel
                .URL()
                .and_then(|url| url.to_file_path())
                .map(|path| vec![path])
        };
        paths
            .map(Outcome::Selected)
            .unwrap_or_else(|| Outcome::Error("Invalid file URL".into()))
    })
}

#[test]
fn a_worker_cannot_present_a_modal_panel() {
    assert_eq!(
        run_panel(Kind::OpenSingle, None, None, None, &[]),
        Outcome::Unavailable
    );
}
