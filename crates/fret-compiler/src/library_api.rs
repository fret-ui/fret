//! Source compatibility of the public facades of a compiled Fret library.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    CompilerDiagnostic, PublicType, PublicTypeGraph, ResolvedLintConfig, SlotCardinality,
    SlotContract,
};

pub(crate) const VERSION: u32 = 3;
const INCOMPLETE: &str = "library_snapshot_incomplete: missing or unsupported declaration graph. Regenerate the baseline from its original revision.";
const TRUNCATED: &str =
    "library_snapshot_incomplete: public type expansion exceeded the snapshot budget";

/// A dependency graph node. Routes contain only manifest dependency names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencyPackage {
    pub(crate) name: String,
    pub(crate) major: u16,
    pub(crate) route: String,
    pub(crate) namespace: Option<String>,
}

// Provider index, manifest export path, qualified name, and optional alias arity and type ID.
pub(crate) type DependencyBinding = (usize, String, String, Option<(usize, String)>);

/// A completed external declaration index. Private declarations have no bindings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencyIdentity {
    pub(crate) owner: usize,
    pub(crate) bindings: BTreeSet<DependencyBinding>,
}

pub(crate) type DependencyExports = BTreeMap<String, DependencyIdentity>;

/// A checked library's public source API, indexed by manifest export path and visible name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct LibraryApiSnapshot {
    /// Declaration graph and default fingerprint format version.
    pub schema_version: u32,
    /// Diagnostic source names keyed by snapshot-local declaration ID.
    pub provenance: BTreeMap<String, String>,
    /// Importable package name.
    pub package: String,
    /// Public facade paths and their symbols, including re-exported aliases.
    pub exports: BTreeMap<String, BTreeMap<String, LibrarySymbol>>,
    /// Public bindings of modules reached through exported namespaces.
    #[serde(default)]
    pub namespaces: BTreeMap<String, BTreeMap<String, LibrarySymbol>>,
    /// Nominal declarations reachable from public signatures, including private definitions.
    pub nominal_types: BTreeMap<String, LibrarySymbol>,
    /// Linked packages used by the external declaration index.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependency_packages: Vec<DependencyPackage>,
    /// Whether dependency facade expansion exhausted its shared visit budget.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated_dependency_exports: bool,
    /// Importable bindings per external declaration, including indexed private types.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependency_exports: DependencyExports,
    /// Structured types indexed by the type IDs in the signatures.
    #[serde(default, skip_serializing_if = "PublicTypeGraph::is_empty")]
    pub type_graph: PublicTypeGraph,
    /// Whether at least one public type label exceeded the expansion budget.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated_types: bool,
}

impl LibraryApiSnapshot {
    fn dependency_identity(&self, id: &str) -> Result<Option<&DependencyIdentity>, ()> {
        if let Some(identity) = self.dependency_exports.get(id) {
            let valid = |i| {
                self.dependency_packages
                    .get(i)
                    .is_some_and(|package: &DependencyPackage| {
                        !package.name.is_empty() && !package.route.is_empty()
                    })
            };
            if !valid(identity.owner)
                || identity.bindings.iter().any(|(provider, path, name, _)| {
                    !valid(*provider) || path.is_empty() || name.is_empty()
                })
            {
                return Err(());
            }
            return Ok(Some(identity));
        }
        // Older graphs have no binding table. Only use provenance to recognize
        // local declarations, never to match declaration locations across builds.
        self.provenance
            .get(id)
            .and_then(|origin| origin.strip_prefix(&self.package))
            .filter(|suffix| suffix.starts_with('/'))
            .map(|_| None)
            .ok_or(())
    }

    /// Reads a JSON baseline and rejects duplicate keys at every depth.
    pub fn from_json(source: &str) -> Result<Self, String> {
        let value = crate::json::parse(source).map_err(|error| error.to_string())?;
        if let crate::json::JsonValue::Object(fields) = &value
            && fields.contains_key("exports")
            && (!fields.contains_key("schema_version")
                || !fields.contains_key("provenance")
                || !fields.contains_key("nominal_types"))
        {
            return Err(INCOMPLETE.into());
        }
        if let crate::json::JsonValue::Object(fields) = &value
            && fields.contains_key("dependency_exports")
            && !fields.contains_key("dependency_packages")
            && !matches!(
                fields.get("truncated_dependency_exports"),
                Some(crate::json::JsonValue::Bool(true))
            )
        {
            return Err(INCOMPLETE.into());
        }
        let snapshot = Self::deserialize(value).map_err(|error| error.to_string())?;
        if snapshot.schema_version != VERSION {
            return Err(INCOMPLETE.into());
        }
        Ok(snapshot)
    }

    fn missing_namespace(&self) -> Option<&str> {
        self.exports
            .values()
            .chain(self.namespaces.values())
            .flat_map(BTreeMap::values)
            .find_map(|symbol| match symbol {
                LibrarySymbol::Namespace { module } if !self.namespaces.contains_key(module) => {
                    Some(module.as_str())
                }
                _ => None,
            })
    }
}

/// Source signature behind a visible export name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LibrarySymbol {
    /// A binding to a struct, enum, or token declaration in the graph.
    Nominal {
        /// Snapshot-local ID shared with type labels.
        id: String,
    },
    /// An exported namespace, with public bindings stored in the snapshot's module table.
    Namespace {
        /// Package and package-relative module identity.
        module: String,
    },
    /// Component invocation, slot fill, and part override contract.
    Component {
        /// Number of generic type arguments.
        type_parameters: usize,
        /// Named component inputs and write channels.
        parameters: BTreeMap<String, LibraryParameter>,
        /// Read-only `out` ports and their resolved types.
        outputs: BTreeMap<String, String>,
        /// Event names and ordered payloads.
        events: BTreeMap<String, Vec<EventField>>,
        /// Effective fills indexed by slot name.
        slots: BTreeMap<String, SlotContract>,
        /// Exported parts and their effective capability grants.
        parts: BTreeMap<String, u8>,
        /// Capability grant accepted through `...root`, if present.
        root_capability_mask: Option<u8>,
        /// Whether this component supplies exactly one flow root.
        single_flow_root: bool,
        /// Native node tag receiving forwarded root properties.
        forwarded_root_tag: Option<String>,
    },
    /// A pure function's positional call signature.
    Function {
        /// Number of generic type arguments.
        type_parameters: usize,
        /// Inputs in declaration order.
        parameters: Vec<NamedLibraryParameter>,
        /// Resolved return type.
        returns: String,
    },
    /// An exported constant's value type.
    Constant {
        /// Checked type, including any source-level constraint.
        ty: String,
    },
    /// A context's type and default.
    Context {
        /// Type and default used by context consumers.
        value: LibraryParameter,
    },
    /// Fields that consumers may construct and read.
    Struct {
        /// Number of generic type arguments.
        type_parameters: usize,
        /// Field types and default availability.
        fields: BTreeMap<String, LibraryParameter>,
    },
    /// Variants and optional payload types.
    Enum {
        /// Number of generic type arguments.
        type_parameters: usize,
        /// Named variants and their resolved payload types.
        variants: BTreeMap<String, Option<String>>,
    },
    /// Named, typed token paths.
    Tokens {
        /// Token paths and their resolved types.
        fields: BTreeMap<String, String>,
    },
    /// The token schema on which the theme can be applied.
    Theme {
        /// Package-qualified token schema name.
        schema: String,
    },
    /// The named inputs of a skin.
    Skin {
        /// Skin inputs in positional call order.
        parameters: Vec<NamedLibraryParameter>,
    },
    /// A resolved exported type alias.
    TypeAlias {
        /// Number of generic type arguments.
        type_parameters: usize,
        /// Resolved aliased type.
        ty: String,
    },
    /// Presence and declaration kind of other public symbols.
    Other {
        /// Compiler declaration kind.
        declaration: String,
    },
}

/// A library input that can be supplied by position.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct NamedLibraryParameter {
    /// Name at the declaration site.
    pub name: String,
    /// Checked input contract.
    #[serde(flatten)]
    pub parameter: LibraryParameter,
}

/// A typed input to a component or skin, or a struct field initializer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct LibraryParameter {
    /// Resolved type label.
    #[serde(rename = "type")]
    pub ty: String,
    /// Accepted binding direction.
    pub direction: ParameterDirection,
    /// Whether the declaration supplies a default.
    pub has_default: bool,
    /// Fingerprint of a public default's normalized expression and any resolved value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_fingerprint: Option<String>,
}

/// Read/write channel supported at a component invocation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParameterDirection {
    /// A read binding or a value.
    #[default]
    In,
    /// An optional write channel.
    Inout,
    /// A required write channel.
    RequiredInout,
}

impl LibraryParameter {
    /// Whether callers must supply this input or a writable channel.
    #[must_use]
    pub fn required(&self) -> bool {
        self.direction.required(self.has_default)
    }
}

impl ParameterDirection {
    pub(crate) fn required(self, has_default: bool) -> bool {
        match self {
            Self::In => !has_default,
            Self::Inout => false,
            Self::RequiredInout => true,
        }
    }
}

/// A typed event payload element in declaration order. `None` denotes a positional payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct EventField {
    /// Field label for named payloads.
    pub name: Option<String>,
    /// Resolved payload element type.
    #[serde(rename = "type")]
    pub ty: String,
}

/// Reports source compatibility changes using the candidate package's resolved lint levels.
pub fn diff_library_api(
    old: &LibraryApiSnapshot,
    new: &LibraryApiSnapshot,
    lints: &ResolvedLintConfig,
    manifest_path: &str,
) -> Vec<CompilerDiagnostic> {
    let mut diff = Diff {
        lints,
        manifest_path,
        diagnostics: Vec::new(),
        old,
        new,
        providers: match_packages(&old.dependency_packages, &new.dependency_packages),
        forward: BTreeMap::new(),
        reverse: BTreeMap::new(),
        pending: Vec::new(),
        defaults: Vec::new(),
        compared_namespaces: BTreeSet::new(),
        reported_truncation: false,
        reported_missing_type: false,
    };
    if old.schema_version != VERSION || new.schema_version != VERSION {
        diff.emit("library_breaking_signature", INCOMPLETE.into());
        return diff.diagnostics;
    }
    if old.truncated_dependency_exports || new.truncated_dependency_exports {
        diff.emit(
            "library_breaking_signature",
            "library_snapshot_incomplete: dependency facade expansion exceeded the snapshot budget"
                .into(),
        );
        return diff.diagnostics;
    }
    if old.truncated_types || new.truncated_types {
        diff.emit("library_breaking_signature", TRUNCATED.into());
        return diff.diagnostics;
    }
    if let Some((side, module)) = old
        .missing_namespace()
        .map(|module| ("baseline", module))
        .or_else(|| new.missing_namespace().map(|module| ("candidate", module)))
    {
        diff.emit(
            "library_breaking_signature",
            format!("{INCOMPLETE} The {side} is missing namespace `{module}`."),
        );
        return diff.diagnostics;
    }
    if old.package != new.package {
        diff.emit(
            "library_breaking_export",
            format!("package `{}` was renamed to `{}`", old.package, new.package),
        );
    }
    for (path, symbols) in &old.exports {
        let Some(current) = new.exports.get(path) else {
            diff.emit(
                "library_breaking_export",
                format!("public export path `{path}` was removed"),
            );
            continue;
        };
        diff.exports(&format!("`{path}` export"), symbols, current);
    }
    while let Some((left, right, usage)) = diff.pending.pop() {
        let (Some(previous), Some(current), Some(origin)) = (
            old.nominal_types.get(&left),
            new.nominal_types.get(&right),
            old.provenance.get(&left),
        ) else {
            diff.emit("library_breaking_signature", INCOMPLETE.into());
            continue;
        };
        diff.check_dependency(&usage, &left, &right);
        diff.symbol(
            &format!("{usage} reachable type `{origin}`"),
            previous,
            current,
        );
    }
    for (subject, previous, current) in std::mem::take(&mut diff.defaults) {
        if !diff.same_nominal_default(&previous, &current) {
            diff.emit(
                "library_default_changed",
                format!("{subject} changed its default"),
            );
        }
    }
    diff.diagnostics
}

// Prefer surviving dependency edges. A unique package can move, and a renamed
// intermediary can still be identified by a stable exported namespace. Never
// pair ambiguous siblings by iteration order or by their declaration bodies.
fn match_packages(old: &[DependencyPackage], new: &[DependencyPackage]) -> BTreeMap<usize, usize> {
    fn unique_names(packages: &[DependencyPackage]) -> BTreeMap<(&str, u16), Option<usize>> {
        let mut names = BTreeMap::new();
        for (i, p) in packages.iter().enumerate() {
            names
                .entry((p.name.as_str(), p.major))
                .and_modify(|entry| *entry = None)
                .or_insert(Some(i));
        }
        names
    }
    let previous = unique_names(old);
    let current = unique_names(new);
    let routes: BTreeMap<_, _> = new.iter().enumerate().map(|(i, p)| (&p.route, i)).collect();
    let namespaces: BTreeMap<_, _> = new
        .iter()
        .enumerate()
        .filter_map(|(i, p)| Some((p.namespace.as_ref()?, i)))
        .collect();
    let mut matched = BTreeMap::new();
    let mut used = BTreeSet::new();
    for (i, p) in old.iter().enumerate().filter(|(_, p)| !p.route.is_empty()) {
        let key = (p.name.as_str(), p.major);
        let candidate = routes
            .get(&p.route)
            .copied()
            .filter(|&j| new[j].name == p.name && new[j].major == p.major)
            .or_else(|| {
                previous.get(&key).copied().flatten()?;
                current.get(&key).copied().flatten()
            });
        if let Some(j) = candidate {
            matched.insert(i, j);
            used.insert(j);
        }
    }
    for (i, p) in old.iter().enumerate() {
        if !matched.contains_key(&i)
            && let Some(&j) = p.namespace.as_ref().and_then(|name| namespaces.get(name))
            && new[j].major == p.major
            && (new[j].name == p.name || !current.contains_key(&(p.name.as_str(), p.major)))
            && used.insert(j)
        {
            matched.insert(i, j);
        }
    }
    matched
}

struct Diff<'a> {
    lints: &'a ResolvedLintConfig,
    manifest_path: &'a str,
    diagnostics: Vec<CompilerDiagnostic>,
    old: &'a LibraryApiSnapshot,
    new: &'a LibraryApiSnapshot,
    providers: BTreeMap<usize, usize>,
    forward: BTreeMap<String, (String, String)>,
    reverse: BTreeMap<String, (String, String)>,
    pending: Vec<(String, String, String)>,
    defaults: Vec<(String, String, String)>,
    compared_namespaces: BTreeSet<(String, String)>,
    reported_truncation: bool,
    reported_missing_type: bool,
}

impl Diff<'_> {
    // A bijection on surviving uses doubles as the visited-pair guard. Queue
    // declaration bodies so recursive or very deep graphs never recurse here.
    fn correlate(&mut self, subject: &str, old: &str, new: &str) {
        if let Some((target, previous)) = self.forward.get(old) {
            if target != new {
                self.emit(
                    "library_breaking_signature",
                    format!("nominal type split between {previous} and {subject}"),
                );
            }
        } else if let Some((source, previous)) = self.reverse.get(new) {
            if source != old {
                self.emit(
                    "library_breaking_signature",
                    format!("nominal types merged between {previous} and {subject}"),
                );
            }
        } else {
            self.forward
                .insert(old.into(), (new.into(), subject.into()));
            self.reverse
                .insert(new.into(), (old.into(), subject.into()));
            self.pending.push((old.into(), new.into(), subject.into()));
        }
    }

    // Run after establishing the public-use bijection. Alias types can point
    // back to the same declaration and must share its visited-pair guard.
    fn check_dependency(&mut self, subject: &str, old: &str, new: &str) {
        let (before, after) = match (
            self.old.dependency_identity(old),
            self.new.dependency_identity(new),
        ) {
            (Ok(None), Ok(None)) => return,
            (Ok(Some(before)), Ok(Some(after))) => (before, after),
            (Err(()), _) | (_, Err(())) => {
                self.emit("library_breaking_signature", format!("library_snapshot_incomplete: {subject} lacks a dependency type identity. Regenerate the snapshot from its original revision."));
                return;
            }
            _ => {
                self.emit(
                    "library_breaking_signature",
                    format!("{subject} changed between local and dependency declarations"),
                );
                return;
            }
        };
        let left = &self.old.dependency_packages[before.owner];
        let right = &self.new.dependency_packages[after.owner];
        if self.providers.get(&before.owner) != Some(&after.owner) || left.name != right.name {
            self.emit("library_breaking_signature", format!("{subject} changed dependency identity from `{}@{}` via `{}` to `{}@{}` via `{}`", left.name,left.major,left.route,right.name,right.major,right.route));
            return;
        }
        let current: BTreeMap<_, _> = after
            .bindings
            .iter()
            .map(|(provider, path, name, alias)| ((*provider, path, name), alias))
            .collect();
        for (provider, path, name, alias) in &before.bindings {
            let package = &self.old.dependency_packages[*provider];
            let next = self
                .providers
                .get(provider)
                .and_then(|&p| current.get(&(p, path, name)).copied());
            let change = match (alias, next) {
                (None, Some(None)) => continue,
                (Some((arity, ty)), Some(Some((count, next))))
                    if arity == count && self.same_type(subject, ty, next) =>
                {
                    continue;
                }
                (_, None) => "lost",
                _ => "changed the type of",
            };
            self.emit(
                "library_breaking_signature",
                format!(
                    "{subject} {change} dependency `{}@{}` export `{path}` name `{name}`",
                    package.name, package.major
                ),
            );
        }
    }

    fn same_type(&mut self, subject: &str, old: &str, new: &str) -> bool {
        use PublicType::*;

        let mut pending = vec![(old.to_owned(), new.to_owned())];
        let mut visited = BTreeSet::new();
        while let Some((old, new)) = pending.pop() {
            if old.contains("...") || new.contains("...") {
                // Pre-flag schema v2 snapshots could contain an ellipsis alone.
                if !self.reported_truncation {
                    self.emit("library_breaking_signature", TRUNCATED.into());
                    self.reported_truncation = true;
                }
                continue;
            }
            if !visited.insert((old.clone(), new.clone())) {
                continue;
            }
            let (Some(old), Some(new)) = (
                type_node(&self.old.type_graph, &old),
                type_node(&self.new.type_graph, &new),
            ) else {
                if !self.reported_missing_type {
                    self.emit("library_breaking_signature", INCOMPLETE.into());
                    self.reported_missing_type = true;
                }
                continue;
            };
            match (old.into_owned(), new.into_owned()) {
                (Atom(a), Atom(b)) if a == b => {}
                (Parameter(a), Parameter(b)) if a == b => {}
                (Option(a), Option(b))
                | (List(a), List(b))
                | (Secret(a), Secret(b))
                | (VirtualAdapter(a), VirtualAdapter(b)) => pending.push((a, b)),
                (Tuple(a), Tuple(b)) if a.len() == b.len() => {
                    pending.extend(a.into_iter().zip(b).rev());
                }
                (Record(a), Record(b)) if a.len() == b.len() => {
                    for ((left, ty), (right, new_ty)) in a.into_iter().zip(b).rev() {
                        if left != right {
                            return false;
                        }
                        pending.push((ty, new_ty));
                    }
                }
                (
                    Nominal {
                        declaration: a,
                        arguments: left,
                    },
                    Nominal {
                        declaration: b,
                        arguments: right,
                    },
                ) if left.len() == right.len() => {
                    self.correlate(subject, &a, &b);
                    pending.extend(left.into_iter().zip(right).rev());
                }
                _ => return false,
            }
        }
        true
    }

    fn same_nominal_default(&self, old: &str, new: &str) -> bool {
        let (old, new) = match (
            old.strip_suffix("-expression-only"),
            new.strip_suffix("-expression-only"),
        ) {
            (Some(old), Some(new)) => (old, new),
            (None, None) => (old, new),
            _ => return false,
        };
        let mut old = old.split('@');
        let mut new = new.split('@');
        let old_value = old.next().and_then(|head| head.rsplit(':').next());
        let new_value = new.next().and_then(|head| head.rsplit(':').next());
        if old_value != new_value {
            return false;
        }
        // The value digest records enum variant names. Following atoms identify
        // nominal declarations under the correspondence established by public uses.
        loop {
            match (old.next(), new.next()) {
                (None, None) => return true,
                (Some(a), Some(b)) => {
                    let a = format!("@{a}");
                    let b = format!("@{b}");
                    let same =
                        if let Some((target, _)) = self.forward.get(&a) {
                            *target == b
                        } else {
                            !self.reverse.contains_key(&b)
                                && self.old.provenance.get(&a).is_some_and(|origin| {
                                    self.new.provenance.get(&b) == Some(origin)
                                })
                        };
                    if !same {
                        return false;
                    }
                }
                _ => return false,
            }
        }
    }

    fn emit(&mut self, rule: &str, message: String) {
        self.diagnostics.extend(CompilerDiagnostic::from_lint(
            self.lints,
            rule,
            self.manifest_path,
            None,
            message,
        ));
    }

    fn exports(
        &mut self,
        scope: &str,
        old: &BTreeMap<String, LibrarySymbol>,
        new: &BTreeMap<String, LibrarySymbol>,
    ) {
        for (name, previous) in old {
            let subject = format!("{scope} `{name}`");
            if let Some(current) = new.get(name) {
                self.symbol(&subject, previous, current);
            } else {
                self.emit(
                    "library_breaking_export",
                    format!("{subject} was removed or renamed"),
                );
            }
        }
    }

    fn symbol(&mut self, subject: &str, old: &LibrarySymbol, new: &LibrarySymbol) {
        use LibrarySymbol::*;
        let (old_symbol, new_symbol) = (old, new);
        match (old, new) {
            (Nominal { id: old }, Nominal { id: new }) => self.correlate(subject, old, new),
            (Theme { schema: old }, Theme { schema: new }) => self.correlate(subject, old, new),
            (Constant { ty: old }, Constant { ty: new })
            | (TypeAlias { ty: old, .. }, TypeAlias { ty: new, .. }) => {
                if let (
                    TypeAlias {
                        type_parameters: a, ..
                    },
                    TypeAlias {
                        type_parameters: b, ..
                    },
                ) = (old_symbol, new_symbol)
                {
                    self.type_arity(subject, *a, *b);
                }
                if !self.same_type(subject, old, new) {
                    self.emit(
                        "library_breaking_type",
                        format!("{subject} changed its type"),
                    );
                }
            }
            (Namespace { module: old }, Namespace { module: new }) => {
                if self.compared_namespaces.insert((old.clone(), new.clone()))
                    && let (Some(old), Some(new)) =
                        (self.old.namespaces.get(old), self.new.namespaces.get(new))
                {
                    self.exports(&format!("{subject} namespace member"), old, new);
                }
            }
            (
                Component {
                    type_parameters,
                    parameters,
                    outputs,
                    events,
                    slots,
                    parts,
                    root_capability_mask,
                    single_flow_root,
                    forwarded_root_tag,
                },
                Component {
                    type_parameters: arity,
                    parameters: inputs,
                    outputs: results,
                    events: emissions,
                    slots: fills,
                    parts: overrides,
                    root_capability_mask: root_props,
                    single_flow_root: current_single_root,
                    forwarded_root_tag: current_root_tag,
                },
            ) => {
                self.type_arity(subject, *type_parameters, *arity);
                self.parameters(
                    subject,
                    "parameter",
                    parameters,
                    inputs,
                    "library_breaking_signature",
                );
                self.members(
                    subject,
                    "output",
                    outputs,
                    results,
                    "library_breaking_signature",
                );
                self.members(
                    subject,
                    "event",
                    events,
                    emissions,
                    "library_breaking_signature",
                );
                self.slots(subject, slots, fills);
                if *single_flow_root && !current_single_root {
                    self.emit(
                        "library_breaking_signature",
                        format!("{subject} no longer supplies exactly one flow root"),
                    );
                }
                if root_capability_mask.is_some() && forwarded_root_tag != current_root_tag {
                    self.emit(
                        "library_breaking_signature",
                        format!("{subject} changed the node receiving forwarded root properties"),
                    );
                }
                for (name, &caps) in parts {
                    let message = match overrides.get(name) {
                        None => format!("{subject} removed export part `{name}`"),
                        Some(current) if caps & !current != 0 => {
                            format!("{subject} narrowed capabilities for export part `{name}`")
                        }
                        Some(_) => continue,
                    };
                    self.emit("library_breaking_part", message);
                }
                if let Some(old) = root_capability_mask
                    && root_props.is_none_or(|new| old & !new != 0)
                {
                    self.emit(
                        "library_breaking_part",
                        format!("{subject} narrowed its root props capability grant"),
                    );
                }
            }
            (
                Struct {
                    type_parameters,
                    fields,
                },
                Struct {
                    type_parameters: arity,
                    fields: current,
                },
            ) => {
                self.type_arity(subject, *type_parameters, *arity);
                self.parameters(
                    subject,
                    "struct field",
                    fields,
                    current,
                    "library_breaking_type",
                );
            }
            (
                Enum {
                    type_parameters,
                    variants,
                },
                Enum {
                    type_parameters: arity,
                    variants: current,
                },
            ) => {
                self.type_arity(subject, *type_parameters, *arity);
                self.members(
                    subject,
                    "enum variant",
                    variants,
                    current,
                    "library_breaking_type",
                );
            }
            (Tokens { fields }, Tokens { fields: current }) => {
                self.members(subject, "token", fields, current, "library_breaking_type");
            }
            (
                Skin { parameters },
                Skin {
                    parameters: current,
                },
            ) => {
                self.ordered_parameters(subject, "skin parameter", parameters, current);
            }
            (
                Function {
                    type_parameters,
                    parameters,
                    returns,
                },
                Function {
                    type_parameters: arity,
                    parameters: current,
                    returns: result,
                },
            ) => {
                self.type_arity(subject, *type_parameters, *arity);
                self.ordered_parameters(subject, "function parameter", parameters, current);
                if !self.same_type(subject, returns, result) {
                    self.emit(
                        "library_breaking_signature",
                        format!("{subject} changed its return type"),
                    );
                }
            }
            (Context { value: old }, Context { value: new }) => {
                self.parameter(
                    subject,
                    "context type",
                    old,
                    new,
                    "library_breaking_signature",
                    false,
                );
            }
            _ if old == new => {}
            _ => self.emit(
                "library_breaking_type",
                format!("{subject} changed its declaration kind or type"),
            ),
        }
    }

    fn type_arity(&mut self, subject: &str, old: usize, new: usize) {
        if old != new {
            self.emit(
                "library_breaking_type",
                format!("{subject} changed its type parameter count from {old} to {new}"),
            );
        }
    }

    fn members<T: Member>(
        &mut self,
        subject: &str,
        kind: &str,
        old: &BTreeMap<String, T>,
        new: &BTreeMap<String, T>,
        rule: &str,
    ) {
        for (name, previous) in old {
            let change = match new.get(name) {
                None => "removed",
                Some(current)
                    if !previous.matches(current, self, &format!("{subject} {kind} `{name}`")) =>
                {
                    "changed the type of"
                }
                Some(_) => continue,
            };
            self.emit(rule, format!("{subject} {change} {kind} `{name}`"));
        }
    }

    fn parameters(
        &mut self,
        subject: &str,
        kind: &str,
        old: &BTreeMap<String, LibraryParameter>,
        new: &BTreeMap<String, LibraryParameter>,
        rule: &str,
    ) {
        for (name, previous) in old {
            let parameter = format!("{kind} `{name}`");
            if let Some(current) = new.get(name) {
                self.parameter(
                    subject,
                    &parameter,
                    previous,
                    current,
                    rule,
                    kind == "parameter",
                );
            } else {
                self.emit(
                    rule,
                    format!("{subject} {parameter} was removed or renamed"),
                );
            }
        }
        for (name, current) in new {
            if current.required() && !old.contains_key(name) {
                self.emit(rule, format!("{subject} added required {kind} `{name}`"));
            }
        }
    }

    fn parameter(
        &mut self,
        subject: &str,
        parameter: &str,
        old: &LibraryParameter,
        new: &LibraryParameter,
        rule: &str,
        allow_widening: bool,
    ) {
        use ParameterDirection::*;

        let widened = if allow_widening && old.direction == In && new.direction == In {
            match (
                type_node(&self.old.type_graph, &old.ty).as_deref(),
                type_node(&self.new.type_graph, &new.ty).as_deref(),
            ) {
                (Some(old), Some(PublicType::Option(inner)))
                    if !matches!(old, PublicType::Option(_)) =>
                {
                    Some(inner.clone())
                }
                _ => None,
            }
        } else {
            None
        };
        let candidate = widened.as_deref().unwrap_or(&new.ty);
        let change = if !self.same_type(&format!("{subject} {parameter}"), &old.ty, candidate) {
            "changed type"
        } else if matches!(
            (old.direction, new.direction),
            (Inout | RequiredInout, In) | (In | Inout, RequiredInout)
        ) {
            "narrowed its accepted bindings"
        } else if old.has_default && !new.has_default {
            "lost its default"
        } else {
            if old.has_default && new.has_default {
                match (&old.default_fingerprint, &new.default_fingerprint) {
                    (Some(previous), Some(current))
                        if previous.contains('@') && current.contains('@') =>
                    {
                        self.defaults.push((
                            format!("{subject} {parameter}"),
                            previous.clone(),
                            current.clone(),
                        ));
                    }
                    (previous, current) if previous != current => {
                        self.emit(
                            "library_default_changed",
                            format!("{subject} {parameter} changed its default"),
                        );
                    }
                    _ => {}
                }
            }
            return;
        };
        self.emit(rule, format!("{subject} {parameter} {change}"));
    }

    fn ordered_parameters(
        &mut self,
        subject: &str,
        kind: &str,
        old: &[NamedLibraryParameter],
        new: &[NamedLibraryParameter],
    ) {
        let rule = "library_breaking_signature";
        if old.iter().zip(new).any(|(old, new)| old.name != new.name) {
            self.emit(rule, format!("{subject} changed {kind} names or order"));
        }
        for (old, new) in old.iter().zip(new) {
            if old.name == new.name {
                self.parameter(
                    subject,
                    &format!("{kind} `{}`", old.name),
                    &old.parameter,
                    &new.parameter,
                    rule,
                    true,
                );
            }
        }
        for removed in old.iter().skip(new.len()) {
            self.emit(rule, format!("{subject} removed {kind} `{}`", removed.name));
        }
        for added in new
            .iter()
            .skip(old.len())
            .filter(|input| input.parameter.required())
        {
            self.emit(
                rule,
                format!("{subject} added required {kind} `{}`", added.name),
            );
        }
    }

    fn slots(
        &mut self,
        subject: &str,
        old: &BTreeMap<String, SlotContract>,
        new: &BTreeMap<String, SlotContract>,
    ) {
        let rule = "library_breaking_slot";
        for (name, previous) in old {
            let slot = format!("{subject} slot `{name}`");
            let Some(current) = new.get(name) else {
                self.emit(rule, format!("{slot} was removed"));
                continue;
            };
            for (tightened, message) in [
                (
                    previous.has_fallback && !current.has_fallback,
                    "lost its fallback",
                ),
                (
                    !previous.required && current.required,
                    "now requires a fill",
                ),
                (
                    previous.cardinality == SlotCardinality::Any
                        && current.cardinality == SlotCardinality::ExactOne,
                    "now requires exactly one fill root",
                ),
                (previous.anchored && !current.anchored, "lost its anchor"),
                (
                    !previous.repeatable && current.repeatable,
                    "can now repeat a fill",
                ),
                (
                    current.capability_mask & !previous.capability_mask != 0,
                    "requires more capabilities from the fill root",
                ),
                (
                    !previous.parts.is_subset(&current.parts),
                    "lost a part attachment",
                ),
                (
                    !current.parts.is_subset(&previous.parts),
                    "requires a new part attachment",
                ),
            ] {
                if tightened {
                    self.emit(rule, format!("{slot} {message}"));
                }
            }
            let old_fields: BTreeMap<_, _> = previous
                .fields
                .iter()
                .map(|field| (&field.name, &field.ty))
                .collect();
            let new_fields: BTreeMap<_, _> = current
                .fields
                .iter()
                .map(|field| (&field.name, &field.ty))
                .collect();
            for (&name, &ty) in &old_fields {
                let change = match new_fields.get(name) {
                    None => "was removed or renamed",
                    Some(&current)
                        if !self.same_type(&format!("{slot} field `{name}`"), ty, current) =>
                    {
                        "changed type"
                    }
                    Some(_) => continue,
                };
                self.emit(rule, format!("{slot} field `{name}` {change}"));
            }
            let before: Vec<_> = previous
                .fields
                .iter()
                .filter(|field| new_fields.contains_key(&field.name))
                .collect();
            let after: Vec<_> = current
                .fields
                .iter()
                .filter(|field| old_fields.contains_key(&field.name))
                .collect();
            if !before
                .iter()
                .map(|f| &f.name)
                .eq(after.iter().map(|f| &f.name))
            {
                let same_types = before.iter().map(|field| &field.ty).eq(after
                    .iter()
                    .filter_map(|field| old_fields.get(&field.name).copied()));
                self.emit(
                    if same_types { "library_slot_field_reordered" } else { rule },
                    format!("{slot} reordered existing fields; use named fill binders to keep field identity"),
                );
            }
        }
        for (name, current) in new {
            if current.required && !old.contains_key(name) {
                self.emit(rule, format!("{subject} added required slot `{name}`"));
            }
        }
    }
}

trait Member {
    fn matches(&self, new: &Self, diff: &mut Diff<'_>, subject: &str) -> bool;
}
impl Member for String {
    fn matches(&self, new: &Self, diff: &mut Diff<'_>, subject: &str) -> bool {
        diff.same_type(subject, self, new)
    }
}
impl Member for Option<String> {
    fn matches(&self, new: &Self, diff: &mut Diff<'_>, subject: &str) -> bool {
        match (self, new) {
            (Some(a), Some(b)) => diff.same_type(subject, a, b),
            _ => self == new,
        }
    }
}
impl Member for Vec<EventField> {
    fn matches(&self, new: &Self, diff: &mut Diff<'_>, subject: &str) -> bool {
        self.len() == new.len()
            && self.iter().zip(new).enumerate().all(|(i, (a, b))| {
                a.name == b.name && diff.same_type(&format!("{subject} payload {i}"), &a.ty, &b.ty)
            })
    }
}

fn type_node<'a>(graph: &'a PublicTypeGraph, id: &str) -> Option<std::borrow::Cow<'a, PublicType>> {
    use std::borrow::Cow;

    graph
        .get(id)
        .map(Cow::Borrowed)
        .or_else(|| legacy_type(id).map(Cow::Owned))
}

// Schema v2 initially stored type expressions inline. Decode one level at a time
// so old snapshots use the same comparison and nominal correspondence as new ones.
fn legacy_type(label: &str) -> Option<PublicType> {
    use PublicType::*;

    if label.starts_with('~') {
        return None;
    }
    if matches!(label, "?" | "null?") {
        return Some(Atom("null".into()));
    }
    if let Some(inner) = label.strip_suffix('?') {
        return Some(Option(inner.to_owned()));
    }
    let shape = |open, close| label.strip_prefix(open)?.strip_suffix(close);
    if let Some(inner) = shape("List<", ">") {
        Some(List(inner.to_owned()))
    } else if let Some(inner) = shape("Secret<", ">") {
        Some(Secret(inner.to_owned()))
    } else if let Some(inner) = shape("VirtualAdapter<", ">") {
        Some(VirtualAdapter(inner.to_owned()))
    } else if let Some(inner) = shape("(", ")") {
        Some(Tuple(
            legacy_fields(inner)
                .map(|field| {
                    // The old tuple writer included numeric field names.
                    field
                        .split_once(": ")
                        .filter(|(name, _)| name.bytes().all(|b| b.is_ascii_digit()))
                        .map_or(field, |(_, ty)| ty)
                        .to_owned()
                })
                .collect(),
        ))
    } else if let Some(inner) = shape("{", "}") {
        Some(Record(
            legacy_fields(inner)
                .map(|field| {
                    let (name, ty) = field.split_once(": ")?;
                    Some((name.to_owned(), ty.to_owned()))
                })
                .collect::<std::option::Option<_>>()?,
        ))
    } else if label.starts_with('@') {
        let (id, arguments) = match label.split_once('<') {
            Some((id, args)) => (
                id,
                legacy_fields(args.strip_suffix('>')?)
                    .map(str::to_owned)
                    .collect(),
            ),
            None => (label, Vec::new()),
        };
        Some(Nominal {
            declaration: id.to_owned(),
            arguments,
        })
    } else if let Some(position) = label.strip_prefix('#') {
        position.parse().ok().map(Parameter)
    } else {
        Some(Atom(label.to_owned()))
    }
}

fn legacy_fields(source: &str) -> impl Iterator<Item = &str> {
    let mut remaining = source;
    std::iter::from_fn(move || {
        if remaining.is_empty() {
            return None;
        }
        let mut depth = 0usize;
        for (index, ch) in remaining.char_indices() {
            match ch {
                '(' | '<' | '{' => depth += 1,
                ')' | '>' | '}' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => {
                    let (field, tail) = remaining.split_at(index);
                    remaining = tail.trim_start_matches(',').trim_start();
                    return Some(field);
                }
                _ => {}
            }
        }
        Some(std::mem::take(&mut remaining))
    })
}
