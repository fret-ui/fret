use std::path::{Path, PathBuf};

use crate::semantics::LiveRegion;
use crate::{
    ChangeSource, CueTrigger, EventKind, NodeId, PseudoState, SeatId, UiTree,
    behaviors::Interaction,
};

use super::hover::FilteredHoverTarget;
use super::{DragKindId, HitFilter, InputResponse, UiAction};

/// Optional host observation for one external path. The runtime never opens files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileMetadata {
    /// The platform did not provide metadata.
    Unknown,
    /// A regular file with the given size in bytes.
    Regular(u64),
    /// A directory or other non-regular entry.
    NonFile,
}

#[derive(Clone)]
pub(super) struct FileHover {
    pub(super) root: NodeId,
    point: [f32; 2],
    target: Option<NodeId>,
    filtered: bool,
    paths: std::sync::Arc<[PathBuf]>,
    metadata: std::sync::Arc<[FileMetadata]>,
    rejected: bool,
}

impl std::fmt::Debug for FileHover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileHover")
            .field("root", &self.root)
            .field("target", &self.target)
            .field("count", &self.paths.len())
            .field("rejected", &self.rejected)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct DeferredFileHover {
    root: NodeId,
    point: [f32; 2],
    hit: Option<FilteredHoverTarget>,
}

impl UiTree {
    pub(super) fn hover_external_files(
        &mut self,
        root: NodeId,
        point: [f32; 2],
        paths: &[PathBuf],
        metadata: &[FileMetadata],
        filter: Option<&HitFilter<'_>>,
    ) -> InputResponse {
        if paths.is_empty() || self.kind(root).is_none() || !point.into_iter().all(f32::is_finite) {
            return self.leave_external_files(root);
        }
        let target = self.file_target(root, point, filter);
        self.set_file_hover(Some(FileHover {
            root,
            point,
            target,
            filtered: filter.is_some(),
            paths: self
                .input
                .file_hover
                .as_ref()
                .filter(|over| {
                    // Path equality ignores trailing separators, which affect file eligibility.
                    over.paths
                        .iter()
                        .map(|path| path.as_os_str())
                        .eq(paths.iter().map(|path| path.as_os_str()))
                })
                .map_or_else(|| paths.into(), |over| over.paths.clone()),
            metadata: self
                .input
                .file_hover
                .as_ref()
                .filter(|over| over.metadata.as_ref() == metadata)
                .map_or_else(|| metadata.into(), |over| over.metadata.clone()),
            rejected: false,
        }));
        InputResponse::routed(target, false)
    }

    pub(super) fn drop_external_files(
        &mut self,
        root: NodeId,
        point: [f32; 2],
        paths: Vec<PathBuf>,
        metadata: &[FileMetadata],
        filter: Option<&HitFilter<'_>>,
    ) -> InputResponse {
        self.leave_external_files(root);
        let target = (!paths.is_empty())
            .then(|| self.file_target(root, point, filter))
            .flatten();
        if let Some(target) = target {
            if !self.accepts_files(target, &paths, metadata) {
                self.announce(root, "File drop rejected", LiveRegion::Polite);
                return InputResponse::routed(None, false);
            }
            self.announce(root, "Files dropped", LiveRegion::Polite);
            self.emit_action(UiAction::ExternalFileDrop {
                target,
                paths,
                surface: self.surface_origin(root),
            });
            let _ = self.trigger(target, &EventKind::Drop, ChangeSource::Mouse);
            let _ = self.emit_cue(
                target,
                CueTrigger::Drop,
                ChangeSource::Mouse,
                SeatId::PRIMARY,
                point,
            );
        }
        InputResponse::routed(target, false)
    }

    pub(crate) fn leave_external_files(&mut self, root: NodeId) -> InputResponse {
        let target = self
            .input
            .file_hover
            .as_ref()
            .filter(|hover| hover.root == root)
            .map(|hover| hover.target);
        if target.is_some() {
            self.set_file_hover(None);
        }
        InputResponse::routed(target.flatten(), false)
    }

    pub(super) fn reconcile_file_hover(&mut self, root: NodeId, filter: Option<&HitFilter<'_>>) {
        let Some(mut over) = self
            .input
            .file_hover
            .clone()
            .filter(|over| over.root == root)
        else {
            return;
        };
        if let Some(sample) = self
            .input
            .deferred_file_hover
            .filter(|sample| filter.is_none() && sample.root == root && sample.point == over.point)
        {
            over.target = sample.hit.and_then(|hit| {
                let node = hit.resolve(self, over.point)?;
                self.drop_target_from_hit(
                    root,
                    self.event_seat(),
                    node,
                    over.point,
                    DragKindId::EXTERNAL_FILES,
                    |_, _, _| true,
                )
                .map(|(target, _)| target)
            });
            over.filtered = true;
        } else if over.filtered && filter.is_none() {
            over.target = over.target.filter(|&id| {
                self.can_interact_in(root, id, Interaction::Pointer)
                    && self
                        .drop_target(id)
                        .is_some_and(|zone| zone.accepts.contains(&DragKindId::EXTERNAL_FILES))
            });
        } else {
            over.target = self.file_target(root, over.point, filter);
            over.filtered = filter.is_some();
        }
        self.set_file_hover(Some(over));
    }

    pub(super) fn sample_deferred_file_hover(&mut self, root: NodeId, filter: &HitFilter<'_>) {
        if let Some(over) = self
            .input
            .file_hover
            .as_ref()
            .filter(|over| over.root == root)
        {
            let hit = self
                .layer_hit::<false>(root, self.event_seat(), over.point, Some(filter))
                .0
                .and_then(|node| FilteredHoverTarget::sample(self, node, over.point));
            self.input.deferred_file_hover = Some(DeferredFileHover {
                root,
                point: over.point,
                hit,
            });
        }
    }

    pub(super) fn clear_file_hover_in(&mut self, contains: impl Fn(&Self, NodeId) -> bool) {
        if let Some(mut hover) = self.input.file_hover.clone() {
            if contains(self, hover.root) {
                self.set_file_hover(None);
            } else if hover.target.is_some_and(|target| contains(self, target)) {
                hover.target = None;
                self.set_file_hover(Some(hover));
            }
        }
    }

    /// Probes the current receiver without updating hover, emitting actions or announcing a drop.
    pub fn external_file_target(&self, root: NodeId, point: [f32; 2]) -> Option<NodeId> {
        if self.kind(root).is_none() || !point.into_iter().all(f32::is_finite) {
            return None;
        }
        self.file_target(root, point, None)
    }

    fn file_target(
        &self,
        root: NodeId,
        point: [f32; 2],
        filter: Option<&HitFilter<'_>>,
    ) -> Option<NodeId> {
        self.drop_target_at(
            root,
            point,
            DragKindId::EXTERNAL_FILES,
            filter,
            |_, _, _| true,
        )
        .map(|(target, _)| target)
    }

    fn accepts_files(&self, target: NodeId, paths: &[PathBuf], metadata: &[FileMetadata]) -> bool {
        if paths.len() > 1 && self.state_attr(target, "data-multiple") == Some("false")
            || self
                .state_attr(target, "data-max-files")
                .and_then(|n| n.parse::<u64>().ok())
                .is_some_and(|limit| paths.len() as u64 > limit)
        {
            return false;
        }
        let max_size = self
            .state_attr(target, "data-max-file-size")
            .and_then(|s| s.parse::<u64>().ok());
        let accept = self
            .state_attr(target, "data-accept")
            .filter(|s| !s.trim().is_empty());
        if !metadata.is_empty() && metadata.len() != paths.len() {
            return false;
        }
        paths.iter().enumerate().all(|(index, path)| {
            match metadata
                .get(index)
                .copied()
                .unwrap_or(FileMetadata::Unknown)
            {
                FileMetadata::NonFile => return false,
                FileMetadata::Unknown if max_size.is_some() => return false,
                FileMetadata::Regular(size) if max_size.is_some_and(|max| size > max) => {
                    return false;
                }
                _ => {}
            }
            let Some(name) = path.file_name() else {
                return false;
            };
            let raw = path.as_os_str().as_encoded_bytes();
            if !raw.ends_with(name.as_encoded_bytes()) || raw.ends_with(b"\\") {
                return false;
            }
            let Some(name) = name.to_str() else {
                return accept.is_none();
            };
            if name.trim().is_empty()
                || name
                    .rsplit_once('.')
                    .is_some_and(|(stem, _)| stem.trim_matches('.').trim().is_empty())
            {
                return false;
            }
            let Some(accept) = accept else {
                return true;
            };
            accept.split(',').map(str::trim).any(|rule| {
                let extension = rule
                    .strip_prefix('*')
                    .unwrap_or(rule)
                    .trim_start_matches('.');
                !extension.is_empty()
                    && name.len() > extension.len() + 1
                    && name
                        .get(name.len() - extension.len() - 1..)
                        .and_then(|suffix| suffix.strip_prefix('.'))
                        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(extension))
            })
        })
    }

    fn set_file_hover(&mut self, mut hover: Option<FileHover>) {
        if let Some(over) = &mut hover {
            over.rejected = over
                .target
                .is_some_and(|node| !self.accepts_files(node, &over.paths, &over.metadata));
        }
        let old = std::mem::replace(&mut self.input.file_hover, hover);
        let status = |over: &FileHover| Some((over.target?, over.rejected, over.root));
        let previous = old.as_ref().and_then(status);
        let next = self.input.file_hover.as_ref().and_then(status);
        if previous == next {
            return;
        }
        self.update_drop_highlight(previous.map(|v| v.0), next.map(|v| v.0));
        let channel = self.intern_state_attr_channel("external-file-hover");
        if let Some((node, true, _)) = previous {
            self.clear_state_attr_channel(node, channel);
        }
        if let Some((node, rejected, root)) = next {
            if rejected {
                self.set_state_attr(node, channel, "data-drop-rejected", Some("true"));
                self.set_state_attr(node, channel, "data-invalid", Some("true"));
            }
            self.announce(
                root,
                if rejected {
                    "File drop rejected"
                } else {
                    "Release to drop files"
                },
                LiveRegion::Polite,
            );
        }
    }

    pub(super) fn update_drop_highlight(&mut self, old: Option<NodeId>, new: Option<NodeId>) {
        if old != new {
            let file_target = self
                .input
                .file_hover
                .as_ref()
                .and_then(|hover| hover.target);
            for id in [old, new].into_iter().flatten() {
                let over = file_target == Some(id) || self.has_transfer_over(id);
                self.set_pseudo_state(id, PseudoState::DRAG_OVER, over);
            }
        }
    }
}

pub(super) mod paths {
    use std::borrow::Cow;

    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

    use super::{Path, PathBuf};

    #[derive(Serialize, Deserialize)]
    enum EncodedPath<'a> {
        Utf8(Cow<'a, str>),
        Unix(Cow<'a, [u8]>),
        Windows(Vec<u16>),
    }

    impl<'a> EncodedPath<'a> {
        fn from_path(path: &'a Path) -> Self {
            if let Some(text) = path.to_str() {
                return Self::Utf8(Cow::Borrowed(text));
            }
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                Self::Unix(Cow::Borrowed(path.as_os_str().as_bytes()))
            }
            #[cfg(windows)]
            {
                use std::os::windows::ffi::OsStrExt;
                Self::Windows(path.as_os_str().encode_wide().collect())
            }
            #[cfg(not(any(unix, windows)))]
            Self::Utf8(path.to_string_lossy())
        }

        fn into_path(self) -> Option<PathBuf> {
            #[cfg(any(unix, windows))]
            use std::ffi::OsString;

            match self {
                Self::Utf8(text) => Some(PathBuf::from(text.into_owned())),
                #[cfg(unix)]
                Self::Unix(bytes) => {
                    use std::os::unix::ffi::OsStringExt;
                    Some(PathBuf::from(OsString::from_vec(bytes.into_owned())))
                }
                #[cfg(windows)]
                Self::Windows(wide) => {
                    use std::os::windows::ffi::OsStringExt;
                    Some(PathBuf::from(OsString::from_wide(&wide)))
                }
                _ => None,
            }
        }
    }

    pub fn serialize<S: Serializer>(paths: &[PathBuf], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(paths.iter().map(|path| EncodedPath::from_path(path)))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<PathBuf>, D::Error> {
        Vec::<EncodedPath>::deserialize(deserializer)?
            .into_iter()
            .map(|path| {
                path.into_path()
                    .ok_or_else(|| Error::custom("file path uses a foreign OS encoding"))
            })
            .collect()
    }
}
