use smol_str::SmolStr;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use fret_compiler::{CompileOptions, CompilerDiagnostic, MemoryPackageFs, PackageFs, Severity};
use fret_syntax::ast::{self, AstNode};
use fret_syntax::{BuiltinDirective, ParseLimits, TextRange, decode_string_literal};

use super::{BlueprintEntry, BlueprintManifest, BlueprintNode, Diagnostic, Parsed, PropExpr};
use super::{SourceSnapshot, SourceSpan, UiBlueprint, invalid, source_span};
use crate::{UiValue, patch::CustomTagSpec, schema::registered_tag, wire::write_json_string};

pub(crate) mod globals;
mod package;

pub(crate) type IconAssetEntry = ([u8; 16], Arc<[u8]>);

#[derive(Clone, PartialEq)]
pub(crate) struct SourceCompilation {
    pub(crate) bytes: Arc<[u8]>,
    pub(crate) warnings: Arc<[Diagnostic]>,
    pub(crate) standalone_file: Option<u32>,
    pub(crate) declarations: Arc<[BlueprintNode]>,
    pub(crate) bus_members: BTreeMap<(bool, String), fret_compiler::HostBusMember>,
    pub(crate) host_types: fret_compiler::HostTypes,
    pub(crate) material_shaders: Arc<[fret_compiler::MaterialShaderRef]>,
    pub(crate) node_sources: Arc<NodeSources>,
    pub(crate) emit_spans: Arc<[(u32, SourceSpan)]>,
    pub(crate) global_sources: BTreeMap<u16, SmolStr>,
    pub(crate) projected_sources: Arc<[(u32, (u32, u32))]>,
    pub(crate) row_templates: BTreeMap<(u32, SmolStr), SmolStr>,
    pub(crate) internal_row_entries: BTreeSet<SmolStr>,
    pub(crate) icons: Arc<[([u8; 16], fret_render::Icon)]>,
    pub(crate) icon_assets: Arc<[IconAssetEntry]>,
}

impl std::fmt::Debug for SourceCompilation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceCompilation")
            .field("byte_len", &self.bytes.len())
            .field("warnings", &self.warnings)
            .finish()
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct NodeSources(BTreeMap<u16, SourceLocations>);

#[derive(Debug, Clone, PartialEq)]
struct SourceLocations {
    component: SmolStr,
    labels: BTreeMap<u32, NamedNode>,
    file_id: u32,
    module: SmolStr,
    checkpoints: Vec<SourceCheckpoint>,
    deltas: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
struct NamedNode {
    handle: SmolStr,
    label: SmolStr,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct SourceCheckpoint {
    record: u32,
    start: u32,
    offset: usize,
}

impl fret_core::NodeSourceMap for NodeSources {
    fn origin(&self, owner: u16, record: u32) -> Option<crate::NodeDebugOrigin<'_>> {
        let (span, position) = self.location((owner, record))?;
        let file = self.0.get(&owner)?;
        let handle = file.labels.get(&record).map(|node| node.handle.as_str());
        Some(crate::NodeDebugOrigin::new(
            &file.module,
            span,
            position,
            &file.component,
            handle,
        ))
    }
    fn label(&self, owner: u16, record: u32) -> Option<&str> {
        let file = self.0.get(&owner)?;
        Some(
            file.labels
                .get(&record)
                .map_or(&file.component, |node| &node.label),
        )
    }
}

impl NodeSources {
    pub(crate) fn new(
        sources: &[fret_compiler::NodeSource],
        file_id: impl Fn(&str) -> Option<u32>,
    ) -> Self {
        // Within one owner, ROM records and source starts share preorder. Delta
        // encoding keeps the optional debug map small, with bounded lookup work.
        Self(
            sources
                .chunk_by(|a, b| a.owner == b.owner)
                .filter_map(|nodes| {
                    let first = nodes.first()?;
                    let file_id = file_id(&first.path)?;
                    let mut checkpoints = Vec::with_capacity(nodes.len().div_ceil(64));
                    let mut deltas = Vec::new();
                    for chunk in nodes.chunks(64) {
                        let first = chunk.first()?;
                        let (mut record, (mut start, _)) = (first.record, first.span);
                        checkpoints.push(SourceCheckpoint {
                            record,
                            start,
                            offset: deltas.len(),
                        });
                        for node in chunk {
                            let (lo, hi) = node.span;
                            write_delta(&mut deltas, node.record.checked_sub(record)?);
                            write_delta(&mut deltas, lo.checked_sub(start)?);
                            write_delta(&mut deltas, hi.checked_sub(lo)?);
                            write_delta(&mut deltas, node.position.0);
                            write_delta(&mut deltas, node.position.1);
                            (record, start) = (node.record, lo);
                        }
                    }
                    deltas.shrink_to_fit();
                    Some((
                        first.owner,
                        SourceLocations {
                            component: first.component.as_str().into(),
                            labels: nodes
                                .iter()
                                .filter_map(|node| {
                                    let handle = node.handle.as_ref()?;
                                    Some((
                                        node.record,
                                        NamedNode {
                                            handle: handle.as_str().into(),
                                            label: smol_str::format_smolstr!(
                                                "{}::&{handle}",
                                                node.component
                                            ),
                                        },
                                    ))
                                })
                                .collect(),
                            file_id,
                            module: SmolStr::new(&first.path),
                            checkpoints,
                            deltas,
                        },
                    ))
                })
                .collect(),
        )
    }

    pub(crate) fn module(&self, key: (u16, u32)) -> Option<&str> {
        self.get(key)?;
        Some(self.0.get(&key.0)?.module.as_str())
    }

    pub(crate) fn get(&self, key: (u16, u32)) -> Option<SourceSpan> {
        Some(self.location(key)?.0)
    }

    fn location(&self, (owner, target): (u16, u32)) -> Option<(SourceSpan, (usize, usize))> {
        let locations = self.0.get(&owner)?;
        let checkpoints = &locations.checkpoints;
        let next = checkpoints.partition_point(|checkpoint| checkpoint.record <= target);
        let SourceCheckpoint {
            mut record,
            mut start,
            offset,
        } = *checkpoints.get(next.checked_sub(1)?)?;
        let end = checkpoints
            .get(next)
            .map_or(locations.deltas.len(), |row| row.offset);
        let mut deltas = locations.deltas.get(offset..end)?.iter().copied();
        for _ in 0..64 {
            record = record.checked_add(read_delta(&mut deltas)?)?;
            start = start.checked_add(read_delta(&mut deltas)?)?;
            let len = read_delta(&mut deltas)?;
            let line = read_delta(&mut deltas)?;
            let column = read_delta(&mut deltas)?;
            if record >= target {
                return (record == target).then(|| {
                    (
                        source_span(locations.file_id, start as usize, len as usize),
                        (line as usize, column as usize),
                    )
                });
            }
        }
        None
    }
}

fn write_delta(bytes: &mut Vec<u8>, mut value: u32) {
    while value >= 128 {
        bytes.push((value as u8) | 128);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn read_delta(bytes: &mut impl Iterator<Item = u8>) -> Option<u32> {
    let mut value = 0;
    for shift in (0..32).step_by(7) {
        let byte = bytes.next()?;
        value |= u32::from(byte & 127) << shift;
        if byte < 128 {
            return Some(value);
        }
    }
    None
}

/// Compiles a self-contained `@fret(1)` document using `fret-compiler`.
pub fn parse_blueprint(source: &str) -> Parsed<UiBlueprint> {
    parse_blueprint_document(source, 0)
}

/// Compiles an `@fret(1)` document and assigns its diagnostics to `file_id`.
pub fn parse_blueprint_with_file_id(source: &str, file_id: u32) -> Parsed<UiBlueprint> {
    parse_blueprint_document(source, file_id)
}

/// Compiles an `@fret(1)` document and retains the authored component names and byte spans.
pub fn parse_blueprint_document(source: &str, file_id: u32) -> Parsed<UiBlueprint> {
    parse_document(source, file_id, &[])
}

/// Compiles an `@fret(1)` document with the custom tags supplied by its host.
pub fn parse_blueprint_with_tags(source: &str, tags: &[CustomTagSpec]) -> Parsed<UiBlueprint> {
    parse_document(source, 0, tags)
}

fn parse_document(source: &str, file_id: u32, tags: &[CustomTagSpec]) -> Parsed<UiBlueprint> {
    const ENTRY: &str = "src/blueprint.fret";
    let snapshot = Arc::new(SourceSnapshot::anonymous(source));
    let declarations = source_metadata(&snapshot, file_id, ParseLimits::default())?;
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(fret_compiler::MANIFEST_FILENAME, document_manifest(ENTRY));
    fs.insert_text(ENTRY, source);
    let mut compilation = compile_document(&fs, tags, |path| {
        (path == ENTRY).then_some((file_id, &snapshot))
    })?;
    compilation.standalone_file = Some(file_id);
    compilation.declarations = declarations.as_slice().into();
    Ok(UiBlueprint {
        declarations,
        source_snapshots: vec![snapshot],
        compilation: Some(Arc::new(compilation)),
        ..UiBlueprint::default()
    })
}

pub(crate) fn document_manifest(entry: &str) -> String {
    let mut text = String::from(
        "[package]\nname = \"blueprint\"\nversion = \"0.0.0\"\nrole = \"app\"\nentry = ",
    );
    write_json_string(entry, &mut text);
    text.push('\n');
    text
}

pub(crate) fn compile_document<'a>(
    fs: &dyn PackageFs,
    tags: &[CustomTagSpec],
    snapshot: impl Fn(&str) -> Option<(u32, &'a Arc<SourceSnapshot>)>,
) -> Parsed<SourceCompilation> {
    let names = host_tag_names(tags);
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let output = if names.is_empty() {
        fret_compiler::compile_package(fs, "", None, &CompileOptions::default())
    } else {
        fret_compiler::compile_package_with_host_contracts(
            fs,
            "",
            None,
            &CompileOptions::default(),
            None,
            &names,
        )
    };
    finish_compilation(&output, output.fretb.as_deref(), snapshot)
}

/// Returns the exact authored tag names recognized by the source loader.
pub fn host_tag_names(tags: &[CustomTagSpec]) -> Vec<String> {
    let mut names = BTreeSet::new();
    for tag in tags {
        if registered_tag(tags, tag.tag).is_some() {
            names.insert(tag.tag.to_owned());
        }
        if let Some(package) = tag.package {
            names.insert(format!("{package}::{}", tag.tag));
        }
    }
    names.into_iter().collect()
}

fn wire_failure(
    failure: fret_compiler::hir::wire_table::WireFailure,
    span: crate::SourceSpan,
) -> Option<crate::schema::ControlAttachError> {
    use crate::schema::{
        ControlAttachError, ControlAttachErrorKind as Kind, PartPlacement as Part,
    };
    use fret_compiler::hir::wire_table::{CONTROLLERS, Placement, WireFailure};
    let (wire, kind) = match failure {
        WireFailure::Missing(w, actual) => (
            w,
            Kind::Missing {
                minimum: 1,
                actual: actual as usize,
            },
        ),
        WireFailure::Duplicate(w, actual) => (
            w,
            Kind::Duplicate {
                maximum: w.spec()?.max_count? as usize,
                actual: actual as usize,
            },
        ),
        WireFailure::Misplaced(w) => (
            w,
            Kind::Misplaced(match w.spec()?.placement {
                Placement::Descendant => Part::Descendant,
                Placement::DescendantOf(k) => Part::DescendantOf(k),
                Placement::DirectChild => Part::DirectChild,
                Placement::DirectChildOrChildOf(k) => Part::DirectChildOrChildOf(k),
            }),
        ),
        _ => return None,
    };
    Some(ControlAttachError {
        tag: CONTROLLERS.iter().find(|c| c.id == wire.controller)?.tag,
        part: wire.spec()?.name,
        kind,
        span,
    })
}

pub(crate) fn finish_compilation<'a>(
    output: &fret_compiler::CompileOutput,
    bytes: Option<&[u8]>,
    snapshot: impl Fn(&str) -> Option<(u32, &'a Arc<SourceSnapshot>)>,
) -> Parsed<SourceCompilation> {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut primary = None;
    for CompilerDiagnostic {
        code,
        severity,
        path,
        span,
        message,
        suggestion,
        related_spans,
        ..
    } in &output.diagnostics
    {
        let range = span.unwrap_or_default();
        let message = format!("{code}: {message}");
        let source = snapshot(path);
        let location = source_span(
            source.map_or(0, |(id, _)| id),
            range.0 as usize,
            range.1.saturating_sub(range.0) as usize,
        );
        if *severity == Severity::Error && primary.is_none() {
            let mut error = invalid(location, message.clone());
            if let Some(attachment) = related_spans
                .wire_failure()
                .and_then(|f| wire_failure(f, location))
            {
                error.kind =
                    crate::sandbox::ValidationKind::ControlAttachment(Box::new(attachment));
            }
            primary = Some(error);
        }
        if let Some((_, source)) = source {
            let diagnostic = Diagnostic::new(
                Arc::clone(source),
                location,
                message,
                suggestion.as_deref().map(SmolStr::from),
            )
            .with_related(
                related_spans
                    .iter()
                    .filter_map(|related| {
                        let (id, snapshot) = snapshot(&related.path)?;
                        let (start, end) = related.span;
                        Some(Diagnostic::new(
                            Arc::clone(snapshot),
                            source_span(id, start as usize, (end - start) as usize),
                            related.message.clone(),
                            None,
                        ))
                    })
                    .collect(),
            );
            if *severity == Severity::Error {
                errors.push(diagnostic);
            } else {
                warnings.push(diagnostic);
            }
        }
    }
    if let Some(mut error) = primary {
        error.diagnostics = errors;
        return Err(error);
    }
    let bytes = bytes.ok_or_else(|| {
        invalid(
            SourceSpan::default(),
            "compiler did not emit an ABI v1 App bundle",
        )
    })?;
    let row_templates = output
        .row_templates
        .iter()
        .filter_map(|entry| {
            let (file_id, _) = snapshot(&entry.path)?;
            Some((
                (file_id, SmolStr::new(&entry.reference)),
                SmolStr::new(&entry.rom_entry),
            ))
        })
        .collect();
    let internal_row_entries = output
        .internal_row_entries
        .iter()
        .map(SmolStr::new)
        .collect();
    let icons: Arc<[([u8; 16], fret_render::Icon)]> = output
        .icon_assets
        .iter()
        .filter_map(|(digest, bytes)| Some((*digest, fret_render::Icon::from_svg_bytes(bytes)?)))
        .collect();
    let icon_assets: Arc<[IconAssetEntry]> = output
        .icon_assets
        .iter()
        .map(|(digest, bytes)| (*digest, Arc::from(bytes.as_slice())))
        .collect();
    let material_shaders = output
        .material_shaders
        .iter()
        .cloned()
        .map(|mut shader| {
            shader.sites = shader
                .sites
                .into_iter()
                .map(|mut site| {
                    if let Some((_, source)) = snapshot(&site.path)
                        && let Some(uri) = source.uri()
                    {
                        site.path = uri.as_str().to_owned();
                    }
                    site
                })
                .collect();
            shader
        })
        .collect();
    let projected_sources = output
        .projected_sources
        .iter()
        .map(|source| {
            snapshot(&source.path)
                .map(|(id, _)| (id, source.span))
                .ok_or_else(|| {
                    invalid(
                        SourceSpan::default(),
                        format!("missing projection source snapshot for `{}`", source.path),
                    )
                })
        })
        .collect::<Result<_, _>>()?;
    Ok(SourceCompilation {
        bytes: bytes.into(),
        warnings: warnings.into(),
        standalone_file: None,
        declarations: Arc::default(),
        bus_members: output
            .public_interface
            .iter()
            .flat_map(|model| {
                let bus = model.host_bus_namespaces();
                [(false, bus.externs()), (true, bus.actions())]
                    .into_iter()
                    .flat_map(|(action, members)| {
                        members
                            .iter()
                            .map(move |(key, member)| ((action, key.clone()), member.clone()))
                    })
            })
            .collect(),
        host_types: output.host_types.clone(),
        material_shaders,
        node_sources: Arc::new(NodeSources::new(&output.node_sources, |path| {
            Some(snapshot(path)?.0)
        })),
        emit_spans: output
            .emit_sources
            .iter()
            .filter_map(|source| {
                let (file_id, _) = snapshot(&source.path)?;
                let (start, end) = source.span;
                Some((source.dag, span(file_id, TextRange::new(start, end))))
            })
            .collect(),
        global_sources: globals::from_compiler(&output.global_sources),
        projected_sources,
        row_templates,
        internal_row_entries,
        icons,
        icon_assets,
    })
}

pub(crate) fn source_metadata(
    snapshot: &Arc<SourceSnapshot>,
    file_id: u32,
    limits: ParseLimits,
) -> Parsed<Vec<BlueprintNode>> {
    let source = std::str::from_utf8(snapshot.bytes()).map_err(|error| {
        invalid(
            source_span(file_id, error.valid_up_to(), 1),
            "E101: source contains invalid UTF-8",
        )
        .with_source(Arc::clone(snapshot))
    })?;
    let parse = fret_syntax::parse_with_limits(source, limits);
    if let Some(first) = parse.diagnostics().first() {
        let mut error = invalid(span(file_id, first.range), first.message.clone());
        error.diagnostics = parse
            .diagnostics()
            .iter()
            .map(|diagnostic| {
                Diagnostic::new(
                    Arc::clone(snapshot),
                    span(file_id, diagnostic.range),
                    diagnostic.message.clone(),
                    None,
                )
            })
            .collect();
        return Err(error);
    }
    let root = parse.root();
    let Some(module) = ast::Module::cast(root) else {
        return Err(invalid(
            SourceSpan::default(),
            "expected an @fret(1) module",
        ));
    };
    let mut declarations = Vec::new();
    for item in module.items_with_bus_members() {
        let node = item.syntax();
        let declaration_owner = node
            .parent()
            .filter(|parent| parent.kind() == K::BusDecl)
            .unwrap_or(node);
        let visibility = ast::child::<ast::PackageVisibility>(declaration_owner);
        let start = |tag, text, range| BlueprintNode {
            tag,
            entries: Arc::from([BlueprintEntry {
                name: None,
                value: PropExpr::Literal(UiValue::from(text)),
                span: span(file_id, range),
            }]),
            span: span(file_id, node.range()),
            exported: visibility.is_some(),
        };
        let name = || ast::child::<ast::Name>(node)?.segments().next();
        use fret_syntax::SyntaxKind as K;
        let mut declaration = match node.kind() {
            K::Component => {
                let Some(component) = ast::Component::cast(node.clone()) else {
                    continue;
                };
                let Some(name) = component.name().and_then(|name| name.segments().next()) else {
                    continue;
                };
                start("component".into(), name.text().to_owned(), name.range())
            }
            K::Tokens => {
                let Some(name) = name() else { continue };
                start("tokens".into(), name.text().to_owned(), name.range())
            }
            K::Extern => {
                let Some(extern_) = ast::Extern::cast(node.clone()) else {
                    continue;
                };
                let Some(name) = name() else { continue };
                let Some(host) = extern_.host_key() else {
                    continue;
                };
                let mut declaration = start("extern".into(), host, name.range());
                if extern_.is_readonly() {
                    flag(&mut declaration, "read-only", file_id, node.range());
                }
                declaration
            }
            K::Action => {
                let Some(action) = ast::Action::cast(node.clone()) else {
                    continue;
                };
                let Some(name) = name() else { continue };
                let Some(host) = action.host_key() else {
                    continue;
                };
                start("action".into(), host, name.range())
            }
            _ => continue,
        };
        if let Some(visibility) = visibility
            .as_ref()
            .filter(|visibility| visibility.is_package())
        {
            flag(
                &mut declaration,
                "@export-package",
                file_id,
                visibility.syntax().range(),
            );
        }
        declarations.push(declaration);
    }
    Ok(declarations)
}

fn flag(declaration: &mut BlueprintNode, name: &str, file_id: u32, range: TextRange) {
    let mut entries = declaration.entries.to_vec();
    entries.push(BlueprintEntry {
        name: Some(name.into()),
        value: PropExpr::Literal(UiValue::Bool(true)),
        span: span(file_id, range),
    });
    declaration.entries = entries.into();
}

pub(crate) fn document_capabilities(source: &UiBlueprint) -> BlueprintManifest {
    let mut manifest = BlueprintManifest::default();
    for declaration in &source.declarations {
        let Ok(name) = declaration.name() else {
            continue;
        };
        let entry = super::ManifestEntry {
            name: name.into(),
            span: declaration.span,
            channel: None,
            instance_local: false,
            local_declaration: None,
        };
        match declaration.tag.as_str() {
            "component" => manifest.templates.push(entry),
            "action" => manifest.actions.push(entry),
            "extern" => {
                if !declaration.flag("read-only") {
                    manifest.write_paths.push(entry.clone());
                }
                manifest.read_paths.push(entry);
            }
            _ => {}
        }
    }
    manifest
}

/// Invalid identity metadata in a module's `@story` directive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum StoryIdError {
    /// The module supplied more than one story directive.
    #[error("multiple module `@story` directives")]
    Duplicate,
    /// The directive requires one non-empty string literal.
    #[error("`@story` requires one non-empty string literal")]
    Invalid,
}

/// Extracts the module-level `@story` ID and the byte span of its string literal.
pub fn parse_story_id(source: &str) -> Result<Option<(String, SourceSpan)>, StoryIdError> {
    let parsed = fret_syntax::parse(source);
    let root = parsed.root();
    let mut stories = ast::children::<ast::Directive>(&root)
        .filter_map(|directive| directive.attachment())
        .filter(|attachment| attachment.builtin() == Some(BuiltinDirective::Story));
    let Some(directive) = stories.next() else {
        return Ok(None);
    };
    if stories.next().is_some() {
        return Err(StoryIdError::Duplicate);
    }
    let payload = directive.payload().ok_or(StoryIdError::Invalid)?;
    let mut args = payload.arguments();
    let argument = args.next().ok_or(StoryIdError::Invalid)?;
    if args.next().is_some() || argument.key().is_some() {
        return Err(StoryIdError::Invalid);
    }
    let expression = argument.value().ok_or(StoryIdError::Invalid)?;
    let string = ast::LiteralExpr::cast(expression.syntax().clone())
        .and_then(|literal| literal.value())
        .ok_or(StoryIdError::Invalid)?;
    let id = decode_string_literal(string.text())
        .filter(|id| !id.trim().is_empty())
        .ok_or(StoryIdError::Invalid)?;
    Ok(Some((id, span(0, string.range()))))
}

fn span(file_id: u32, range: TextRange) -> SourceSpan {
    source_span(
        file_id,
        range.start as usize,
        range.end.saturating_sub(range.start) as usize,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiler_host_tag_names_include_only_unique_and_qualified_identities() {
        let tags = [
            CustomTagSpec::new("acme_scrubber", &[]).with_projected_contract("acme", 1),
            CustomTagSpec::new("vendor_frame", &[]),
        ];

        assert_eq!(
            host_tag_names(&tags),
            [
                "acme::acme_scrubber".to_owned(),
                "acme_scrubber".to_owned(),
                "vendor_frame".to_owned(),
            ]
        );
    }

    #[test]
    fn compiler_host_tag_names_drop_ambiguous_bare_names() {
        let tags = [
            CustomTagSpec::new("knob", &[]).with_projected_contract("studio", 1),
            CustomTagSpec::new("knob", &[]).with_projected_contract("vendor", 1),
        ];

        assert_eq!(
            host_tag_names(&tags),
            ["studio::knob".to_owned(), "vendor::knob".to_owned()]
        );
    }
}
