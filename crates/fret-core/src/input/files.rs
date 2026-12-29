use std::path::{Path, PathBuf};

use crate::semantics::LiveRegion;
use crate::{
    ChangeSource, CueTrigger, EventKind, NodeId, PseudoState, SeatId, UiTree,
    behaviors::Interaction,
};

use super::hover::FilteredHoverTarget;
use super::{DragKindId, HitFilter, InputResponse, ReconcileScope, UiAction};

/// Metadata supplied before the host requests any drag payload.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExternalDragOffer {
    mime_types: smallvec::SmallVec<[smol_str::SmolStr; 4]>,
    file_count: Option<usize>,
}

impl ExternalDragOffer {
    /// Creates an empty offer with unknown file count.
    pub fn new() -> Self {
        Self::default()
    }
    /// Keeps the first 32 distinct valid representations of at most 255 bytes each.
    #[must_use]
    pub fn with_mime(mut self, mime: impl AsRef<str>) -> Self {
        let mime = mime.as_ref();
        if self.mime_types.len() < 32
            && mime.len() <= 255
            && matches!(parse_mime_rule(mime), Some(MimeRule::Exact(..)))
            && !self
                .mime_types
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(mime.trim()))
        {
            self.mime_types.push(mime.trim().into());
        }
        self
    }
    /// Records a known file count for early policy checks.
    #[must_use]
    pub fn with_file_count(mut self, count: usize) -> Self {
        self.file_count = Some(count);
        self
    }
    /// Returns the original advertised type strings.
    pub fn mime_types(&self) -> &[smol_str::SmolStr] {
        &self.mime_types
    }
    /// Returns the known count, if supplied.
    pub fn file_count(&self) -> Option<usize> {
        self.file_count
    }
}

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

    pub(super) fn reconcile_file_target(&mut self, scope: ReconcileScope) {
        let Some(hover) = &self.input.file_hover else {
            return;
        };
        // Keep the offer and its filtered position when only the receiver is lost.
        if scope.targets(self, hover.root)
            || scope == ReconcileScope::Unavailable && !self.is_available(hover.root)
        {
            self.set_file_hover(None);
        } else if hover
            .target
            .is_some_and(|node| scope.rejects_pointer(self, hover.root, SeatId::PRIMARY, node))
        {
            let mut over = hover.clone();
            over.target = None;
            self.set_file_hover(Some(over));
        }
    }

    /// Probes the current receiver without updating hover, emitting actions or announcing a drop.
    pub fn external_file_target(&self, root: NodeId, point: [f32; 2]) -> Option<NodeId> {
        if self.kind(root).is_none() || !point.into_iter().all(f32::is_finite) {
            return None;
        }
        self.file_target(root, point, None)
    }

    /// Checks the topmost external receiver without changing hover or reading payloads.
    pub fn accepts_external_mime(
        &self,
        root: NodeId,
        point: [f32; 2],
        mime_types: &[&str],
    ) -> Option<NodeId> {
        self.external_mime_target(root, point, mime_types.iter().copied(), None)
    }

    /// Also checks file-count restrictions when the host knows the count.
    pub fn accepts_external_offer(
        &self,
        root: NodeId,
        point: [f32; 2],
        offer: &ExternalDragOffer,
    ) -> Option<NodeId> {
        self.external_mime_target(
            root,
            point,
            offer.mime_types.iter().map(|m| m.as_str()),
            offer.file_count,
        )
    }

    fn external_mime_target<'a>(
        &self,
        root: NodeId,
        point: [f32; 2],
        mut types: impl Iterator<Item = &'a str>,
        count: Option<usize>,
    ) -> Option<NodeId> {
        let target = self.external_file_target(root, point)?;
        if !self.accepts_file_count(target, count.unwrap_or_default()) {
            return None;
        }
        let accept = self
            .state_attr(target, "data-accept")
            .filter(|s| !s.trim().is_empty());
        types
            .any(|mime| {
                let Some(MimeRule::Exact(kind, subtype)) = parse_mime_rule(mime) else {
                    return false;
                };
                // A URI list identifies the transport. File rules apply on delivery.
                if kind.eq_ignore_ascii_case("text") && subtype.eq_ignore_ascii_case("uri-list") {
                    return true;
                }
                accept.is_none_or(|rules| {
                    rules.split(',').any(|rule| {
                        let rule = rule.trim();
                        if !rule.contains('/') {
                            return matches_mime(
                                MimeRule::Exact(kind, subtype),
                                canonical_mime_for_extension(accept_extension(rule)),
                            );
                        }
                        parse_mime_rule(rule)
                            .is_some_and(|rule| matches_mime(rule, Some((kind, subtype))))
                    })
                })
            })
            .then_some(target)
    }

    /// Reports whether the live tree contains any external-file receiver.
    pub fn has_external_file_target(&self, root: NodeId) -> bool {
        self.input.drop_targets.keys().any(|&node| {
            self.drop_target(node).is_some_and(|zone| {
                zone.accepts.contains(&DragKindId::EXTERNAL_FILES)
                    && self.can_interact_in(root, node, Interaction::Pointer)
            })
        })
    }

    /// Tests the live receiver and its file policy without publishing hover or drop state.
    /// Empty paths preview an unresolved offer. For known paths, omitted metadata means
    /// unknown sizes, just as it does when dispatching a drop.
    pub fn accepts_external_files(
        &self,
        root: NodeId,
        point: [f32; 2],
        paths: &[PathBuf],
        metadata: &[FileMetadata],
    ) -> bool {
        self.external_file_target(root, point)
            .is_some_and(|target| self.accepts_files(target, paths, metadata))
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

    fn accepts_file_count(&self, target: NodeId, count: usize) -> bool {
        let max = self
            .state_attr(target, "data-max-files")
            .and_then(|n| n.parse::<u64>().ok());
        max.is_none_or(|limit| limit > 0 && count as u64 <= limit)
            && (count <= 1 || self.state_attr(target, "data-multiple") != Some("false"))
    }

    fn accepts_files(&self, target: NodeId, paths: &[PathBuf], metadata: &[FileMetadata]) -> bool {
        if !self.accepts_file_count(target, paths.len()) {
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
            if !raw.ends_with(name.as_encoded_bytes())
                || raw.ends_with(b"\\")
                || raw.ends_with(b"/")
                || raw.contains(&0)
            {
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
            accept.split(',').any(|raw| {
                !raw.bytes().any(|b| b.is_ascii_control() && b != b'\t')
                    && matches_accept_rule(name, raw.trim())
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MimeRule<'a> {
    Any,
    TypeWildcard(&'a str),
    Exact(&'a str, &'a str),
}

fn is_valid_mime_name(part: &str) -> bool {
    let bytes = part.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'+' | b'_'))
}

fn matches_mime(rule: MimeRule<'_>, mime: Option<(&str, &str)>) -> bool {
    match rule {
        MimeRule::Any => true,
        MimeRule::TypeWildcard(kind) => mime.is_some_and(|(k, _)| k.eq_ignore_ascii_case(kind)),
        MimeRule::Exact(kind, subtype) => mime
            .is_some_and(|(k, s)| k.eq_ignore_ascii_case(kind) && s.eq_ignore_ascii_case(subtype)),
    }
}

fn parse_mime_rule(rule: &str) -> Option<MimeRule<'_>> {
    if rule.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    let mut parts = rule.split(';');
    let essence = parts.next()?.trim();
    for parameter in parts {
        let (key, value) = parameter.trim().split_once('=')?;
        let quoted = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .is_some_and(|v| !v.contains(['"', '\\']));
        if !is_valid_mime_name(key) || !(quoted || is_valid_mime_name(value)) {
            return None;
        }
    }
    let (kind, subtype) = essence.split_once('/')?;
    if kind == "*" && subtype == "*" {
        return Some(MimeRule::Any);
    }
    if !is_valid_mime_name(kind) {
        return None;
    }
    if subtype == "*" {
        return Some(MimeRule::TypeWildcard(kind));
    }
    if !is_valid_mime_name(subtype) {
        return None;
    }
    Some(MimeRule::Exact(kind, subtype))
}

fn canonical_mime_for_extension(ext: &str) -> Option<(&'static str, &'static str)> {
    const MAX_EXT_LEN: usize = 12;
    if ext.is_empty() || ext.len() > MAX_EXT_LEN || !ext.is_ascii() {
        return None;
    }
    let mut lower = [0u8; MAX_EXT_LEN];
    for (dst, src) in lower.iter_mut().zip(ext.bytes()) {
        *dst = src.to_ascii_lowercase();
    }
    let ext = std::str::from_utf8(&lower[..ext.len()]).ok()?;
    Some(match ext {
        // Images
        "apng" => ("image", "apng"),
        "avif" => ("image", "avif"),
        "bmp" => ("image", "bmp"),
        "gif" => ("image", "gif"),
        "heic" => ("image", "heic"),
        "heif" => ("image", "heif"),
        "ico" => ("image", "x-icon"),
        "jpeg" | "jpg" => ("image", "jpeg"),
        "png" => ("image", "png"),
        "svg" => ("image", "svg+xml"),
        "tif" | "tiff" => ("image", "tiff"),
        "webp" => ("image", "webp"),
        // Audio
        "aac" => ("audio", "aac"),
        "flac" => ("audio", "flac"),
        "m4a" => ("audio", "mp4"),
        "mid" | "midi" => ("audio", "midi"),
        "mp3" => ("audio", "mpeg"),
        "oga" | "ogg" => ("audio", "ogg"),
        "opus" => ("audio", "opus"),
        "wav" => ("audio", "wav"),
        "weba" => ("audio", "webm"),
        // Video
        "avi" => ("video", "x-msvideo"),
        "m4v" | "mp4" => ("video", "mp4"),
        "mkv" => ("video", "x-matroska"),
        "mov" => ("video", "quicktime"),
        "ogv" => ("video", "ogg"),
        "webm" => ("video", "webm"),
        // Text
        "css" => ("text", "css"),
        "csv" => ("text", "csv"),
        "htm" | "html" => ("text", "html"),
        "js" | "mjs" => ("text", "javascript"),
        "log" | "text" | "txt" => ("text", "plain"),
        "markdown" | "md" => ("text", "markdown"),
        "tsv" => ("text", "tab-separated-values"),
        // Application
        "7z" => ("application", "x-7z-compressed"),
        "bin" => ("application", "octet-stream"),
        "doc" => ("application", "msword"),
        "docx" => (
            "application",
            "vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
        "gz" | "gzip" => ("application", "gzip"),
        "json" => ("application", "json"),
        "pdf" => ("application", "pdf"),
        "ppt" => ("application", "vnd.ms-powerpoint"),
        "pptx" => (
            "application",
            "vnd.openxmlformats-officedocument.presentationml.presentation",
        ),
        "rar" => ("application", "vnd.rar"),
        "rtf" => ("application", "rtf"),
        "tar" => ("application", "x-tar"),
        "toml" => ("application", "toml"),
        "wasm" => ("application", "wasm"),
        "xls" => ("application", "vnd.ms-excel"),
        "xlsx" => (
            "application",
            "vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ),
        "xml" => ("application", "xml"),
        "yaml" | "yml" => ("application", "yaml"),
        "zip" => ("application", "zip"),
        // Fonts
        "otf" => ("font", "otf"),
        "ttf" => ("font", "ttf"),
        "woff" => ("font", "woff"),
        "woff2" => ("font", "woff2"),
        // Models
        "glb" => ("model", "gltf-binary"),
        "gltf" => ("model", "gltf+json"),
        "obj" => ("model", "obj"),
        _ => return None,
    })
}

fn file_mime(name: &str) -> Option<(&'static str, &'static str)> {
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    canonical_mime_for_extension(ext)
}

fn accept_extension(rule: &str) -> &str {
    rule.strip_prefix('*')
        .unwrap_or(rule)
        .trim_start_matches('.')
}

fn matches_accept_rule(name: &str, rule: &str) -> bool {
    if rule.is_empty() || rule.bytes().any(|b| b.is_ascii_control()) {
        return false;
    }
    if rule.contains('/') {
        let Some(mime_rule) = parse_mime_rule(rule) else {
            return false;
        };
        return matches_mime(mime_rule, file_mime(name));
    }
    let extension = accept_extension(rule);
    !extension.is_empty()
        && name.len() > extension.len() + 1
        && name
            .get(name.len() - extension.len() - 1..)
            .and_then(|suffix| suffix.strip_prefix('.'))
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(extension))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodeKind, NodeStyle};

    #[test]
    fn external_mime_metadata_is_validated_bounded_and_deduplicated() {
        let mut offer = ExternalDragOffer::new()
            .with_mime("IMAGE/png")
            .with_mime("image/PNG")
            .with_mime(format!("text/{}", "x".repeat(256)));
        for bad in [
            "image/png;",
            "image/png;bad",
            "image/png;=value",
            "image/png;name=",
            "image/png;name=a b",
        ] {
            assert!(parse_mime_rule(bad).is_none());
            offer = offer.with_mime(bad);
        }
        assert_eq!(offer.mime_types().len(), 1);
        for i in 0..64 {
            offer = offer.with_mime(format!("text/x-{i}"));
        }
        assert_eq!(offer.mime_types().len(), 32);
    }

    #[test]
    fn file_probe_checks_the_live_receiver_without_publishing_input() {
        use crate::behaviors::{Layer, LayerKind, OpenPresentation};
        use crate::input::DropTarget;
        use fret_render::Rect;

        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let zone = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        tree.set_bounds(root, Rect::new(0.0, 0.0, 100.0, 50.0));
        tree.set_bounds(zone, Rect::new(0.0, 0.0, 40.0, 40.0));
        tree.set_drop_target(zone, Some(DropTarget::new(DragKindId::EXTERNAL_FILES)));
        let channel = tree.intern_state_attr_channel("files");
        tree.set_state_attr(zone, channel, "data-accept", Some(".png"));
        for mime in ["image/png", "text/uri-list"] {
            assert_eq!(
                tree.accepts_external_mime(root, [5.; 2], &[mime]),
                Some(zone)
            );
        }
        assert_eq!(
            tree.accepts_external_mime(root, [5.; 2], &["image/jpeg"]),
            None
        );
        tree.set_state_attr(zone, channel, "data-accept", Some("image/*, .fret"));
        tree.set_state_attr(zone, channel, "data-max-files", Some("1"));
        tree.set_state_attr(zone, channel, "data-max-file-size", Some("20"));
        let mut messages = tree.subscribe_a11y_announcements(root);
        let point = [5.0, 10.0];
        let paths = [PathBuf::from("photo.PNG")];
        let metadata = [FileMetadata::Regular(20)];
        tree.clear_dirty();
        let probe = |tree: &UiTree| tree.accepts_external_files(root, point, &paths, &metadata);
        assert!(tree.accepts_external_files(root, point, &[], &[]));
        tree.set_state_attr(zone, channel, "data-max-files", Some("0"));
        assert!(!tree.accepts_external_files(root, point, &[], &[]));
        tree.set_state_attr(zone, channel, "data-max-files", Some("1"));
        tree.clear_dirty();
        assert!(probe(&tree));
        assert!(!tree.accepts_external_files(root, point, &["book.pdf".into()], &metadata));
        assert!(!tree.accepts_external_files(root, point, &paths, &[FileMetadata::Regular(21)]));
        assert!(!tree.accepts_external_files(root, point, &paths, &[]));
        assert!(!tree.accepts_external_files(
            root,
            point,
            &["a.png".into(), "b.fret".into()],
            &[metadata[0]; 2]
        ));
        assert!(!tree.accepts_external_files(root, [70.0, 10.0], &[], &[]));
        assert!(!tree.accepts_external_files(root, [f32::NAN, 10.0], &paths, &metadata));
        assert!(tree.dirty_nodes().is_empty());
        assert!(tree.input.file_hover.is_none());
        assert!(!tree.pseudo_state(zone).contains(PseudoState::DRAG_OVER));
        assert_eq!(tree.state_attr(zone, "data-drop-rejected"), None);
        assert!(tree.pending_actions().is_empty());
        assert!(messages.pull(&tree).is_empty());

        tree.set_pseudo_state(zone, PseudoState::DISABLED, true);
        assert!(!probe(&tree));
        tree.set_pseudo_state(zone, PseudoState::DISABLED, false);
        assert!(probe(&tree));
        tree.set_control_semantics(
            zone,
            Some(crate::semantics::ControlSemantics {
                inert: true,
                ..Default::default()
            }),
        );
        assert!(!probe(&tree));
        tree.set_control_semantics(zone, None);
        assert!(probe(&tree));
        let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.open_presentation(OpenPresentation::surface(
            root,
            Layer::new(modal, LayerKind::Modal),
        ))
        .unwrap();
        assert!(!probe(&tree));
        assert!(tree.close_layer(modal));
        tree.node_mut(zone)
            .unwrap()
            .edit_style(|style| style.pointer_filter = crate::PointerFilter::IgnoreTree)
            .unwrap();
        assert!(!probe(&tree));
    }

    fn accepts(accept: Option<&str>, paths: &[&str], metadata: &[FileMetadata]) -> bool {
        accepts_with_limits(accept, None, None, None, paths, metadata)
    }

    fn accepts_with_limits(
        accept: Option<&str>,
        max_size: Option<&str>,
        max_files: Option<&str>,
        multiple: Option<&str>,
        paths: &[&str],
        metadata: &[FileMetadata],
    ) -> bool {
        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Box, NodeStyle::default());
        let channel = tree.intern_state_attr_channel("external-file-policy");
        if let Some(value) = accept {
            tree.set_state_attr(node, channel, "data-accept", Some(value));
        }
        if let Some(value) = max_size {
            tree.set_state_attr(node, channel, "data-max-file-size", Some(value));
        }
        if let Some(value) = max_files {
            tree.set_state_attr(node, channel, "data-max-files", Some(value));
        }
        if let Some(value) = multiple {
            tree.set_state_attr(node, channel, "data-multiple", Some(value));
        }
        let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
        tree.accepts_files(node, &paths, metadata)
    }

    #[test]
    fn accepts_files_matches_mime_wildcards_exact_types_and_extensions() {
        assert!(accepts(Some("*/*"), &["README"], &[]));
        assert!(accepts(Some("*/*"), &["photo.png"], &[]));
        assert!(accepts(Some("*/*"), &["unknown.xyz"], &[]));
        assert!(accepts(Some("image/*"), &["photo.png", "scan.JPG"], &[]));
        assert!(accepts(Some("IMAGE/*"), &["icon.svg", "hero.webp"], &[]));
        assert!(!accepts(Some("image/*"), &["report.pdf"], &[]));
        assert!(!accepts(Some("image/*"), &["README"], &[]));
        assert!(accepts(Some("application/pdf"), &["report.PDF"], &[]));
        assert!(!accepts(Some("application/pdf"), &["notes.txt"], &[]));
        assert!(accepts(
            Some("text/plain; charset=utf-8"),
            &["notes.txt", "run.log"],
            &[],
        ));
        assert!(accepts(
            Some("IMAGE/SVG+XML ; version=1.1"),
            &["logo.svg"],
            &[],
        ));
        assert!(accepts(
            Some(".png, image/jpeg"),
            &["a.png", "b.jpg", "c.JPEG"],
            &[],
        ));
        assert!(!accepts(Some(".png, image/jpeg"), &["d.gif"], &[]));
        assert!(accepts(Some("*.png, .custom"), &["a.png", "b.custom"], &[]));
        assert!(accepts(Some("png"), &["a.png"], &[]));
        assert!(accepts(None, &["anything.custom", "README"], &[]));
        assert!(accepts(Some("   "), &["anything.custom"], &[]));
    }

    #[test]
    fn accepts_files_rejects_malformed_mime_rules_and_unsafe_paths() {
        for rule in [
            "/",
            "image/",
            "/png",
            "*/png",
            "image/png/extra",
            "image/*/*",
            "image / png",
            "image/*+xml",
            "image/png\n",
            "image/\0png",
            ".png;foo/bar",
            ", ,",
        ] {
            assert!(
                !accepts(Some(rule), &["photo.png"], &[]),
                "malformed rule {rule:?} must not match"
            );
        }

        // Security hardening holds even for */* and unrestricted accept.
        for accept in [None, Some("*/*"), Some("image/*"), Some(".png")] {
            for bad_path in [
                "",
                "   ",
                ".png",
                "..png",
                " .png",
                "dir/photo.png/",
                "a.png\0",
            ] {
                assert!(
                    !accepts(accept, &[bad_path], &[FileMetadata::Regular(12)]),
                    "accept={accept:?} must reject unsafe path {bad_path:?}"
                );
            }
            assert!(!accepts(accept, &["dir.png"], &[FileMetadata::NonFile]));
            assert!(!accepts_with_limits(
                accept,
                Some("10"),
                None,
                None,
                &["big.png"],
                &[FileMetadata::Regular(11)],
            ));
            assert!(!accepts_with_limits(
                accept,
                Some("10"),
                None,
                None,
                &["unknown.png"],
                &[FileMetadata::Unknown],
            ));
        }

        // Trailing dot and unknown extensions fail MIME rules (except */*).
        assert!(!accepts(Some("image/*"), &["photo."], &[]));
        assert!(!accepts(Some("image/png"), &["photo.png.bak"], &[]));
        assert!(!accepts(Some("image/png"), &["png"], &[]));
        assert!(!accepts(
            Some("text/plain"),
            &["notes.veryverylongext"],
            &[]
        ));

        // Multi-file and metadata length checks remain enforced.
        assert!(!accepts_with_limits(
            Some("image/*"),
            None,
            None,
            Some("false"),
            &["a.png", "b.png"],
            &[],
        ));
        assert!(!accepts_with_limits(
            Some("image/*"),
            None,
            Some("1"),
            None,
            &["a.png", "b.png"],
            &[],
        ));
        assert!(!accepts(
            Some("image/*"),
            &["a.png", "b.png"],
            &[FileMetadata::Regular(4)],
        ));
    }

    #[test]
    fn accepts_files_is_monotone_under_accept_tightening() {
        let corpus = [
            "photo.png",
            "photo.jpg",
            "photo.jpeg",
            "photo.webp",
            "logo.svg",
            "report.pdf",
            "notes.txt",
            "README",
            "data.unknown",
            ".png",
            "folder.png/",
            "bad\0.png",
            "   ",
            "photo.",
            "photo.png.txt",
        ];
        // Each pair is (tighter, looser): anything accepted by tighter must be accepted by looser.
        let pairs = [
            ("image/png", "image/*"),
            (".png", "image/*"),
            ("image/jpeg", "image/*"),
            (".jpg", "image/jpeg"),
            (".jpeg", "image/jpeg"),
            ("image/png", "image/png, image/jpeg"),
            (".png, image/jpeg", "image/*"),
            ("image/*", "*/*"),
            ("application/pdf", "*/*"),
            ("text/plain", "text/*"),
            ("text/plain; charset=utf-8", "text/plain"),
            ("text/*", "*/*"),
            ("image/svg+xml", "image/*"),
            ("/", "image/png"),
            ("image/", "image/*"),
            (", ,", ".png"),
        ];
        for (tighter, looser) in pairs {
            for file in corpus {
                for meta in [
                    &[][..],
                    &[FileMetadata::Regular(0)][..],
                    &[FileMetadata::Regular(64)][..],
                    &[FileMetadata::NonFile][..],
                    &[FileMetadata::Unknown][..],
                ] {
                    if accepts(Some(tighter), &[file], meta) {
                        assert!(
                            accepts(Some(looser), &[file], meta),
                            "monotonicity violated: {file:?} ({meta:?}) accepted by {tighter:?} but rejected by {looser:?}"
                        );
                    }
                }
            }
        }
        // */* is strictly tighter than or equal to unrestricted (None).
        for file in corpus {
            for meta in [
                &[][..],
                &[FileMetadata::Regular(1)][..],
                &[FileMetadata::NonFile][..],
            ] {
                if accepts(Some("*/*"), &[file], meta) {
                    assert!(
                        accepts(None, &[file], meta),
                        "monotonicity violated: {file:?} ({meta:?}) accepted by */* but rejected by None"
                    );
                }
            }
        }
    }
}
