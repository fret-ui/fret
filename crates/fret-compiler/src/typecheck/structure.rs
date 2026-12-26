//! Structural checks shared by component calls, static skins, and the Mod ABI.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};

use fret_syntax::ast::{self, AstNode, Expr, ParamMode};
use fret_syntax::{BuiltinDirective, SyntaxKind as K, SyntaxNode};

use super::nodes::RootController;
use crate::linker::{BindingValue, LinkedProgram};
use crate::{
    CompilerDiagnostic, ComponentContracts, ForwardedRoot, PackageRole, SlotContract, SlotField,
};

mod channels;
mod handles;
mod host_slots;
pub(crate) use host_slots::entry_host_slots;
#[path = "lints/mod.rs"]
pub(super) mod lints;
use handles::{check_handles, lacks_portal_host};
mod motion;
mod recursion;
pub(super) use recursion::MAX_CLONES;
mod slots;

pub(super) use channels::place_name;
use channels::{Channel, Channels};

pub(super) use slots::parent_nodes;
use slots::{Flow, Slots, check_fills, check_slot_root, collect_slots, repeated_fills, root_style};

use motion::{
    Frames, check_track_limit, collect_frames, directive_caps, split_numeric, track_peak,
};
pub(super) use motion::{evaluate_when, measure, milliseconds};
pub(crate) use motion::{mod_track_peak, motion_timing, motion_track_name};

use fret_loader::schema::{BuiltinProp, MOD_ALLOWED_CAPS as MOD_CAPS};
pub(crate) use fret_loader::schema::{
    CAP_A11Y, CAP_COMPOSITE, CAP_HIT, CAP_LAYOUT, CAP_MOTION, CAP_PAINT, CAP_TRANSFORM,
    CAP_TYPOGRAPHY,
};

const NATIVE_PART_CAPS: u8 = CAP_PAINT | CAP_TYPOGRAPHY | CAP_MOTION;

#[derive(Debug)]
pub(super) struct SlotE410Ref {
    pub(super) diagnostic_index: usize,
    pub(super) component: Site,
    pub(super) slot_name: String,
    pub(super) fallback_signature: String,
}

#[derive(Debug, Default)]
pub(crate) struct Structure {
    pub(crate) entries: BTreeMap<Site, Vec<String>>,
    pub(crate) public_entries: BTreeSet<String>,
    pub(super) root_entry_names: BTreeMap<Site, Vec<String>>,
    pub(crate) row_template_entries: BTreeMap<Site, Vec<String>>,
    pub(crate) row_templates: Vec<(usize, String, String)>,
    pub(crate) internal_row_entries: BTreeSet<String>,
    pub(crate) export_parts: BTreeMap<(String, String), u8>,
    pub(crate) rom_names: BTreeMap<Site, String>,
    pub(crate) rom_parts: BTreeMap<(String, String), u8>,
    pub(crate) component_contracts: ComponentContracts,
    slot_constraints: BTreeMap<Site, Slots>,
    pub(super) slot_e410_refs: Vec<SlotE410Ref>,
    pub(crate) overrides: Vec<Override>,
    pub(super) conflicting_skins: BTreeSet<Site>,
    pub(super) verified_roots: BTreeMap<Site, ast::Node>,
    pub(super) resolved_roots: BTreeMap<Site, ResolvedRoot>,
    pub(super) single_flow_roots: BTreeSet<Site>,
    pub(super) delegated_only: BTreeSet<Site>,
    pub(super) component_order: Vec<Site>,
    pub(super) recursion: recursion::Recursion,
}

impl Structure {
    pub(super) fn slot_contract(
        &self,
        site: Site,
        name: &str,
        fields: Vec<SlotField>,
    ) -> Option<SlotContract> {
        Some(
            self.slot_constraints
                .get(&site)?
                .get(name)?
                .contract(name, fields),
        )
    }

    pub(crate) fn root_spreads<'a>(
        &'a self,
        program: &'a LinkedProgram,
    ) -> impl Iterator<Item = (Site, ForwardedRoot)> + 'a {
        self.resolved_roots
            .iter()
            .filter_map(|(&site, root)| Some((site, root.forwarded(program)?)))
    }
}

#[derive(Debug, Clone)]
pub(super) struct ResolvedRoot {
    pub(super) module: usize,
    pub(super) tag: String,
    pub(super) controller: Option<RootController>,
    caps: Option<u8>,
}

impl ResolvedRoot {
    pub(super) fn forwarded(&self, program: &LinkedProgram) -> Option<ForwardedRoot> {
        Some(ForwardedRoot {
            path: program.modules.get(self.module)?.path.clone(),
            tag: self.tag.clone(),
            capability_mask: self.caps?,
        })
    }
}

#[derive(Debug)]
pub(crate) struct Override {
    pub(crate) module: usize,
    pub(crate) component: String,
    pub(crate) part: String,
    pub(crate) caps: u8,
    pub(crate) body: SyntaxNode,
}

#[derive(Clone, Copy)]
pub(super) struct Source<'a> {
    pub(super) program: &'a LinkedProgram,
    pub(super) module: usize,
}

type Site = (usize, u32);

impl<'a> Source<'a> {
    fn at(self, node: &SyntaxNode) -> Site {
        (self.module, node.range().start)
    }

    pub(super) fn resolve(self, name: &str) -> Option<(Self, &'a SyntaxNode)> {
        let symbol = self.program.resolve(self.module, name)?;
        Some((
            Self {
                module: symbol.module,
                ..self
            },
            &symbol.node,
        ))
    }

    fn package(self) -> Option<usize> {
        self.program
            .modules
            .get(self.module)
            .map(|module| module.package)
    }

    fn role(self) -> Option<PackageRole> {
        Some(self.program.packages.get(self.package()?)?.manifest.role)
    }

    fn error(
        self,
        diagnostics: &mut Vec<CompilerDiagnostic>,
        code: &str,
        node: &SyntaxNode,
        message: impl Into<String>,
    ) {
        if let Some(module) = self.program.modules.get(self.module) {
            let range = node.range();
            let diagnostic = CompilerDiagnostic::error(
                code,
                &module.path,
                Some((range.start, range.end)),
                message,
            );
            // The syntax pass already diagnoses these two structural errors.
            if !matches!(code, "E414" | "E505")
                || !diagnostics.iter().any(|prior| {
                    prior.code == code
                        && prior.path == module.path
                        && prior
                            .span
                            .is_some_and(|(start, end)| start >= range.start && end <= range.end)
                })
            {
                diagnostics.push(diagnostic);
            }
        }
    }

    fn component(self, node: &ast::Node) -> Option<Site> {
        let (source, symbol) = self.resolve(&name(node.name()?))?;
        (symbol.kind() == K::Component).then(|| source.at(symbol))
    }
}

pub(super) fn name(value: ast::Name) -> String {
    value
        .segments()
        .map(|part| part.text().to_owned())
        .collect::<Vec<_>>()
        .join("::")
}

pub(super) fn key(value: Option<ast::SurfaceKey>) -> Option<String> {
    Some(value?.identifier()?.text().to_owned())
}

fn expr_name(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Name(value) => value.name().map(name),
        Expr::Group(value) => expr_name(&value.expression()?),
        _ => None,
    }
}

pub(super) fn ungroup(mut expression: Expr) -> Option<Expr> {
    while let Expr::Group(group) = expression {
        expression = group.expression()?;
    }
    Some(expression)
}

pub(super) fn dot(expression: &Expr) -> Option<String> {
    let Expr::DotEnum(value) = ungroup(expression.clone())? else {
        return None;
    };
    Some(value.member()?.text().to_owned())
}

pub(super) fn literal(expression: &Expr) -> Option<fret_syntax::SyntaxToken> {
    let Expr::Literal(value) = ungroup(expression.clone())? else {
        return None;
    };
    value.value()
}

pub(super) fn named_argument(directive: &ast::DirectiveAttachment, name: &str) -> Option<Expr> {
    directive
        .payload()?
        .arguments()
        .find(|arg| key(arg.key()).as_deref() == Some(name))?
        .value()
}

pub(super) fn actual_value(actual: &ast::Actual) -> Option<Expr> {
    actual
        .binding()
        .and_then(|binding| binding.expression())
        .or_else(|| actual.expression())
}

pub(super) fn actual(node: &ast::Node, name: &str) -> Option<Expr> {
    node.actuals()?
        .arguments()
        .filter(|arg| key(arg.key()).as_deref() == Some(name))
        .filter_map(|arg| actual_value(&arg))
        .last()
}

pub(super) fn directives(node: &ast::Node) -> impl Iterator<Item = ast::DirectiveAttachment> + '_ {
    node.directives().chain(
        node.items()
            .filter_map(|item| ast::Directive::cast(item.syntax().clone())?.attachment()),
    )
}

pub(super) fn has_directive(node: &ast::Node, kind: BuiltinDirective) -> bool {
    directives(node).any(|directive| directive.builtin() == Some(kind))
}

fn capabilities(
    source: Source<'_>,
    args: ast::TypeArgs,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) -> u8 {
    args.capabilities().fold(0, |mask, value| {
        let bit = match name(value.clone()).as_str() {
            "Layout" => CAP_LAYOUT,
            "Paint" => CAP_PAINT,
            "Composite" => CAP_COMPOSITE,
            "Typography" => CAP_TYPOGRAPHY,
            "Transform" => CAP_TRANSFORM,
            "Motion" => CAP_MOTION,
            "A11y" => CAP_A11Y,
            "Hit" => CAP_HIT,
            _ => {
                source.error(
                    diagnostics,
                    "E412",
                    value.syntax(),
                    "unknown style capability",
                );
                0
            }
        };
        mask | bit
    })
}

pub(super) fn property_caps(property: &str, expression: Option<&Expr>) -> u8 {
    let prop = BuiltinProp::from_name(property);
    let caps = prop.map_or(0, BuiltinProp::mod_caps);
    if matches!(
        prop,
        Some(
            BuiltinProp::Border
                | BuiltinProp::BorderStart
                | BuiltinProp::BorderEnd
                | BuiltinProp::BorderTop
                | BuiltinProp::BorderBottom
        )
    ) && let Some(Expr::Record(record)) = expression.cloned().and_then(ungroup)
    {
        record.items().fold(0, |mask, field| {
            mask | match field {
                ast::RecordEntry::Field(field) => match key(field.key()).as_deref() {
                    Some("color" | "style") => CAP_PAINT,
                    Some("width") => CAP_LAYOUT,
                    _ => caps,
                },
                ast::RecordEntry::Spread(_) => caps,
            }
        })
    } else {
        caps
    }
}

fn capability_names(mask: u8) -> String {
    if mask == 0 {
        return "none".into();
    }
    [
        (CAP_LAYOUT, "Layout"),
        (CAP_PAINT, "Paint"),
        (CAP_COMPOSITE, "Composite"),
        (CAP_TYPOGRAPHY, "Typography"),
        (CAP_TRANSFORM, "Transform"),
        (CAP_MOTION, "Motion"),
        (CAP_A11Y, "A11y"),
        (CAP_HIT, "Hit"),
    ]
    .into_iter()
    .filter_map(|(bit, label)| (mask & bit != 0).then_some(label))
    .collect::<Vec<_>>()
    .join(", ")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CapEntry {
    pub(super) label: String,
    pub(super) caps: u8,
}

#[derive(Clone, Debug, Default)]
pub(super) struct CapRequest {
    pub(super) mask: u8,
    pub(super) entries: Vec<CapEntry>,
}

impl CapRequest {
    fn from_mask(mask: u8) -> Self {
        Self {
            mask,
            entries: Vec::new(),
        }
    }

    fn push(&mut self, label: String, caps: u8) {
        if caps != 0 {
            self.mask |= caps;
            self.entries.push(CapEntry { label, caps });
        }
    }

    pub(super) fn extend(&mut self, other: &Self) {
        self.mask |= other.mask;
        self.entries.extend(other.entries.iter().cloned());
    }

    fn offending_labels(&self, missing: u8) -> Vec<&str> {
        let mut labels = Vec::new();
        for entry in &self.entries {
            if entry.caps & missing != 0 && !labels.contains(&entry.label.as_str()) {
                labels.push(entry.label.as_str());
            }
        }
        labels
    }
}

#[derive(Clone, Copy)]
enum GrantOrigin<'a> {
    Callee(&'a Component),
    LocalDeclaration {
        module: usize,
        span: (u32, u32),
        exported: bool,
    },
}

fn subset(
    source: Source<'_>,
    diagnostics: &mut Vec<CompilerDiagnostic>,
    node: &SyntaxNode,
    requested: &CapRequest,
    granted: u8,
    part: &str,
    origin: Option<GrantOrigin<'_>>,
) {
    let missing = requested.mask & !granted;
    if missing == 0 {
        return;
    }
    let offending = requested.offending_labels(missing);
    let attribution = if offending.is_empty() {
        String::new()
    } else {
        format!(" {}", offending.join(", "))
    };
    let label = if part.is_empty() { "root" } else { part };
    let mut error = CompilerDiagnostic::error(
        "E412",
        &source.program.modules[source.module].path,
        super::span(node),
        format!(
            "part `{label}`{attribution} requires {} but the granted capabilities are {}",
            capability_names(missing),
            capability_names(granted)
        ),
    );
    match origin {
        Some(GrantOrigin::Callee(callee)) => {
            let declaration = callee.declaration.syntax().descendants().find(|item| {
                if part.is_empty() {
                    return ast::Param::cast(item.clone())
                        .is_some_and(|p| p.root_capabilities().is_some());
                }
                if let Some(spec) = ast::PartSpec::cast(item.clone()) {
                    return spec.is_exported() && key(spec.name()).as_deref() == Some(part);
                }
                ast::ExportPart::cast(item.clone())
                    .is_some_and(|p| key(p.name()).as_deref() == Some(part))
            });
            if let Some(site) = declaration {
                error.related_spans = crate::RelatedSpan {
                    path: source.program.modules[callee.module].path.clone(),
                    span: (site.range().start, site.range().end),
                    message: if part.is_empty() {
                        "root Props grant declared here".into()
                    } else {
                        format!("export part `{part}` declared here")
                    },
                }
                .into();
            }
        }
        Some(GrantOrigin::LocalDeclaration {
            module,
            span,
            exported,
        }) => {
            let kind = if exported { "export part" } else { "part" };
            error.related_spans = crate::RelatedSpan {
                path: source.program.modules[module].path.clone(),
                span,
                message: format!("{kind} `{part}` declared here"),
            }
            .into();
        }
        None => {}
    }
    diagnostics.push(error);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Cardinality {
    pub(super) min: u8,
    pub(super) max: u8,
}

impl Cardinality {
    pub(super) const ZERO: Self = Self { min: 0, max: 0 };
    pub(super) const ONE: Self = Self { min: 1, max: 1 };
    pub(super) const ANY: Self = Self { min: 0, max: 2 };

    pub(super) fn add(self, other: Self) -> Self {
        Self {
            min: (self.min + other.min).min(2),
            max: (self.max + other.max).min(2),
        }
    }

    pub(super) fn either(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }
}

#[derive(Debug)]
struct Component {
    module: usize,
    declaration: ast::Component,
    params: BTreeMap<String, ParamMode>,
    root_caps: Option<u8>,
    verified_root: Option<u32>,
    root_lacks_portal_host: bool,
    slots: Slots,
    parts: BTreeMap<String, u8>,
    roots: Cardinality,
    root_slot: Option<String>,
}

type Components = BTreeMap<Site, Component>;

fn flow_item(node: &SyntaxNode) -> bool {
    matches!(
        node.kind(),
        K::Node | K::IfNode | K::MatchNode | K::ForNode | K::Slot
    )
}

// Each element is one alternative. `None` is the implicit empty else branch.
pub(super) fn branches(node: &SyntaxNode) -> impl Iterator<Item = Option<SyntaxNode>> {
    if let Some(value) = ast::IfNode::cast(node.clone()) {
        return vec![
            value.then_body().map(|body| body.syntax().clone()),
            value.else_branch().and_then(|otherwise| {
                otherwise
                    .body()
                    .map(|body| body.syntax().clone())
                    .or_else(|| otherwise.if_node().map(|branch| branch.syntax().clone()))
            }),
        ]
        .into_iter();
    }
    ast::MatchNode::cast(node.clone())
        .into_iter()
        .flat_map(|value| {
            value
                .arms()
                .map(|arm| arm.body().map(|body| body.syntax().clone()))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .into_iter()
}

pub(super) fn node_directives(node: &ast::Node) -> Vec<ast::DirectiveAttachment> {
    let mut directives = node.directives().collect::<Vec<_>>();
    if let Some(body) = node.body() {
        directives.extend(body.syntax().children().filter_map(|item| {
            ast::DirectiveAttachment::cast(item.clone())
                .or_else(|| ast::Directive::cast(item)?.attachment())
        }));
    }
    directives
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StyleScope {
    Node,
    Skin,
    CallerOverride,
    Mod,
}

fn style_caps(
    source: Source<'_>,
    body: impl IntoIterator<Item = SyntaxNode>,
    frames: &Frames,
    scope: StyleScope,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) -> CapRequest {
    let mut caps = CapRequest::default();
    for item in body {
        match item.kind() {
            K::Property => {
                if let Some(property) = ast::Property::cast(item)
                    && let Some(prop) = key(property.key())
                {
                    let value = property.value();
                    let property_mask = property_caps(&prop, value.as_ref());
                    if matches!(scope, StyleScope::CallerOverride | StyleScope::Mod)
                        && property_mask == 0
                    {
                        source.error(
                            diagnostics,
                            "E412",
                            property.syntax(),
                            format!("`{prop}` is not an overridable style property"),
                        );
                    }
                    if scope == StyleScope::Mod
                        && prop == "cursor"
                        && value.as_ref().and_then(dot).as_deref() == Some("none")
                    {
                        source.error(
                            diagnostics,
                            "E613",
                            property.syntax(),
                            "Mods cannot hide the pointer cursor",
                        );
                    }
                    caps.push(format!("property `{prop}`"), property_mask);
                }
            }
            K::Directive => {
                if let Some(directive) = ast::Directive::cast(item).and_then(|d| d.attachment()) {
                    let mask = directive_caps(
                        source,
                        &directive,
                        frames,
                        scope != StyleScope::Node,
                        scope == StyleScope::Mod,
                        diagnostics,
                    );
                    if let Some(name) = key(directive.key()) {
                        caps.push(format!("directive `@{name}`"), mask);
                    } else {
                        caps.mask |= mask;
                    }
                }
            }
            K::WhenBlock => {
                caps.extend(&style_caps(
                    source,
                    item.children(),
                    frames,
                    scope,
                    diagnostics,
                ));
            }
            _ => {}
        }
    }
    caps
}

fn container_query(node: &SyntaxNode) -> bool {
    node.descendants()
        .filter_map(ast::PostfixField::cast)
        .any(|field| field.receiver().as_ref().and_then(expr_name).as_deref() == Some("container"))
}

#[derive(Debug, Default)]
struct Skin {
    conflicts_with_flip: bool,
    root: CapRequest,
    parts: BTreeMap<String, CapRequest>,
}

type Skins = BTreeMap<Site, Skin>;

fn topological(dependencies: &BTreeMap<Site, BTreeSet<Site>>) -> (Vec<Site>, BTreeSet<Site>) {
    let mut remaining = BTreeMap::new();
    let mut reverse = BTreeMap::<Site, Vec<Site>>::new();
    let mut ready = BTreeSet::new();
    for (&site, required) in dependencies {
        remaining.insert(site, required.len());
        if required.is_empty() {
            ready.insert(site);
        }
        for callee in required {
            reverse.entry(*callee).or_default().push(site);
        }
    }
    let mut ordered = Vec::with_capacity(dependencies.len());
    while let Some(site) = ready.pop_first() {
        ordered.push(site);
        remaining.remove(&site);
        for caller in reverse.get(&site).into_iter().flatten() {
            if let Some(count) = remaining.get_mut(caller) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    ready.insert(*caller);
                }
            }
        }
    }
    (ordered, remaining.into_keys().collect())
}

fn source_at(program: &LinkedProgram, (module, _): Site) -> Source<'_> {
    Source { program, module }
}

pub(super) fn flip_conflict(directive: &ast::DirectiveAttachment) -> bool {
    directive.builtin() == Some(BuiltinDirective::Animation)
        && [
            ("phase", "enter"),
            ("phase", "exit"),
            ("reduced_motion", "keep"),
            ("iterations", "infinite"),
        ]
        .into_iter()
        .any(|(arg, keyword)| {
            named_argument(directive, arg)
                .as_ref()
                .and_then(dot)
                .as_deref()
                == Some(keyword)
        })
}

fn collect_skins(
    program: &LinkedProgram,
    frames: &Frames,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) -> Skins {
    let mut definitions = BTreeMap::new();
    let mut graph = BTreeMap::<Site, BTreeSet<Site>>::new();
    let mut mod_closure = BTreeSet::new();
    let compiling_mod = program
        .packages
        .get(program.root)
        .is_some_and(|pkg| pkg.manifest.role == PackageRole::Mod);
    for (module, linked) in program.modules.iter().enumerate() {
        let source = Source { program, module };
        for skin in linked.ast.skins() {
            let site = source.at(skin.syntax());
            let deps = skin
                .body()
                .into_iter()
                .flat_map(|body| body.items().collect::<Vec<_>>())
                .filter_map(|item| ast::SkinSpread::cast(item.syntax().clone()))
                .filter_map(|spread| spread.name().map(name))
                .filter_map(|name| source.resolve(&name))
                .filter(|(_, node)| node.kind() == K::Skin)
                .map(|(origin, node)| origin.at(node))
                .collect();
            graph.insert(site, deps);
            definitions.insert(site, skin);
            if compiling_mod && linked.package == program.root {
                mod_closure.insert(site);
            }
        }
    }
    let mut work: Vec<_> = mod_closure.iter().copied().collect();
    while let Some(site) = work.pop() {
        for dep in graph.get(&site).into_iter().flatten() {
            if mod_closure.insert(*dep) {
                work.push(*dep);
            }
        }
    }
    let (ordered, cyclic) = topological(&graph);
    for site in cyclic {
        if let Some(skin) = definitions.get(&site) {
            source_at(program, site).error(
                diagnostics,
                "E216",
                skin.syntax(),
                "skin spread graph contains a cycle",
            );
        }
    }
    let mut summaries = Skins::new();
    for site in ordered {
        let source = source_at(program, site);
        let Some(body) = definitions.get(&site).and_then(ast::Skin::body) else {
            continue;
        };
        let is_mod = mod_closure.contains(&site);
        let scope = if is_mod {
            StyleScope::Mod
        } else {
            StyleScope::Skin
        };
        let mut summary = Skin {
            conflicts_with_flip: body
                .syntax()
                .descendants()
                .filter_map(ast::DirectiveAttachment::cast)
                .any(|directive| {
                    flip_conflict(&directive)
                        && !directive
                            .syntax()
                            .ancestors()
                            .any(|parent| parent.kind() == K::PartSkin)
                }),
            ..Skin::default()
        };
        for dep in graph.get(&site).into_iter().flatten() {
            if let Some(base) = summaries.get(dep) {
                summary.conflicts_with_flip |= base.conflicts_with_flip;
                summary.root.extend(&base.root);
                for (part, caps) in &base.parts {
                    summary.parts.entry(part.clone()).or_default().extend(caps);
                }
            }
        }
        for part in body
            .items()
            .filter_map(|item| ast::PartSkin::cast(item.syntax().clone()))
        {
            let (Some(name), Some(part_body)) = (key(part.key()), part.body()) else {
                continue;
            };
            let caps = style_caps(
                source,
                part_body.syntax().children(),
                frames,
                scope,
                diagnostics,
            );
            summary.parts.entry(name).or_default().extend(&caps);
            if is_mod {
                let body = part_body.syntax();
                let peak = mod_track_peak(source.program, source.module, body);
                check_track_limit(source, body, peak, diagnostics);
            }
        }
        summary.root.extend(&style_caps(
            source,
            body.syntax().children(),
            frames,
            scope,
            diagnostics,
        ));
        if is_mod {
            // Skin root styles and each part have independent track slots.
            validate_root_tracks(source, body.syntax(), diagnostics);
        }
        summaries.insert(site, summary);
    }
    summaries
}

pub(super) fn check_projected_mod_skins(
    program: &LinkedProgram,
    declarations: &BTreeSet<Site>,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) {
    let frames = collect_frames(program, &mut Vec::new());
    for &module in program.emission_modules() {
        let linked = &program.modules[module];
        let source = Source { program, module };
        if linked.package == program.root {
            continue;
        }
        for skin in linked
            .ast
            .skins()
            .filter(|skin| declarations.contains(&source.at(skin.syntax())))
        {
            let Some(body) = skin.body() else { continue };
            style_caps(
                source,
                body.syntax().children(),
                &frames,
                StyleScope::Mod,
                diagnostics,
            );
            validate_root_tracks(source, body.syntax(), diagnostics);
            for part in body
                .items()
                .filter_map(|item| ast::PartSkin::cast(item.syntax().clone()))
            {
                if let Some(body) = part.body() {
                    let body = body.syntax();
                    style_caps(
                        source,
                        body.children(),
                        &frames,
                        StyleScope::Mod,
                        diagnostics,
                    );
                    check_track_limit(
                        source,
                        body,
                        mod_track_peak(program, module, body),
                        diagnostics,
                    );
                }
            }
        }
    }
}

fn validate_root_tracks(
    source: Source<'_>,
    body: &SyntaxNode,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) {
    let peak = track_peak(
        source,
        body,
        body.descendants().filter(|node| {
            !std::iter::successors(node.parent(), |parent| parent.parent())
                .take_while(|parent| parent.range() != body.range())
                .any(|parent| parent.kind() == K::PartSkin)
        }),
    );
    check_track_limit(source, body, peak, diagnostics);
}

fn attached_skins<'a>(source: Source<'_>, node: &ast::Node, skins: &'a Skins) -> Vec<&'a Skin> {
    let mut pending: Vec<_> = actual(node, "skin").into_iter().collect();
    let mut found = Vec::new();
    while let Some(expr) = pending.pop().and_then(ungroup) {
        let symbol = match expr {
            Expr::Name(value) => value.name(),
            Expr::Call(value) => value.name(),
            Expr::List(list) => {
                for item in list.items() {
                    match item {
                        ast::ListItem::Value(item) => pending.push(item),
                        ast::ListItem::Spread(item) => pending.extend(item.value()),
                    }
                }
                None
            }
            Expr::Ternary(value) => {
                pending.extend(value.operands().skip(1));
                None
            }
            Expr::Match(value) => {
                pending.extend(value.arms().filter_map(|arm| arm.value()));
                None
            }
            Expr::Binary(value) if value.operator().is_some_and(|op| op.kind() == K::Coalesce) => {
                pending.extend(value.operands());
                None
            }
            _ => None,
        };
        if let Some(skin) = symbol
            .map(name)
            .and_then(|name| source.resolve(&name))
            .and_then(|(origin, node)| skins.get(&origin.at(node)))
        {
            found.push(skin);
        }
    }
    found
}

fn ancestor_part_caps(
    source: Source<'_>,
    site: &SyntaxNode,
    name: &str,
    skins: &Skins,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) -> CapRequest {
    let mut hosts = 0;
    let mut caps = CapRequest::default();
    for parent in parent_nodes(site) {
        let mut defines_part = false;
        for skin in attached_skins(source, &parent, skins) {
            if let Some(used) = skin.parts.get(name) {
                defines_part = true;
                caps.extend(used);
            }
        }
        hosts += usize::from(defines_part);
    }
    if hosts > 1 {
        source.error(
            diagnostics,
            "E416",
            site,
            format!("part `{name}` is styled by overlapping ancestor skin hosts"),
        );
    }
    caps
}

struct ComponentCheck<'a, 's> {
    source: Source<'a>,
    components: &'s Components,
    frames: &'s Frames,
    skins: &'s Skins,
    diagnostics: &'s mut Vec<CompilerDiagnostic>,
    slot_refs: &'s mut Vec<SlotE410Ref>,
}

impl ComponentCheck<'_, '_> {
    fn forwarded(
        &mut self,
        node: &SyntaxNode,
        callee: Option<&Component>,
        part: &str,
        requested: Option<u8>,
    ) -> Option<u8> {
        let Some(&inner) = callee.and_then(|callee| callee.parts.get(part)) else {
            self.source.error(
                self.diagnostics,
                "E412",
                node,
                format!("forwarding requires a child component export part `{part}`"),
            );
            return None;
        };
        let requested = requested.unwrap_or(inner);
        subset(
            self.source,
            self.diagnostics,
            node,
            &CapRequest::from_mask(requested),
            inner,
            part,
            callee.map(GrantOrigin::Callee),
        );
        Some(requested)
    }

    fn parts(
        &mut self,
        node: &ast::Node,
        callee: Option<&Component>,
        exported: &mut BTreeMap<String, u8>,
    ) {
        for part in node.parts() {
            let Some(name) = key(part.name()) else {
                continue;
            };
            let ancestor_caps = ancestor_part_caps(
                self.source,
                node.syntax(),
                &name,
                self.skins,
                self.diagnostics,
            );
            let requested = part
                .capabilities()
                .map(|args| capabilities(self.source, args, self.diagnostics));
            let caps = if let Some(inner) = key(part.inner_part()) {
                let Some(caps) = self.forwarded(part.syntax(), callee, &inner, requested) else {
                    continue;
                };
                let (part_label, origin) = if requested.is_some() {
                    (
                        name.as_str(),
                        Some(GrantOrigin::LocalDeclaration {
                            module: self.source.module,
                            span: (part.syntax().range().start, part.syntax().range().end),
                            exported: part.is_exported(),
                        }),
                    )
                } else {
                    (inner.as_str(), callee.map(GrantOrigin::Callee))
                };
                subset(
                    self.source,
                    self.diagnostics,
                    part.syntax(),
                    &ancestor_caps,
                    caps,
                    part_label,
                    origin,
                );
                caps
            } else if let Some(callee) = callee {
                let caps = requested.or(callee.root_caps).unwrap_or(NATIVE_PART_CAPS);
                let mut root_req = ancestor_caps;
                root_req.mask |= caps;
                root_style(self.source, node, callee, &root_req, self.diagnostics);
                caps
            } else {
                requested.unwrap_or(NATIVE_PART_CAPS)
            };
            if part.is_exported() {
                self.record_part(part.syntax(), exported, name, caps);
            }
        }
        for part in node.body().iter().flat_map(ast::NodeBody::exported_parts) {
            let (Some(name), Some(inner)) = (key(part.name()), key(part.inner_part())) else {
                continue;
            };
            let requested = part
                .capabilities()
                .map(|args| capabilities(self.source, args, self.diagnostics));
            if let Some(caps) = self.forwarded(part.syntax(), callee, &inner, requested) {
                let ancestor_caps = ancestor_part_caps(
                    self.source,
                    node.syntax(),
                    &name,
                    self.skins,
                    self.diagnostics,
                );
                let (part_label, origin) = if requested.is_some() {
                    (
                        name.as_str(),
                        Some(GrantOrigin::LocalDeclaration {
                            module: self.source.module,
                            span: (part.syntax().range().start, part.syntax().range().end),
                            exported: true,
                        }),
                    )
                } else {
                    (inner.as_str(), callee.map(GrantOrigin::Callee))
                };
                subset(
                    self.source,
                    self.diagnostics,
                    part.syntax(),
                    &ancestor_caps,
                    caps,
                    part_label,
                    origin,
                );
                self.record_part(part.syntax(), exported, name, caps);
            }
        }
    }

    fn record_part(
        &mut self,
        site: &SyntaxNode,
        parts: &mut BTreeMap<String, u8>,
        name: String,
        caps: u8,
    ) {
        let original = parts.entry(name.clone()).or_insert(caps);
        if *original != caps {
            self.source.error(
                self.diagnostics,
                "E417",
                site,
                format!("export part `{name}` must declare the same capabilities at every site"),
            );
        }
    }

    fn call_style(&mut self, node: &ast::Node, callee: Option<&Component>) {
        let mut caps = CapRequest::default();
        let mut styles_root = false;
        if let Some(callee) = callee {
            for arg in node.actuals().iter().flat_map(ast::Actuals::arguments) {
                let Some(property) = key(arg.key()) else {
                    continue;
                };
                if callee.params.contains_key(&property) {
                    continue;
                }
                if property == "skin" {
                    styles_root = true;
                    for skin in attached_skins(self.source, node, self.skins) {
                        caps.extend(&skin.root);
                    }
                } else {
                    let mask = property_caps(&property, actual_value(&arg).as_ref());
                    styles_root |= mask != 0;
                    caps.push(format!("property `{property}`"), mask);
                }
            }
        }
        for directive in directives(node) {
            let mask = directive_caps(
                self.source,
                &directive,
                self.frames,
                false,
                false,
                self.diagnostics,
            );
            styles_root |= mask != 0;
            if let Some(name) = key(directive.key()) {
                caps.push(format!("directive `@{name}`"), mask);
            } else {
                caps.mask |= mask;
            }
        }
        for item in node.items() {
            if let Some(when) = ast::WhenBlock::cast(item.syntax().clone()) {
                styles_root = true;
                caps.extend(&style_caps(
                    self.source,
                    when.syntax().children(),
                    self.frames,
                    StyleScope::Node,
                    self.diagnostics,
                ));
            }
            if let Some(override_part) = ast::OverridePart::cast(item.syntax().clone()) {
                let (Some(name), Some(body)) = (key(override_part.name()), override_part.body())
                else {
                    continue;
                };
                let requested = style_caps(
                    self.source,
                    body.syntax().children(),
                    self.frames,
                    StyleScope::CallerOverride,
                    self.diagnostics,
                );
                if let Some(&granted) = callee.and_then(|callee| callee.parts.get(&name)) {
                    subset(
                        self.source,
                        self.diagnostics,
                        body.syntax(),
                        &requested,
                        granted,
                        &name,
                        callee.map(GrantOrigin::Callee),
                    );
                } else {
                    self.source.error(
                        self.diagnostics,
                        "E412",
                        body.syntax(),
                        format!("caller override requires a child component export part `{name}`"),
                    );
                }
                if container_query(body.syntax()) {
                    self.source.error(
                        self.diagnostics,
                        "E412",
                        body.syntax(),
                        "caller overrides cannot query a container across the component boundary",
                    );
                }
            }
        }
        if let Some(callee) = callee {
            if styles_root {
                root_style(self.source, node, callee, &caps, self.diagnostics);
            } else if callee.roots != Cardinality::ONE
                && (directives(node).next().is_some()
                    || node
                        .items()
                        .any(|item| item.syntax().kind() == K::CommandContext))
            {
                self.source.error(
                    self.diagnostics,
                    "E412",
                    node.syntax(),
                    "caller node attachments require a single-root component",
                );
            }
        }
    }

    fn verify_root(
        &mut self,
        component: &ast::Component,
        body: &SyntaxNode,
        declares_root: bool,
        cardinality: Cardinality,
    ) -> Option<ast::Node> {
        let mut roots = body.children().filter(flow_item);
        let root = roots
            .next()
            .and_then(ast::Node::cast)
            .filter(|_| roots.next().is_none() && cardinality == Cardinality::ONE);
        let requires_root = declares_root || component.wraps().is_some();
        if requires_root && root.is_none() {
            self.source.error(
                self.diagnostics,
                "E411",
                body,
                "wraps and ...root: Props require a single root node",
            );
        }
        let mut spreads = body.descendants().filter_map(ast::RootSpread::cast);
        let Some(first) = spreads.next() else {
            if declares_root && root.is_some() {
                self.source.error(
                    self.diagnostics,
                    "E_UNUSED_ROOT_SPREAD",
                    body,
                    "the declared ...root must be spread on the root node",
                );
                return None;
            }
            return root;
        };
        let mut valid = root.is_some();
        for (index, spread) in std::iter::once(first).chain(spreads).enumerate() {
            let enclosing = spread.syntax().parent().and_then(SyntaxNode::parent);
            let on_root = enclosing
                .zip(root.as_ref())
                .is_some_and(|(node, root)| node.range() == root.syntax().range());
            let error = if !declares_root {
                "...root requires a declared ...root: Props parameter"
            } else if root.is_none() {
                continue;
            } else if !on_root {
                "...root can only be spread on the root node"
            } else if index != 0 {
                "...root can only be spread once"
            } else {
                continue;
            };
            valid = false;
            self.source
                .error(self.diagnostics, "E411", spread.syntax(), error);
        }
        root.filter(|_| valid)
    }

    fn run(
        &mut self,
        component: &ast::Component,
        repeated_regions: &mut Vec<(u32, u32)>,
    ) -> Option<Component> {
        let body = component.body()?;
        let mut params = BTreeMap::new();
        let mut channels = BTreeMap::new();
        let mut root_caps = None;
        for parameter in component
            .parameters()
            .into_iter()
            .flat_map(|params| params.parameters().collect::<Vec<_>>())
        {
            let mode = parameter.mode();
            if let Some(value) = parameter.root_capabilities() {
                root_caps = Some(capabilities(self.source, value, self.diagnostics));
            }
            if mode == ParamMode::RequiredInout && parameter.default_value().is_some() {
                self.source.error(
                    self.diagnostics,
                    "E414",
                    parameter.syntax(),
                    "inout! cannot declare a default",
                );
            }
            if let Some(name) = parameter.name().map(name) {
                params.insert(name.clone(), mode);
                channels.insert(
                    name,
                    match mode {
                        ParamMode::RequiredInout => Channel::Writable,
                        ParamMode::Inout => Channel::MaybeWritable,
                        _ => Channel::Value,
                    },
                );
            }
        }
        for item in component.items() {
            match item.syntax().kind() {
                K::State | K::Computed | K::Out => {
                    if let Some(name) = ast::child::<ast::Name>(item.syntax()).map(name) {
                        channels.insert(
                            name,
                            if item.syntax().kind() == K::State {
                                Channel::Writable
                            } else {
                                Channel::Value
                            },
                        );
                    }
                }
                _ => {}
            }
        }
        Channels {
            source: self.source,
            components: self.components,
            diagnostics: self.diagnostics,
            scopes: vec![channels],
        }
        .block(body.syntax(), []);

        let mut slots = collect_slots(
            self.source,
            self.components,
            component,
            body.syntax(),
            self.diagnostics,
        );
        let repeated = repeated_fills(self.source, self.components, component, &mut slots);
        check_handles(
            self.source,
            self.components,
            component,
            &repeated,
            self.diagnostics,
        );
        repeated_regions.extend(repeated);
        for declaration in body
            .syntax()
            .descendants()
            .filter(|node| matches!(node.kind(), K::Slot | K::SlotDelegation))
        {
            let id = slots::slot_name(&declaration);
            if let Some(slot) = slots.get_mut(&id)
                && let Some(parts) = slot.parts.get(&declaration.range().start)
            {
                for part in parts {
                    slot.part_caps.extend(&ancestor_part_caps(
                        self.source,
                        &declaration,
                        part,
                        self.skins,
                        self.diagnostics,
                    ));
                }
            }
        }
        let flow = Flow {
            source: self.source,
            components: self.components,
            slots: &slots,
        };
        let owner_site = self.source.at(component.syntax());
        let mut fallbacks = BTreeMap::<String, Cardinality>::new();
        for declaration in body
            .syntax()
            .descendants()
            .filter(|node| matches!(node.kind(), K::Slot | K::SlotDelegation))
        {
            let name = slots::slot_name(&declaration);
            let delegated = ast::SlotDelegation::cast(declaration.clone());
            let fallback = ast::Slot::cast(declaration)
                .and_then(|slot| slot.body())
                .or_else(|| delegated.as_ref().and_then(ast::SlotDelegation::body));
            let count = if let Some(fallback) = &fallback {
                flow.one(fallback.syntax())
            } else {
                delegated
                    .as_ref()
                    .map_or(Cardinality::ZERO, |slot| flow.inherited_fallback(slot))
            };
            if let Some(fallback) = fallback
                && let Some(slot) = slots.get(&name)
            {
                check_slot_root(
                    &flow,
                    owner_site,
                    slot,
                    fallback.syntax(),
                    &fallback.syntax().children().collect::<Vec<_>>(),
                    self.diagnostics,
                    self.slot_refs,
                );
            }
            fallbacks
                .entry(name)
                .and_modify(|existing| *existing = existing.either(count))
                .or_insert(count);
        }

        let roots = flow.one(body.syntax());
        let verified_root = self.verify_root(component, body.syntax(), root_caps.is_some(), roots);
        let root_callee = verified_root
            .as_ref()
            .and_then(|root| self.source.component(root));
        if let Some(caps) = root_caps
            && let Some(root) = &verified_root
            && let Some(callee) = root_callee.and_then(|site| self.components.get(&site))
        {
            root_style(
                self.source,
                root,
                callee,
                &CapRequest::from_mask(caps),
                self.diagnostics,
            );
        }
        // Callee contracts are available in dependency order, using each root's lexical module.
        let root_lacks_portal_host = verified_root
            .as_ref()
            .is_some_and(|root| lacks_portal_host(root, root_callee, self.components));
        let root_slot = flow.root_slot(body.syntax());
        let mut parts = BTreeMap::new();
        for node in body.syntax().descendants().filter_map(ast::Node::cast) {
            if node.name().map(name).as_deref() == Some("frame")
                && let Some(body) = node.body()
                && flow.one(body.syntax()).max > 1
            {
                self.source.error(
                    self.diagnostics,
                    "E301",
                    body.syntax(),
                    "frame accepts at most one flow child",
                );
            }
            let callee_site = self.source.component(&node);
            let callee = callee_site.and_then(|site| self.components.get(&site));
            self.parts(&node, callee, &mut parts);
            self.call_style(&node, callee);
            if let (Some(callee_site), Some(callee)) = (callee_site, callee) {
                check_fills(
                    &flow,
                    &node,
                    callee_site,
                    callee,
                    self.diagnostics,
                    self.slot_refs,
                );
            }
        }
        for (name, fallback) in fallbacks {
            if let Some(slot) = slots.get_mut(&name) {
                slot.fallback = fallback;
            }
        }
        Some(Component {
            module: self.source.module,
            declaration: component.clone(),
            params,
            root_caps,
            verified_root: verified_root.map(|node| node.syntax().range().start),
            root_lacks_portal_host,
            slots,
            parts,
            roots,
            root_slot,
        })
    }
}

fn public_components(
    program: &LinkedProgram,
    modules: impl IntoIterator<Item = usize>,
    selectable_entry: Option<usize>,
) -> BTreeMap<String, Site> {
    let mut exports = BTreeMap::new();
    for module in modules {
        for (name, symbol) in program.module_exports(module) {
            if symbol.node.kind() == K::Component {
                exports.insert(name.to_owned(), (symbol.module, symbol.node.range().start));
            }
        }
        if selectable_entry == Some(module)
            && let Some(linked) = program.modules.get(module)
        {
            for component in linked.ast.components() {
                if let Some(name) = component.name().map(name) {
                    exports.insert(name, (module, component.syntax().range().start));
                }
            }
        }
    }
    exports
}

fn check_overrides(
    program: &LinkedProgram,
    components: &Components,
    rom_names: &BTreeMap<Site, String>,
    frames: &Frames,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) -> Vec<Override> {
    let mut overrides = Vec::new();
    let mut targets = BTreeSet::new();
    let Some(root) = program.packages.get(program.root) else {
        return overrides;
    };
    if root.manifest.role != PackageRole::Mod {
        return overrides;
    }
    for (module, linked) in program
        .modules
        .iter()
        .enumerate()
        .filter(|(_, module)| module.package == program.root)
    {
        let source = Source { program, module };
        for patch in linked.ast.mod_overrides() {
            let (Some(target), Some(body)) = (patch.component().map(name), patch.body()) else {
                continue;
            };
            let mut resolved = None;
            if root.target.is_some() {
                resolved = program
                    .resolve_mod_component(module, &target)
                    .and_then(|symbol| {
                        let site = (symbol.module, symbol.node.range().start);
                        Some((rom_names.get(&site)?, site))
                    });
                if resolved.is_none() {
                    source.error(
                        diagnostics,
                        "E412",
                        patch.syntax(),
                        format!(
                            "Mod target `{target}` is not a public component of the host package"
                        ),
                    );
                }
            }
            for part in body.parts() {
                let (Some(part_name), Some(body)) = (key(part.key()), part.body()) else {
                    continue;
                };
                let caps = style_caps(
                    source,
                    body.syntax().children(),
                    frames,
                    StyleScope::Mod,
                    diagnostics,
                );
                let peak = mod_track_peak(program, module, body.syntax());
                check_track_limit(source, body.syntax(), peak, diagnostics);
                subset(
                    source,
                    diagnostics,
                    body.syntax(),
                    &caps,
                    MOD_CAPS,
                    &part_name,
                    resolved
                        .as_ref()
                        .and_then(|(_, site)| components.get(site))
                        .map(GrantOrigin::Callee),
                );
                if container_query(body.syntax()) {
                    source.error(
                        diagnostics,
                        "E412",
                        body.syntax(),
                        "Mod overrides cannot query a container across the host boundary",
                    );
                }
                let component = if let Some((canonical, site)) = &resolved {
                    let Some(&granted) = components
                        .get(site)
                        .and_then(|component| component.parts.get(&part_name))
                    else {
                        source.error(
                            diagnostics,
                            "E412",
                            part.syntax(),
                            format!("host component `{target}` has no export part `{part_name}`"),
                        );
                        continue;
                    };
                    subset(
                        source,
                        diagnostics,
                        body.syntax(),
                        &caps,
                        granted,
                        &part_name,
                        components.get(site).map(GrantOrigin::Callee),
                    );
                    (*canonical).clone()
                } else if root.target.is_none() {
                    target.clone()
                } else {
                    continue;
                };
                if !targets.insert((component.clone(), part_name.clone())) {
                    source.error(
                        diagnostics,
                        "E412",
                        part.syntax(),
                        format!("duplicate Mod override for `{component}.{part_name}`"),
                    );
                    continue;
                }
                overrides.push(Override {
                    module,
                    component,
                    part: part_name,
                    caps: caps.mask,
                    body: body.syntax().clone(),
                });
            }
        }
    }
    overrides
}

fn part_endpoints(
    program: &LinkedProgram,
    package: usize,
    definitions: &BTreeMap<Site, ast::Component>,
    components: &Components,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) -> BTreeMap<Site, String> {
    let modules = program.package_modules(package);
    let mut exposed = BTreeSet::new();
    let mut facades = BTreeSet::new();
    let mut pending: Vec<_> = program.packages[package]
        .entry
        .into_iter()
        .chain(program.facade_modules(package))
        .collect();
    while let Some(module) = pending.pop() {
        if facades.insert(module) {
            for (_, binding) in program.public_bindings(module) {
                match binding {
                    BindingValue::Symbol(symbol) if symbol.node.kind() == K::Component => {
                        exposed.insert((symbol.module, symbol.node.range().start));
                    }
                    BindingValue::Namespace(module) => pending.push(*module),
                    BindingValue::Symbol(_) => {}
                }
            }
        }
    }
    let mut names = BTreeMap::new();
    let mut sites_by_name = BTreeMap::<String, Vec<Site>>::new();
    for (&site, component) in definitions {
        if modules.contains(&site.0)
            && let Some(name) = component.name().map(name)
        {
            sites_by_name.entry(name).or_default().push(site);
        }
    }
    let mut endpoints = BTreeMap::new();
    for (name, sites) in sites_by_name {
        for &site in &sites {
            let mut endpoint = name.clone();
            if exposed.contains(&site)
                && components.get(&site).is_some_and(|component| {
                    sites.iter().filter(|&&other| other != site).any(|other| {
                        components.get(other).is_some_and(|other| {
                            component
                                .parts
                                .keys()
                                .any(|part| other.parts.contains_key(part))
                        })
                    })
                })
                && let Some((package, path)) = program.module_identity(site.0)
            {
                endpoint = format!("{package}/{path}::{name}");
            }
            if let Some(component) = components.get(&site) {
                for part in component.parts.keys() {
                    let key = (
                        crate::blake3_64(endpoint.as_bytes()),
                        crate::blake3_64(part.as_bytes()),
                    );
                    if let Some(other) = endpoints.insert(key, site)
                        && (exposed.contains(&site) || exposed.contains(&other))
                    {
                        source_at(program, site).error(
                            diagnostics,
                            "E412",
                            definitions[&site].syntax(),
                            format!("Mod ABI name collision for `{endpoint}.{part}`"),
                        );
                    }
                }
            }
            names.insert(site, endpoint);
        }
    }
    names
}

pub(crate) fn check_structure(
    program: &LinkedProgram,
    catalogs: &crate::catalog::PackageCatalogs,
    diagnostics: &mut Vec<CompilerDiagnostic>,
    collect_contracts: bool,
    cache: &crate::CompiledPackageCache,
) -> Structure {
    let frames = collect_frames(program, diagnostics);
    let skins = collect_skins(program, &frames, diagnostics);
    let mut definitions = BTreeMap::new();
    let mut graph = BTreeMap::new();
    for (module, linked) in program.modules.iter().enumerate() {
        let source = Source { program, module };
        for component in linked.ast.components() {
            let site = source.at(component.syntax());
            let deps = component
                .syntax()
                .descendants()
                .filter_map(ast::Node::cast)
                .filter_map(|node| source.component(&node))
                .collect();
            graph.insert(site, deps);
            definitions.insert(site, component);
        }
    }
    let recursion = recursion::Recursion::analyze(program, &definitions, &mut graph, diagnostics);
    let (ordered, cyclic) = topological(&graph);
    for site in cyclic {
        if let Some(component) = definitions.get(&site) {
            source_at(program, site).error(
                diagnostics,
                "E216",
                component.syntax(),
                "component call graph contains a cycle",
            );
        }
    }
    let mut components = Components::new();
    let mut repeated = BTreeMap::<usize, Vec<(u32, u32)>>::new();
    let mut slot_e410_refs = Vec::new();
    let mut checked_groups = BTreeSet::new();
    for &site in &ordered {
        if let Some(group) = recursion.group_id(site)
            && !checked_groups.insert(group)
        {
            continue;
        }
        let sites = recursion.group(site).unwrap_or(std::slice::from_ref(&site));
        for depth in (0..recursion.level_count(sites)).rev() {
            let mut contracts = Vec::new();
            for &site in sites {
                let component = recursion
                    .template(site, depth)
                    .or_else(|| (depth == 0).then(|| definitions.get(&site)).flatten());
                let Some(component) = component else { continue };
                let mut check = ComponentCheck {
                    source: source_at(program, site),
                    components: &components,
                    frames: &frames,
                    skins: &skins,
                    diagnostics,
                    slot_refs: &mut slot_e410_refs,
                };
                if let Some(contract) = check.run(component, repeated.entry(site.0).or_default()) {
                    contracts.push((site, contract));
                }
            }
            for site in sites {
                components.remove(site);
            }
            components.extend(contracts);
        }
    }
    let mut export_parts = BTreeMap::new();
    let mut rom_parts = BTreeMap::new();
    let rom_names = program
        .packages
        .get(program.root)
        .and_then(|package| match package.manifest.role {
            PackageRole::App => Some(program.root),
            PackageRole::Mod => package.target,
            PackageRole::Library => None,
        })
        .map_or_else(BTreeMap::new, |package| {
            part_endpoints(program, package, &definitions, &components, diagnostics)
        });
    let mut entries = BTreeMap::<_, Vec<_>>::new();
    let mut public_entries = BTreeSet::new();
    let mut root_entry_names = BTreeMap::<_, Vec<_>>::new();
    let mut row_template_entries = BTreeMap::<Site, Vec<String>>::new();
    let mut row_templates = Vec::new();
    let mut internal_row_entries = BTreeSet::new();
    let mut row_template_targets = BTreeSet::new();
    if let Some(package) = program
        .packages
        .get(program.root)
        .filter(|package| package.manifest.role == PackageRole::App)
    {
        let mut mount_names = public_components(program, package.entry, package.entry);
        mount_names.retain(|_, site| {
            definitions
                .get(site)
                .is_some_and(|component| component.type_params().is_none())
        });
        for module in package
            .entry
            .into_iter()
            .chain(program.facade_modules(program.root))
        {
            for (name, symbol) in program.module_exports(module) {
                if symbol.node.kind() != K::Component
                    || ast::child::<ast::TypeParams>(&symbol.node).is_some()
                {
                    continue;
                }
                let site = (symbol.module, symbol.node.range().start);
                if Some(module) == package.entry {
                    let names = root_entry_names.entry(site).or_default();
                    if !names.iter().any(|existing| existing == name) {
                        names.push(name.to_owned());
                    }
                }
                if *mount_names.entry(name.to_owned()).or_insert(site) == site {
                    public_entries.insert(name.to_owned());
                }
            }
        }
        for (name, site) in mount_names {
            entries.entry(site).or_default().push(name);
        }
        for (name, site) in public_components(
            program,
            program.emission_modules().iter().copied(),
            package.entry,
        ) {
            if let Some(component) = components.get(&site) {
                for (part, &caps) in &component.parts {
                    export_parts.insert((name.clone(), part.clone()), caps);
                    if let Some(endpoint) = rom_names.get(&site) {
                        rom_parts.insert((endpoint.clone(), part.clone()), caps);
                    }
                }
            }
        }
        let mut used_entry_names: BTreeSet<String> = entries
            .values()
            .flat_map(|names| names.iter().cloned())
            .collect();
        let mut seen_refs = BTreeSet::new();
        for &module in program.emission_modules() {
            let Some(linked) = program.modules.get(module) else {
                continue;
            };
            let source = Source { program, module };
            let refs = row_template_references(&linked.ast);
            for authored in refs {
                if !seen_refs.insert((module, authored.clone())) {
                    continue;
                }
                let Some((origin, target)) = source.resolve(&authored) else {
                    continue;
                };
                if target.kind() != K::Component {
                    continue;
                }
                let Some(component) = ast::Component::cast(target.clone()) else {
                    continue;
                };
                if component.type_params().is_some() {
                    continue;
                }
                let target_site = origin.at(target);
                row_template_targets.insert(target_site);
                let rom_entry = if let Some(existing) =
                    entries.get(&target_site).and_then(|names| names.first())
                {
                    existing.clone()
                } else if let Some(existing) = row_template_entries
                    .get(&target_site)
                    .and_then(|names| names.first())
                {
                    existing.clone()
                } else {
                    let comp_name = component
                        .name()
                        .map(name)
                        .unwrap_or_else(|| authored.clone());
                    let preferred =
                        if Some(module) == package.entry && !used_entry_names.contains(&authored) {
                            authored.clone()
                        } else if let Some(entry_mod) = package.entry
                            && let Some(alias) = program.namespace_alias(entry_mod, origin.module)
                            && !used_entry_names.contains(&format!("{alias}::{comp_name}"))
                        {
                            format!("{alias}::{comp_name}")
                        } else {
                            let pkg = program
                                .modules
                                .get(origin.module)
                                .and_then(|m| program.packages.get(m.package))
                                .map_or("module", |p| p.manifest.name.as_str());
                            let base = format!("{pkg}::{comp_name}");
                            if !used_entry_names.contains(&base) {
                                base
                            } else {
                                format!("{base}@{}", origin.module)
                            }
                        };
                    used_entry_names.insert(preferred.clone());
                    internal_row_entries.insert(preferred.clone());
                    row_template_entries
                        .entry(target_site)
                        .or_default()
                        .push(preferred.clone());
                    preferred
                };
                row_templates.push((module, authored, rom_entry));
            }
        }
    }
    let mut lint_row_templates = row_template_targets.clone();
    if program
        .packages
        .get(program.root)
        .is_some_and(|package| package.manifest.role == PackageRole::Library)
    {
        for &module in program.emission_modules() {
            let Some(linked) = program.modules.get(module) else {
                continue;
            };
            let source = Source { program, module };
            lint_row_templates.extend(row_template_references(&linked.ast).into_iter().filter_map(
                |reference| {
                    let (origin, target) = source.resolve(&reference)?;
                    (target.kind() == K::Component).then(|| origin.at(target))
                },
            ));
        }
    }
    lints::check_source_lints(
        program,
        catalogs,
        &repeated,
        &lint_row_templates,
        diagnostics,
        cache,
    );
    let overrides = check_overrides(program, &components, &rom_names, &frames, diagnostics);
    let mut verified_roots = BTreeMap::new();
    let mut delegated = BTreeSet::new();
    let mut standalone = row_template_targets;
    standalone.extend(entries.iter().filter_map(|(&site, names)| {
        names
            .iter()
            .any(|name| public_entries.contains(name))
            .then_some(site)
    }));
    // Find helpers whose only use is as another component's controller root.
    // The controller itself is resolved while checking each call.
    for &site in ordered.iter().rev() {
        let Some(component) = definitions.get(&site) else {
            continue;
        };
        let wraps = component.wraps().is_some();
        let is_delegated = delegated.contains(&site);
        let is_standalone = wraps
            || !is_delegated
            || standalone.contains(&site)
            || component
                .visibility()
                .is_some_and(|visibility| !visibility.is_package());
        if is_standalone {
            standalone.insert(site);
        }
        let root = components
            .get(&site)
            .and_then(|contract| contract.verified_root);
        let source = source_at(program, site);
        for node in component.syntax().descendants().filter_map(ast::Node::cast) {
            let callee = source.component(&node);
            if Some(node.syntax().range().start) == root {
                if let Some(callee) = callee {
                    if wraps || is_delegated {
                        delegated.insert(callee);
                    }
                    if is_standalone && !wraps {
                        standalone.insert(callee);
                    }
                }
                verified_roots.insert(site, node);
            } else if let Some(callee) = callee {
                standalone.insert(callee);
            }
        }
    }
    let mut component_contracts = ComponentContracts::new();
    let mut slot_constraints = BTreeMap::new();
    let mut single_flow_roots = BTreeSet::new();
    let mut resolved_roots = BTreeMap::<Site, ResolvedRoot>::new();
    // The topological order excludes cycles and puts callees before callers.
    for &site in &ordered {
        let (Some(component), Some(root), Some(definition)) = (
            components.get(&site),
            verified_roots.get(&site),
            definitions.get(&site),
        ) else {
            continue;
        };
        let source = source_at(program, site);
        let controller = super::catalog::root_controller(program, catalogs, site.0, definition);
        if let Some(callee) = source.component(root) {
            if let Some(terminal) = resolved_roots.get(&callee) {
                let mut forwarded = terminal.clone();
                forwarded.caps = forwarded
                    .caps
                    .zip(component.root_caps)
                    .map(|(inner, outer)| inner & outer);
                forwarded.controller = forwarded.controller.or(controller);
                resolved_roots.insert(site, forwarded);
            }
        } else if let Some(tag) = root.name() {
            resolved_roots.insert(
                site,
                ResolvedRoot {
                    module: site.0,
                    tag: name(tag),
                    controller,
                    caps: component.root_caps,
                },
            );
        }
    }
    if collect_contracts {
        for ((module, start), component) in components {
            if component.roots == Cardinality::ONE {
                single_flow_roots.insert((module, start));
            }
            if !component.slots.is_empty() {
                slot_constraints.insert((module, start), component.slots);
            }
            if (!component.parts.is_empty() || component.root_caps.is_some())
                && let Some(source) = program.modules.get(module)
            {
                let contract = component_contracts
                    .entry(source.path.clone())
                    .or_default()
                    .entry(start)
                    .or_default();
                contract.parts = component.parts;
                contract.root_capability_mask = component.root_caps;
            }
        }
    }
    Structure {
        entries,
        public_entries,
        root_entry_names,
        row_template_entries,
        row_templates,
        internal_row_entries,
        export_parts,
        rom_names,
        rom_parts,
        component_contracts,
        slot_constraints,
        slot_e410_refs,
        overrides,
        conflicting_skins: skins
            .iter()
            .filter_map(|(&site, skin)| skin.conflicts_with_flip.then_some(site))
            .collect(),
        verified_roots,
        resolved_roots,
        single_flow_roots,
        delegated_only: delegated.difference(&standalone).copied().collect(),
        component_order: ordered,
        recursion,
    }
}

fn row_template_references(linked: &ast::Module) -> Vec<String> {
    let mut refs = Vec::new();
    for node in linked.syntax().descendants() {
        let expr = match node.kind() {
            K::Actual => ast::Actual::cast(node)
                .filter(|arg| key(arg.key()).as_deref() == Some("row_template"))
                .and_then(|arg| actual_value(&arg)),
            K::Property => ast::Property::cast(node)
                .filter(|prop| key(prop.key()).as_deref() == Some("row_template"))
                .and_then(|prop| prop.value()),
            K::Param => ast::Param::cast(node)
                .filter(|param| param.name().map(name).as_deref() == Some("row_template"))
                .and_then(|param| param.default_value()),
            _ => None,
        };
        if let Some(expr) = expr {
            for sub in expr.syntax().descendants().filter_map(Expr::cast) {
                if let Some(token) =
                    literal(&sub).filter(|t| matches!(t.kind(), K::String | K::Raw))
                    && let Some(text) = fret_syntax::decode_string_literal(token.text())
                    && !text.is_empty()
                {
                    refs.push(text);
                }
            }
        }
    }
    refs
}
