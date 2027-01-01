//! Raw source limits and projected static admission for `fret check --sandbox`.

use std::collections::BTreeMap;

use fret_data::{
    SandboxPolicy, SandboxTags, UiBlueprint, blueprint::SectionKind, patch::CustomTagSpec,
    runtime::FretBundle, schema::BUILTIN_TAGS,
};
use fret_syntax::{
    ParseLimits, SyntaxKind as K, SyntaxNode,
    ast::{self, AstNode},
};

use crate::{
    ByteSpan, Diagnostic, RelatedSpan, Source, catalog, project::ProjectCompilation,
    semantic::bytes,
};

const MAX_SOURCE_FILES: usize = 256;
// Cumulative budget across the sandbox source graph, including imported files.
const MAX_SANDBOX_SOURCE_GRAPH_BYTES: usize = 64 * 1024 * 1024;
type Projection = BTreeMap<String, BTreeMap<(u32, u32), usize>>;

/// Counts unique raw source reads across the entire check, including unlinked inputs.
#[derive(Debug, Default)]
pub struct SourceBudget {
    files: BTreeMap<String, usize>,
    bytes: usize,
    error: Option<Diagnostic>,
}

impl SourceBudget {
    /// Admits the raw bytes before parsing or caching the source.
    pub fn admit(&mut self, uri: &str, bytes: usize) -> bool {
        if self.error.is_some() {
            return false;
        }
        let previous = self.files.get(uri).copied();
        let count = self.files.len() + usize::from(previous.is_none());
        let total = (self.bytes - previous.unwrap_or_default()).saturating_add(bytes);
        if count > MAX_SOURCE_FILES || total > MAX_SANDBOX_SOURCE_GRAPH_BYTES {
            self.error = Some(sandbox_error(
                uri,
                "E074_SANDBOX_SOURCE",
                format!(
                    "sandbox source graph exceeds {MAX_SOURCE_FILES} files or {MAX_SANDBOX_SOURCE_GRAPH_BYTES} bytes"
                ),
            ));
            return false;
        }
        self.files.insert(uri.into(), bytes);
        self.bytes = total;
        true
    }

    /// Returns the first budget failure, if any.
    pub fn error(&self) -> Option<&Diagnostic> {
        self.error.as_ref()
    }
}

fn sandbox_error(uri: &str, code: &'static str, message: impl Into<String>) -> Diagnostic {
    let mut diagnostic = Diagnostic::unresolved(uri, message);
    diagnostic.code = code;
    diagnostic
}

fn missing_projection(uri: &str) -> Diagnostic {
    sandbox_error(
        uri,
        "E074_SANDBOX_SOURCE",
        "missing or invalid sandbox projection provenance",
    )
}

/// Checks inspected source limits and the static costs of retained declarations.
pub fn preflight(
    blueprint: &UiBlueprint,
    bundle: Option<&FretBundle>,
    tags: &[CustomTagSpec],
    policy: &SandboxPolicy,
    uri: &str,
) -> Vec<Diagnostic> {
    let mut sources = Vec::new();
    for snapshot in &blueprint.source_snapshots {
        let Ok(text) = std::str::from_utf8(snapshot.bytes()) else {
            return vec![missing_projection(
                snapshot.uri().map_or(uri, |uri| uri.as_str()),
            )];
        };
        sources.push(Source::new(
            snapshot.uri().map_or(uri, |uri| uri.as_str()),
            text,
        ));
    }
    let mut projection = Projection::new();
    for span in blueprint.projected_sources() {
        {
            let Some(snapshot) = blueprint.source_snapshot(span.file_id) else {
                return vec![missing_projection(uri)];
            };
            let name = snapshot.uri().map_or(uri, |uri| uri.as_str());
            let range = (span.start as u32, (span.start + span.len) as u32);
            *projection
                .entry(name.into())
                .or_default()
                .entry(range)
                .or_default() += 1;
        }
    }
    preflight_inner(sources, Some(projection), bundle, tags, policy, uri)
}

/// Checks manifest-backed sources using the checked App or Mod projection.
pub fn preflight_project(
    package: &ProjectCompilation,
    tags: &[CustomTagSpec],
    policy: &SandboxPolicy,
) -> Vec<Diagnostic> {
    let mut projection = Projection::new();
    for (source, span) in match package.projected_sources() {
        Ok(sources) => sources,
        Err(path) => return vec![missing_projection(path)],
    } {
        *projection
            .entry(source.uri().into())
            .or_default()
            .entry(span)
            .or_default() += 1;
    }
    // A Library has no runtime projection. Its authored declarations remain the check scope.
    let projection = package.bundle().is_some().then_some(projection);
    preflight_inner(
        package.sources.values().cloned(),
        projection,
        package.bundle(),
        tags,
        policy,
        &package.manifest_uri,
    )
}

/// Checks a source set with every declaration in scope, as in a library check.
pub fn preflight_sources(
    sources: impl IntoIterator<Item = Source>,
    tags: &[CustomTagSpec],
    policy: &SandboxPolicy,
) -> Vec<Diagnostic> {
    preflight_inner(sources, None, None, tags, policy, "<source>")
}

fn preflight_inner(
    sources: impl IntoIterator<Item = Source>,
    mut projection: Option<Projection>,
    bundle: Option<&FretBundle>,
    tags: &[CustomTagSpec],
    policy: &SandboxPolicy,
    uri: &str,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut modules = Vec::new();
    let mut source_bytes = 0usize;
    let limits = ParseLimits::default().with(|options| {
        options.max_depth = policy
            .limits
            .max_depth
            .min(ParseLimits::default().max_depth)
    });
    for (index, source) in sources.into_iter().enumerate() {
        source_bytes = source_bytes.saturating_add(source.text().len());
        if index >= MAX_SOURCE_FILES || source_bytes > MAX_SANDBOX_SOURCE_GRAPH_BYTES {
            diagnostics.push(Diagnostic::at_source(
                &source, ByteSpan::default(), "E074_SANDBOX_SOURCE",
                format!("sandbox source graph exceeds {MAX_SOURCE_FILES} files or {MAX_SANDBOX_SOURCE_GRAPH_BYTES} bytes"),
            ));
            break;
        }
        let parsed = fret_syntax::parse_with_limits(source.text(), limits);
        if let Some(error) = parsed.diagnostics().first() {
            diagnostics.push(Diagnostic::at_source(
                &source,
                bytes(error.range()),
                "E074_SANDBOX_SOURCE",
                error.message().to_owned(),
            ));
            continue;
        }
        let Some(module) = ast::Module::cast(parsed.root()) else {
            continue;
        };
        let mut counts = [Count::default(); 3];
        let mut owners = projection
            .as_mut()
            .and_then(|projection| projection.remove(source.uri()))
            .unwrap_or_default();
        for item in module.items() {
            let range = item.syntax().range();
            let instances = if projection.is_none() {
                1
            } else if let Some(instances) = owners.remove(&(range.start, range.end)) {
                instances
            } else {
                continue;
            };
            for node in item.syntax().descendants() {
                let span = bytes(node.range());
                match node.kind() {
                    K::Node => {
                        counts[0].add(span, instances);
                        if let Some(name) = ast::child::<ast::Name>(&node).and_then(|name| {
                            name.segments().next().map(|token| token.text().to_owned())
                        }) && let Some(tag) = BUILTIN_TAGS.iter().find(|tag| tag.tag == name)
                        {
                            require(
                                &mut diagnostics,
                                &source,
                                span,
                                policy,
                                tag.sandbox_tag,
                                &name,
                            );
                        }
                    }
                    K::Skin | K::WhenBlock => counts[1].add(span, instances),
                    K::Actual | K::Property if key(&node).as_deref() == Some("backdrop_blur") => {
                        // Count any expression that could request a blur.
                        if !ast::child::<ast::Expr>(&node).is_some_and(|expr| {
                            matches!(expr.syntax().text().trim(), "0" | "0px" | "0dp")
                        }) {
                            counts[2].add(span, instances);
                        }
                    }
                    K::WrapsClause => {
                        if let Some(controller) = ast::child::<ast::Name>(&node) {
                            let segments: Vec<_> = controller.segments().collect();
                            if let [namespace, key] = segments.as_slice()
                                && namespace.text() == "headless"
                            {
                                let name = key.text();
                                let tag = tags
                                    .iter()
                                    .find(|tag| {
                                        catalog::runtime_controller_key(tag.tag)
                                            .eq_ignore_ascii_case(name)
                                    })
                                    .map(|tag| tag.sandbox_tag)
                                    .or_else(|| {
                                        BUILTIN_TAGS
                                            .iter()
                                            .find(|tag| {
                                                catalog::runtime_controller_key(tag.tag)
                                                    .eq_ignore_ascii_case(name)
                                            })
                                            .map(|tag| tag.sandbox_tag)
                                    })
                                    .unwrap_or(SandboxTags::NONE);
                                require(&mut diagnostics, &source, span, policy, tag, name);
                            }
                        }
                    }
                    K::Directive | K::DirectiveAttachment
                        if node.text().trim_start().starts_with("@material(") =>
                    {
                        require(
                            &mut diagnostics,
                            &source,
                            span,
                            policy,
                            SandboxTags::CUSTOM,
                            "material",
                        );
                    }
                    _ => {}
                }
            }
        }
        if !owners.is_empty() {
            diagnostics.push(missing_projection(source.uri()));
        }
        modules.push((source, counts));
    }
    if let Some(projection) = projection {
        diagnostics.extend(projection.keys().map(|uri| missing_projection(uri)));
    }
    if let Some(bundle) = bundle {
        let bindings = bundle
            .section_entry(SectionKind::FlatExprDag)
            .map_or(0, |section| section.elem_count);
        if bindings as usize > policy.limits.max_bindings {
            diagnostics.push(sandbox_error(
                uri,
                "E075_SANDBOX_BINDINGS",
                format!(
                    "sandbox binding limit of {} exceeded ({bindings})",
                    policy.limits.max_bindings
                ),
            ));
        }
        for id in 0..bindings {
            let Some(dag) = bundle.dag(id) else {
                diagnostics.push(missing_projection(uri));
                break;
            };
            if dag.reg_types.len() > policy.limits.max_expr_ops {
                diagnostics.push(sandbox_error(
                    uri,
                    "E076_SANDBOX_EXPR_OPS",
                    format!(
                        "sandbox expression operation limit of {} exceeded ({} in DAG {id})",
                        policy.limits.max_expr_ops,
                        dag.reg_types.len()
                    ),
                ));
                break;
            }
        }
    }
    for (index, (name, code, limit)) in [
        ("node", "E070_SANDBOX_NODES", policy.limits.max_nodes),
        (
            "skin rule",
            "E071_SANDBOX_RULES",
            policy.limits.max_style_rules,
        ),
        (
            "backdrop blur",
            "E072_SANDBOX_BLURS",
            policy.limits.gpu.max_backdrop_blurs as usize,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        diagnostics.extend(quota(&modules, index, name, code, limit));
    }
    diagnostics
}

fn key(node: &SyntaxNode) -> Option<String> {
    let key = ast::child::<ast::SurfaceKey>(node)?;
    Some(key.syntax().text().trim().to_owned())
}

#[derive(Clone, Copy, Default)]
struct Count {
    total: usize,
    first: ByteSpan,
}

impl Count {
    fn add(&mut self, span: ByteSpan, instances: usize) {
        if self.total == 0 {
            self.first = span;
        }
        self.total = self.total.saturating_add(instances);
    }
}

fn require(
    diagnostics: &mut Vec<Diagnostic>,
    source: &Source,
    span: ByteSpan,
    policy: &SandboxPolicy,
    tag: SandboxTags,
    name: &str,
) {
    if tag == SandboxTags::NONE || policy.allowed_tags | tag != policy.allowed_tags {
        diagnostics.push(Diagnostic::at_source(
            source,
            span,
            "E073_SANDBOX_CAPABILITY",
            format!("`{name}` is not allowed by the sandbox policy"),
        ));
    }
}

fn quota(
    modules: &[(Source, [Count; 3])],
    index: usize,
    name: &str,
    code: &'static str,
    limit: usize,
) -> Option<Diagnostic> {
    let mut counts: Vec<_> = modules
        .iter()
        .filter_map(|(source, counts)| {
            let count = counts[index];
            (count.total != 0).then_some((source, count))
        })
        .collect();
    let total = counts.iter().fold(0usize, |total, (_, count)| {
        total.saturating_add(count.total)
    });
    if total <= limit {
        return None;
    }
    counts.sort_by_key(|(source, count)| (std::cmp::Reverse(count.total), source.uri()));
    let (source, count) = counts[0];
    let mut diagnostic = Diagnostic::at_source(
        source,
        count.first,
        code,
        format!("sandbox {name} limit of {limit} exceeded ({total})"),
    );
    diagnostic
        .related_spans
        .extend(
            counts
                .into_iter()
                .take(3)
                .map(|(source, count)| RelatedSpan {
                    uri: source.uri().to_owned(),
                    span: count.first,
                    message: format!("{} authored {name} contributions", count.total),
                }),
        );
    Some(diagnostic)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_data::MountId;

    #[test]
    fn projected_preflight_counts_bundle_bindings_and_expression_operations() {
        let text = "@fret(1)\nextern readonly amount: Number\nexport component Main() { row(opacity: amount * 0.5, scale: amount + 1.0, gap: 2dp) }\n";
        let blueprint = fret_data::parse_blueprint(text).unwrap();
        let compiled = blueprint.compile(&[]).unwrap();
        let bundle = compiled.bundle().unwrap();
        let mut policy = SandboxPolicy::default();
        policy.limits.max_nodes = 1;
        policy.limits.max_bindings = 2;
        policy.limits.max_expr_ops = 1;
        let blueprint = compiled.documents();
        let diagnostics = preflight(blueprint, Some(bundle), &[], &policy, "main.fret");
        for code in ["E075_SANDBOX_BINDINGS", "E076_SANDBOX_EXPR_OPS"] {
            assert!(
                diagnostics.iter().any(|diagnostic| diagnostic.code == code),
                "{diagnostics:?}"
            );
        }
        assert!(
            diagnostics
                .iter()
                .all(|diagnostic| diagnostic.code != "E070_SANDBOX_NODES"),
            "{diagnostics:?}"
        );
        policy.limits.max_bindings = bundle
            .section_entry(SectionKind::FlatExprDag)
            .unwrap()
            .elem_count as usize;
        policy.limits.max_expr_ops = (0..policy.limits.max_bindings as u32)
            .map(|id| bundle.dag(id).unwrap().reg_types.len())
            .max()
            .unwrap();
        assert!(preflight(blueprint, Some(bundle), &[], &policy, "main.fret").is_empty());
    }

    #[test]
    fn sandbox_rejects_unmatched_projection_records() {
        let source = Source::new("main.fret", "@fret(1)\nexport component Main() { row }\n");
        for uri in ["main.fret", "missing.fret"] {
            let projection = BTreeMap::from([(uri.into(), BTreeMap::from([((0, 1), 1)]))]);
            let diagnostics = preflight_inner(
                [source.clone()],
                Some(projection),
                None,
                &[],
                &SandboxPolicy::default(),
                uri,
            );
            assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
            assert_eq!(diagnostics[0], missing_projection(uri));
        }
    }

    #[test]
    fn wraps_builtin_text_input_honors_builtin_sandbox_tag() {
        let source = Source::new(
            "password.fret",
            r#"@fret(1)
component PasswordBox(inout value: String) wraps headless::TextInput {
    text_input(value <=> value)
}
"#,
        );
        let policy = SandboxPolicy::for_mount(MountId("mod.test".into()));
        let diagnostics = preflight_sources([source], &[], &policy);
        assert!(
            diagnostics.is_empty(),
            "unexpected sandbox diagnostics: {diagnostics:?}"
        );
    }
}
