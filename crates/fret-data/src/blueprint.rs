//! Blueprint declarations and source provenance for declarative `.fret` assets.

mod diagnostics;
mod source;
#[cfg(feature = "source")]
pub(crate) mod source_compile;
#[cfg(feature = "source")]
pub use source_compile::{
    StoryIdError, host_tag_names, parse_blueprint, parse_blueprint_document,
    parse_blueprint_with_file_id, parse_blueprint_with_tags, parse_story_id,
};

pub use diagnostics::{BlueprintError, Diagnostic};
pub use fret_loader::SectionKind;
/// Canonical type IDs and shape identities for reflecting a verified blueprint bundle.
pub use fret_loader::type_table;
pub use source::{SourceSnapshot, SourceStore};

/// Limits on authored input in the sandbox policy.
#[cfg(not(feature = "source"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParseLimits {
    /// Maximum size of a source file in bytes.
    pub max_bytes: u32,
    /// Maximum source nesting depth.
    pub max_depth: usize,
    /// Maximum diagnostics collected in a source parse.
    pub max_errors: usize,
}

#[cfg(not(feature = "source"))]
impl ParseLimits {
    /// Sets the input byte, nesting and diagnostic budgets.
    pub const fn new(max_bytes: u32, max_depth: usize, max_errors: usize) -> Self {
        Self {
            max_bytes,
            max_depth,
            max_errors,
        }
    }
    /// Applies caller overrides and returns the updated configuration.
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Tightens each budget to the stricter of `self` and `other`.
    pub const fn intersect(self, other: Self) -> Self {
        let Self {
            max_bytes,
            max_depth,
            max_errors,
        } = self;
        let Self {
            max_bytes: other_bytes,
            max_depth: other_depth,
            max_errors: other_errors,
        } = other;
        Self {
            max_bytes: if max_bytes < other_bytes {
                max_bytes
            } else {
                other_bytes
            },
            max_depth: if max_depth < other_depth {
                max_depth
            } else {
                other_depth
            },
            max_errors: if max_errors < other_errors {
                max_errors
            } else {
                other_errors
            },
        }
    }
}

#[cfg(not(feature = "source"))]
impl Default for ParseLimits {
    fn default() -> Self {
        Self::new(8 * 1024 * 1024, 128, 128)
    }
}

use crate::{
    asset::{AssetDependency, PackageRoots, Visibility},
    expr::{LocalizationProfile, VectorChannel},
    macros::{accessors, data_records},
    value::{UiValue, is_system_token},
};
use PropExpr::*;
use UiValue as V;
use fret_core::layout::{Length, SafeEdge};
pub use fret_core::semantics::SourceSpan;
use fret_render::Color;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use std::{borrow::Cow, sync::Arc};

#[derive(Serialize, Deserialize)]
#[serde(remote = "SourceSpan")]
pub(crate) struct SourceSpanWire {
    file_id: u32,
    start: usize,
    len: usize,
}

data_records! {
    /// A named value or positional argument with its source location.
    [Clone, PartialEq, Serialize, Deserialize] pub struct BlueprintEntry {
        pub(crate) name: Option<SmolStr>,
        pub(crate) value: PropExpr,
        #[serde(with = "SourceSpanWire")] pub(crate) span: SourceSpan,
    }
    /// Metadata for a top-level source declaration.
    [Clone, PartialEq, Serialize, Deserialize] pub struct BlueprintNode {
        pub(crate) tag: SmolStr,
        pub(crate) entries: Arc<[BlueprintEntry]>,
        #[serde(with = "SourceSpanWire")] pub(crate) span: SourceSpan,
        pub(crate) exported: bool,
    }
    /// Lowered declarations and their source provenance before mounting.
    #[non_exhaustive]
    [Clone, PartialEq, Default] pub struct UiBlueprint {
        /// Root declarations of the loaded module graph.
        pub declarations: Vec<BlueprintNode>,
        /// Resolved source dependencies in blueprint file order.
        pub dependencies: Vec<AssetDependency>,
        /// Exact asset snapshots indexed by the file IDs of this load's source projections.
        pub source_snapshots: Vec<Arc<SourceSnapshot>>,
        /// Package boundaries used when resolving assets in this source.
        pub package_roots: PackageRoots,
        /// Host-supplied localization profiles indexed by the declaring file's projection ID.
        pub localization: FxHashMap<u32, Arc<LocalizationProfile>>,
        #[cfg(feature = "source")]
        pub(crate) package_manifest: Option<crate::asset::AssetUri>,
        #[cfg(feature = "source")]
        pub(crate) asset_watches: Arc<crate::asset::AssetWatches>,
        #[cfg(feature = "source")]
        pub(crate) load_config: Arc<crate::asset::LoadProvenance>,
        #[cfg(feature = "source")]
        pub(crate) compilation: Option<Arc<source_compile::SourceCompilation>>,
    }
    /// A declared capability or dependency with its source provenance.
    [Clone, PartialEq, Eq] pub struct ManifestEntry {
        pub(crate) name: SmolStr,
        pub(crate) span: SourceSpan,
        pub(crate) channel: Option<VectorChannel>,
        pub(crate) instance_local: bool,
        pub(crate) local_declaration: Option<SourceSpan>,
    }
    /// Static summary of a blueprint's external interactions and entry points.
    [Clone, PartialEq, Eq, Default] pub struct BlueprintManifest {
        pub(crate) read_paths: Vec<ManifestEntry>,
        pub(crate) write_paths: Vec<ManifestEntry>,
        pub(crate) actions: Vec<ManifestEntry>,
        pub(crate) templates: Vec<ManifestEntry>,
        pub(crate) assets: Vec<ManifestEntry>,
        pub(crate) input_roles: Vec<ManifestEntry>,
    }
    /// Value metadata retained for the authoring tools.
    [Clone, PartialEq, Serialize, Deserialize] pub enum PropExpr {
        /// A fixed runtime value.
        Literal(UiValue),
    }
}

impl BlueprintEntry {
    /// Replaces the entry's source location.
    pub fn set_span(&mut self, span: SourceSpan) {
        self.span = span;
    }

    /// Attaches a source location to a property or positional argument.
    pub const fn new(name: Option<SmolStr>, value: PropExpr, span: SourceSpan) -> Self {
        Self { name, value, span }
    }

    crate::macros::accessors! {
        /// Property name, or `None` for a positional argument.
        pub [const] fn name(&self) -> Option<&SmolStr> = self.name.as_ref();
        /// The fixed value of the entry.
        pub [const] fn value(&self) -> &PropExpr = &self.value;
        /// Takes ownership of the value.
        pub fn into_value(self) -> PropExpr = self.value;
        /// Location of the entry in its source module.
        pub [const] fn span(&self) -> SourceSpan = self.span;
    }

    crate::macros::refinements! {
        fn with_value(value: PropExpr);
    }
}

impl BlueprintManifest {
    /// Creates an empty blueprint manifest.
    pub const fn new() -> Self {
        Self {
            read_paths: Vec::new(),
            write_paths: Vec::new(),
            actions: Vec::new(),
            templates: Vec::new(),
            assets: Vec::new(),
            input_roles: Vec::new(),
        }
    }

    crate::macros::accessors! {
        /// Host paths the module may read.
        pub [const] fn read_paths(&self) -> &[ManifestEntry] = self.read_paths.as_slice();
        /// Host paths the module may propose edits to.
        pub [const] fn write_paths(&self) -> &[ManifestEntry] = self.write_paths.as_slice();
        /// Application actions the module may emit.
        pub [const] fn actions(&self) -> &[ManifestEntry] = self.actions.as_slice();
        /// Templates available to mount.
        pub [const] fn templates(&self) -> &[ManifestEntry] = self.templates.as_slice();
        /// Asset references required by the module.
        pub [const] fn assets(&self) -> &[ManifestEntry] = self.assets.as_slice();
        /// Host seat roles declared by reachable templates and retained sites.
        pub [const] fn input_roles(&self) -> &[ManifestEntry] = self.input_roles.as_slice();
    }

    crate::macros::refinements! {
        fn with_read_paths(read_paths: Vec<ManifestEntry>);
        fn with_write_paths(write_paths: Vec<ManifestEntry>);
        fn with_actions(actions: Vec<ManifestEntry>);
        fn with_templates(templates: Vec<ManifestEntry>);
        fn with_assets(assets: Vec<ManifestEntry>);
        fn with_input_roles(input_roles: Vec<ManifestEntry>);
    }
}

impl BlueprintNode {
    /// Replaces the declaration's source location.
    pub fn set_span(&mut self, span: SourceSpan) {
        self.span = span;
    }

    /// Borrows entries for editing, copying them only when shared.
    pub fn entries_mut(&mut self) -> &mut [BlueprintEntry] {
        Arc::make_mut(&mut self.entries)
    }

    /// Creates a module-private declaration with entries in source order.
    pub const fn new(tag: SmolStr, entries: Arc<[BlueprintEntry]>, span: SourceSpan) -> Self {
        Self {
            tag,
            entries,
            span,
            exported: false,
        }
    }

    crate::macros::accessors! {
        /// Declaration kind.
        pub [const] fn tag(&self) -> &SmolStr = &self.tag;
        /// Properties and positional arguments in source order.
        pub fn entries(&self) -> &[BlueprintEntry] = &self.entries;
        /// Takes ownership of the entries.
        pub fn into_entries(self) -> Arc<[BlueprintEntry]> = self.entries;
        /// Location of the declaration in its source module.
        pub [const] fn span(&self) -> SourceSpan = self.span;
        /// Whether the declaration is exported by its module.
        pub [const] fn exported(&self) -> bool = self.exported;
    }

    crate::macros::refinements! {
        [const] fn with_exported(exported: bool);
        fn with_entries(entries: Arc<[BlueprintEntry]>);
    }
}

impl ManifestEntry {
    /// Records a whole-path access outside a template instance.
    pub const fn new(name: SmolStr, span: SourceSpan) -> Self {
        Self {
            name,
            span,
            channel: None,
            instance_local: false,
            local_declaration: None,
        }
    }

    crate::macros::accessors! {
        /// Canonical name of the dependency or exposed symbol.
        pub [const] fn name(&self) -> &SmolStr = &self.name;
        /// Source location that introduced the name.
        pub [const] fn span(&self) -> SourceSpan = self.span;
        /// A component access to `name`, the canonical base path.
        pub [const] fn channel(&self) -> Option<VectorChannel> = self.channel;
        /// A declaration owned by a template instance.
        pub [const] fn instance_local(&self) -> bool = self.instance_local;
        /// The declaring `state` node for an instance-local access, even when forwarded through a parameter or slot.
        pub [const] fn local_declaration(&self) -> Option<SourceSpan> = self.local_declaration;
    }

    crate::macros::refinements! {
        [const] fn with_channel(channel: Option<VectorChannel>);
        [const] fn with_instance_local(instance_local: bool);
        [const] fn with_local_declaration(local_declaration: Option<SourceSpan>);
    }
}

pub(crate) trait SpanCheck {
    fn ensure(self, condition: bool, message: &'static str) -> Parsed<()>;
}
impl SpanCheck for SourceSpan {
    accessors! {
        fn ensure(self, condition: bool, message: &'static str) -> Parsed<()> = need(condition.then_some(()), self, message);
    }
}
impl BlueprintEntry {
    accessors! {
        /// Returns the spelling of a fixed string.
        pub fn as_str(&self) -> Option<&str> = match &self.value {
            Literal(V::Str(text)) => Some(text),
            _ => None,
        };
        pub(crate) fn require_text(&self, message: &'static str) -> Parsed<&str> = self.need(self.as_str(), message);
        pub(crate) fn need<T>(&self, value: Option<T>, message: &'static str) -> Parsed<T> = need(value, self.span, message);
    }
}
impl BlueprintNode {
    accessors! {
        /// Source declaration visibility, including the package cap on a re-export.
        pub fn visibility(&self) -> Visibility = if !self.exported {
            Visibility::Private
        } else if self.flag("@export-package") {
            Visibility::Package
        } else {
            Visibility::Public
        };
        /// Returns the last authored entry with this property name.
        pub fn prop(&self, name: &str) -> Option<&BlueprintEntry> =
            self.entries.iter().rfind(|entry| entry.name.as_deref() == Some(name));
        /// Returns the positional argument at the supplied zero-based index.
        pub fn arg(&self, index: usize) -> Option<&BlueprintEntry> = self.args().nth(index);
        pub(crate) fn args(&self) -> impl Iterator<Item = &BlueprintEntry> =
            self.entries.iter().filter(|entry| entry.name.is_none());
        pub(crate) fn text(&self, name: &str) -> Option<&str> = self.prop(name)?.as_str();
        pub(crate) fn require_arg(&self, index: usize) -> Parsed<&BlueprintEntry> = self.arg(index)
            .ok_or_else(|| invalid(self.span, format!("missing argument {}", index + 1)));
        pub(crate) fn name(&self) -> Parsed<&str> = self.require_arg(0)?.require_text("expected a name");
        pub(crate) fn flag(&self, name: &str) -> bool = self.prop(name)
            .is_some_and(|entry| matches!(entry.value, Literal(V::Bool(true))));
    }
}
impl UiBlueprint {
    /// Returns the real manifest selected for this provider-backed App, if any.
    #[cfg(feature = "source")]
    pub fn package_manifest(&self) -> Option<&crate::asset::AssetUri> {
        self.package_manifest.as_ref()
    }

    /// Returns provider-backed inputs to retain for source recompilation or hot reload.
    #[cfg(feature = "source")]
    pub fn asset_watches(&self) -> &crate::asset::AssetWatches {
        &self.asset_watches
    }

    /// Returns the checked custom shader references from this document's source compilation.
    #[cfg(feature = "source")]
    pub fn material_shaders(&self) -> &[fret_compiler::MaterialShaderRef] {
        self.compilation
            .as_ref()
            .map_or(&[], |source| &source.material_shaders)
    }

    /// Checked declaration spans for emitted owners, including distinct specializations.
    #[cfg(feature = "source")]
    pub fn projected_sources(&self) -> impl Iterator<Item = SourceSpan> + '_ {
        self.compilation
            .iter()
            .flat_map(|source| source.projected_sources.iter())
            .map(|&(file_id, (start, end))| SourceSpan {
                file_id,
                start: start as usize,
                len: (end - start) as usize,
            })
    }

    /// Source-only bus membership by canonical host key, including explicit aliases.
    #[cfg(feature = "source")]
    pub fn host_bus_member(
        &self,
        action: bool,
        key: &str,
    ) -> Option<&fret_compiler::HostBusMember> {
        self.compilation
            .as_ref()?
            .bus_members
            .get(&(action, key.to_owned()))
    }

    /// Source names and ordinals for matching verified type layouts in host tooling.
    #[cfg(feature = "source")]
    pub fn host_types(&self) -> Option<&fret_compiler::HostTypes> {
        Some(&self.compilation.as_ref()?.host_types)
    }

    /// Verified SVG icon payloads (`kind == 1`) emitted alongside this compilation, keyed by their
    /// 16-byte BLAKE3 digest.
    #[cfg(feature = "source")]
    pub fn icon_assets(&self) -> &[([u8; 16], Arc<[u8]>)] {
        self.compilation
            .as_ref()
            .map_or(&[], |source| &source.icon_assets)
    }

    /// Returns the authored name of a field or enum variant in ABI order.
    #[cfg(feature = "source")]
    pub fn authored_type_member(&self, ty: u16, ordinal: u16) -> Option<&str> {
        let ty = self.compilation.as_ref()?.host_types.nominal.get(&ty)?;
        let (name, _) = ty.members().get(usize::from(ordinal))?;
        (!name.is_empty()).then_some(name.as_str())
    }

    pub(crate) fn compiled_node_span(&self, key: (u16, u32)) -> Option<SourceSpan> {
        #[cfg(feature = "source")]
        return self.compilation.as_ref()?.node_sources.get(key);
        #[cfg(not(feature = "source"))]
        {
            let _ = key;
            None
        }
    }

    accessors! {
        /// Iterates over top-level declarations of the given kind.
        pub fn declarations(&self, tag: &str) -> impl Iterator<Item = &BlueprintNode> =
            self.declarations.iter().filter(move |node| node.tag == tag);
        fn source(&self, file: u32) -> Option<&AssetDependency> =
            self.dependencies.get(file as usize).filter(|dep| dep.file_id == file);
        /// Returns the exact revision for a span from this loaded blueprint.
        pub fn source_snapshot(&self, file_id: u32) -> Option<&SourceSnapshot> =
            self.diagnostic_snapshot(file_id).map(Arc::as_ref);
        /// Returns the import namespace of the indicated source projection.
        pub fn namespace(&self, file: u32) -> &str = self.source(file).map_or("", |dep| dep.namespace.as_str());
        /// Qualifies a declaration or a reference in its source namespace.
        pub fn canonical_name<'a>(&self, file_id: u32, name: &'a str) -> Cow<'a, str> =
            qualify(self.namespace(file_id), "", name, name);
        /// Returns the namespace-qualified spelling of a token reference.
        pub fn canonical_token<'a>(&self, file_id: u32, token: &'a str) -> Cow<'a, str> = token
            .strip_prefix('$').filter(|_| !is_system_token(token))
            .map_or(Cow::Borrowed(token), |name| qualify(self.namespace(file_id), "$", name, token));
    }

    fn diagnostic_snapshot(&self, file_id: u32) -> Option<&Arc<SourceSnapshot>> {
        #[cfg(feature = "source")]
        if let Some(standalone) = self
            .compilation
            .as_ref()
            .and_then(|source| source.standalone_file)
        {
            return (file_id == standalone)
                .then(|| self.source_snapshots.first())
                .flatten();
        }
        self.source_snapshots.get(file_id as usize)
    }

    pub(crate) fn attach_error_source(&self, error: BlueprintError) -> BlueprintError {
        if error.diagnostics.is_empty()
            && let Some(source) = self.diagnostic_snapshot(error.span.file_id)
        {
            return error.with_source(Arc::clone(source));
        }
        error
    }
}
pub(crate) type Parsed<T> = Result<T, BlueprintError>;
accessors! {
    fn qualify<'a>(namespace: &str, prefix: &str, name: &str, original: &'a str) -> Cow<'a, str> = match namespace {
        "" => Cow::Borrowed(original),
        _ => Cow::Owned(format!("{prefix}{namespace}::{name}")),
    };
    pub(crate) fn invalid(span: SourceSpan, message: impl Into<String>) -> BlueprintError =
        BlueprintError::new(span, message);
    pub(crate) fn fail<T>(span: SourceSpan, message: impl Into<String>) -> Parsed<T> = Err(invalid(span, message));
    pub(crate) fn need<T>(value: Option<T>, span: SourceSpan, message: &'static str) -> Parsed<T> =
        value.ok_or_else(|| invalid(span, message));
    #[cfg(feature = "source")]
    pub(crate) fn source_span(file_id: u32, start: usize, len: usize) -> SourceSpan = SourceSpan { file_id, start, len };
}

accessors! {
    pub(crate) fn namespace_segment(text: &str) -> bool =
        !text.is_empty() && text.chars().all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_'));
    // The outer option marks a recognized unit, even if the number is invalid.
    fn unit_value(unit: &str, value: impl FnOnce() -> Option<f64>) -> Option<Option<UiValue>> = {
        if matches!(unit, "ms" | "s") {
            let scale = if unit == "s" { 1000.0 } else { 1.0 };
            let ms = value().map(|v| v * scale).filter(|v| v.is_finite());
            return Some(ms.map(V::F64));
        }
        let length = match unit {
            "px" => Length::Px,
            "%" => Length::Percent,
            "vw" => Length::Vw,
            "vh" => Length::Vh,
            "vmin" => Length::Vmin,
            "vmax" => Length::Vmax,
            "rem" => Length::Rem,
            _ => return None,
        };
        let value = value().map(|v| v as f32).filter(|v| v.is_finite());
        Some(value.map(|v| V::Length(length(v))))
    };
    pub(crate) fn literal_string(text: &str) -> Option<Option<UiValue>> = {
        if text.starts_with('#') {
            return Some(hex_color(text).map(V::Color));
        }
        if let Some(safe) = text.strip_prefix("safe-") {
            let split = safe.find(['+', '-']).unwrap_or(safe.len());
            let (side, offset) = safe.split_at(split);
            let edge = match side {
                "top" => SafeEdge::Top,
                "right" => SafeEdge::Right,
                "bottom" => SafeEdge::Bottom,
                "left" => SafeEdge::Left,
                "start" => SafeEdge::InlineStart,
                "end" => SafeEdge::InlineEnd,
                _ => return None,
            };
            let offset = if offset.is_empty() { Ok(0.0) } else { offset.parse::<f32>() };
            return Some(offset.ok().filter(|n| n.is_finite()).map(|n| V::Length(Length::SafeInset(edge, n))));
        }
        let split = text.find(|ch: char| !matches!(ch, '0'..='9' | '+' | '-' | '.' | 'e' | 'E'))?;
        let (number, unit) = text.split_at(split);
        if !number.bytes().any(|byte| byte.is_ascii_digit()) {
            return None;
        }
        unit_value(unit, || number.parse().ok())
    };
    fn hex_color(text: &str) -> Option<Color> = {
        if matches!(text.len(), 7 | 9) { Color::from_hex(text) } else { None }
    };
}

impl UiBlueprint {
    /// Describes the whole document, treating `Main` as an independent entry point.
    #[cfg(feature = "source")]
    pub fn extract_manifest(&self) -> Parsed<BlueprintManifest> {
        self.extract_manifest_with_tags(&[])
    }

    /// Describes the whole document using the types and event contracts from the supplied tags.
    #[cfg(feature = "source")]
    pub fn extract_manifest_with_tags(
        &self,
        tags: &[crate::patch::CustomTagSpec],
    ) -> Parsed<BlueprintManifest> {
        self.clone().compile(tags)?.manifest_all()
    }
}
