use std::{collections::BTreeMap, path::PathBuf};

use fret_core::{DispatchOptions, InputEvent, NodeId, UiTree, input::FileMetadata};

use super::BrowserCoordinates;

/// Browser metadata. The declared MIME type is informational, core validates extensions.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BrowserFileMeta {
    /// File name exposed by the browser.
    pub name: String,
    /// Browser-reported media type, possibly empty.
    pub mime_type: String,
    /// Reported file size in bytes.
    pub size_bytes: u64,
}

impl BrowserFileMeta {
    /// Describe a file before its contents are available.
    pub fn new(name: impl Into<String>, mime_type: impl Into<String>, size_bytes: u64) -> Self {
        Self {
            name: name.into(),
            mime_type: mime_type.into(),
            size_bytes,
        }
    }

    /// Strip both kinds of path separator, regardless of the compilation platform.
    fn virtual_path(&self) -> PathBuf {
        let name = self.name.rsplit(['/', '\\']).next().unwrap_or_default();
        if matches!(name.trim(), "" | "." | "..") || name.contains([':', '\0']) {
            // Keep an invalid entry in the batch so core rejects the entire offer.
            return PathBuf::new();
        }
        PathBuf::from(name)
    }
}

/// Feedback to request from the browser's drag session.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum BrowserDropEffect {
    /// Reject the current target.
    #[default]
    None,
    /// Offer to copy files into the target.
    Copy,
}

/// Local to one canvas and never reused, even after clearing retained handles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BrowserDropHandleId(u64);

/// DOM response to a file drag or drop.
#[derive(Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct BrowserFileDropResult {
    /// Whether the event handler should cancel the browser default.
    pub prevent_default: bool,
    /// Cursor feedback for this event.
    pub drop_effect: BrowserDropEffect,
    /// Same order as the paths in the core drop action, including duplicate names.
    pub accepted_handles: Vec<BrowserDropHandleId>,
}

impl BrowserFileDropResult {
    fn verdict(accepted: bool, recognized_file: bool) -> Self {
        Self {
            prevent_default: recognized_file,
            drop_effect: if accepted {
                BrowserDropEffect::Copy
            } else {
                BrowserDropEffect::None
            },
            accepted_handles: Vec::new(),
        }
    }
}

/// Per-canvas drag state. Use `BrowserFileDrop<web_sys::File>` in a browser host.
#[derive(Debug)]
pub struct BrowserFileDrop<F = BrowserFileMeta> {
    depth: usize,
    last_id: u64,
    protected_target: Option<NodeId>,
    files: BTreeMap<BrowserDropHandleId, F>,
}

impl<F> Default for BrowserFileDrop<F> {
    fn default() -> Self {
        Self {
            depth: 0,
            last_id: 0,
            protected_target: None,
            files: BTreeMap::new(),
        }
    }
}

impl<F> BrowserFileDrop<F> {
    /// Reject larger batches atomically. Older unclaimed handles expire in FIFO order.
    pub const CAPACITY: usize = 256;

    /// Claim a retained file handle once.
    pub fn take_file(&mut self, id: BrowserDropHandleId) -> Option<F> {
        self.files.remove(&id)
    }

    /// Releases all unclaimed handles and cancels any drag over this surface.
    pub fn clear(&mut self, tree: &mut UiTree, root: NodeId) {
        self.files.clear();
        self.cancel_hover(tree, root);
    }

    fn cancel_hover(&mut self, tree: &mut UiTree, root: NodeId) {
        self.depth = 0;
        self.protected_target = None;
        let _ = tree.dispatch(root, InputEvent::ExternalFileLeave, Default::default());
    }

    /// Enter a nested drag target and update hover feedback.
    pub fn drag_enter(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        coordinates: BrowserCoordinates,
        client: [f32; 2],
        files: &[BrowserFileMeta],
    ) -> BrowserFileDropResult {
        self.depth = self.depth.saturating_add(1);
        self.drag_over(tree, root, coordinates, client, files)
    }

    /// Recompute acceptance at a viewport client position.
    pub fn drag_over(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        coordinates: BrowserCoordinates,
        client: [f32; 2],
        files: &[BrowserFileMeta],
    ) -> BrowserFileDropResult {
        self.depth = self.depth.max(1);
        let point = coordinates.canvas_point(client);
        if files.is_empty()
            || files.len() > Self::CAPACITY
            || !point.into_iter().all(f32::is_finite)
        {
            self.protected_target = None;
            let _ = tree.dispatch(root, InputEvent::ExternalFileLeave, Default::default());
            return BrowserFileDropResult {
                prevent_default: !files.is_empty(),
                ..Default::default()
            };
        }
        self.protected_target = None;
        let (paths, metadata) = payload(files.iter());
        let response = tree.dispatch(
            root,
            InputEvent::ExternalFileHover { paths, point },
            DispatchOptions::default().with_file_metadata(&metadata),
        );
        BrowserFileDropResult::verdict(
            response.target.is_some_and(|target| {
                tree.state_attr(target, "data-drop-rejected") != Some("true")
            }),
            true,
        )
    }

    /// Protected drag stores expose the Files type but withhold names until drop.
    pub fn protected_hover(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        coordinates: BrowserCoordinates,
        client: [f32; 2],
        entering: bool,
    ) -> BrowserFileDropResult {
        if entering {
            self.depth = self.depth.saturating_add(1);
        }
        self.depth = self.depth.max(1);
        let point = coordinates.canvas_point(client);
        let target = tree
            .external_file_target(root, point)
            .filter(|_| tree.accepts_external_files(root, point, &[], &[]));
        if self.protected_target != target {
            if self.protected_target.is_some() || target.is_none() {
                let _ = tree.dispatch(root, InputEvent::ExternalFileLeave, Default::default());
            }
            self.protected_target = target;
        }
        BrowserFileDropResult::verdict(target.is_some(), true)
    }

    /// Leave a nested target and clear hover when the last target exits.
    pub fn drag_leave(&mut self, tree: &mut UiTree, root: NodeId) {
        if self.depth == 0 {
            return;
        }
        self.depth -= 1;
        if self.depth == 0 {
            self.cancel_hover(tree, root);
        }
    }

    /// Deliver a batch of files and retain handles for accepted drops.
    pub fn drop_files(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        coordinates: BrowserCoordinates,
        client: [f32; 2],
        files: Vec<(BrowserFileMeta, F)>,
    ) -> BrowserFileDropResult {
        self.depth = 0;
        let point = coordinates.canvas_point(client);
        if files.is_empty()
            || files.len() > Self::CAPACITY
            || !point.into_iter().all(f32::is_finite)
            || self.last_id.checked_add(files.len() as u64).is_none()
        {
            self.cancel_hover(tree, root);
            return BrowserFileDropResult {
                prevent_default: !files.is_empty(),
                ..Default::default()
            };
        }
        self.protected_target = None;
        let (paths, metadata) = payload(files.iter().map(|(meta, _)| meta));
        let response = tree.dispatch(
            root,
            InputEvent::ExternalFileDrop { paths, point },
            DispatchOptions::default().with_file_metadata(&metadata),
        );
        let accepted = response.target.is_some();
        let mut result = BrowserFileDropResult::verdict(accepted, true);
        if accepted {
            for (_, file) in files {
                if self.files.len() == Self::CAPACITY {
                    self.files.pop_first();
                }
                self.last_id += 1;
                let id = BrowserDropHandleId(self.last_id);
                self.files.insert(id, file);
                result.accepted_handles.push(id);
            }
        }
        result
    }
}

fn payload<'a>(
    files: impl Iterator<Item = &'a BrowserFileMeta>,
) -> (Vec<PathBuf>, Vec<FileMetadata>) {
    files
        .map(|file| (file.virtual_path(), FileMetadata::Regular(file.size_bytes)))
        .unzip()
}

#[cfg(all(
    target_arch = "wasm32",
    any(feature = "backend-cpu", feature = "backend-wgpu")
))]
impl BrowserFileDrop<web_sys::File> {
    /// Call synchronously on the canvas for dragenter, dragover, dragleave and drop.
    pub fn drag_event(
        &mut self,
        tree: &mut UiTree,
        root: NodeId,
        coordinates: BrowserCoordinates,
        event: &web_sys::DragEvent,
    ) -> BrowserFileDropResult {
        let kind = event.type_();
        if kind == "dragleave" {
            self.drag_leave(tree, root);
            return BrowserFileDropResult::default();
        }
        if !matches!(kind.as_str(), "dragenter" | "dragover" | "drop") {
            return BrowserFileDropResult::default();
        }
        let Some(transfer) = event.data_transfer() else {
            self.cancel_hover(tree, root);
            return BrowserFileDropResult::default();
        };
        let list = transfer.files();
        let count = list.as_ref().map_or(0, web_sys::FileList::length);
        if count == 0
            && !transfer
                .types()
                .iter()
                .any(|ty| ty.as_string().as_deref() == Some("Files"))
        {
            if self.depth != 0 {
                self.cancel_hover(tree, root);
            }
            return BrowserFileDropResult::default();
        }
        let client = [event.client_x() as f32, event.client_y() as f32];
        let mut metadata = Vec::new();
        let mut handles = Vec::new();
        if count as usize <= Self::CAPACITY
            && let Some(list) = list
        {
            for index in 0..count {
                let Some(file) = list.item(index) else {
                    break;
                };
                metadata.push(BrowserFileMeta::new(
                    file.name(),
                    file.type_(),
                    file.size() as u64,
                ));
                if kind == "drop" {
                    handles.push(file);
                }
            }
        }
        let result = if metadata.len() != count as usize {
            self.cancel_hover(tree, root);
            BrowserFileDropResult {
                prevent_default: true,
                ..Default::default()
            }
        } else if kind == "drop" {
            self.drop_files(
                tree,
                root,
                coordinates,
                client,
                metadata.into_iter().zip(handles).collect(),
            )
        } else if count == 0 {
            self.protected_hover(tree, root, coordinates, client, kind == "dragenter")
        } else if kind == "dragenter" {
            self.drag_enter(tree, root, coordinates, client, &metadata)
        } else {
            self.drag_over(tree, root, coordinates, client, &metadata)
        };
        transfer.set_drop_effect(match result.drop_effect {
            BrowserDropEffect::Copy => "copy",
            BrowserDropEffect::None => "none",
        });
        if result.prevent_default {
            event.prevent_default();
        }
        result
    }
}
