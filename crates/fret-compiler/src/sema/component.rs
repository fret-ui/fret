//! Demand-driven `ComponentContract` and `ComponentSummary` computation over Arena HIR.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crate::{
    CompilerDiagnostic, ParameterDirection, PublicTypeGraph, SlotCardinality, SlotContract,
    SlotField,
    hir::{
        AttachmentKind, Block, BodyHir, BranchCondition, Control, Declaration, ExprId, ForwardKind,
        HirArg, HirAttr, HirExpr, HirNode, HirStmt, HostBranch, InoutMode, ItemKind,
        ModuleSnapshot, NodeId, OwnerId, RenderedHost, SlotHostProjection, SlotId,
        SlotSurfaceContract, Visibility,
        wire_table::{ControllerTypeId, WireRole},
    },
    query::{FileId, PackageId},
    sema::{
        body_path_string, checked_span, dot_member_name, hash_bytes_64, nominal_name, owner_span,
        resolve::{
            HirResolver, ModuleScope, SemaUniverse, SkinSummary, extract_param_handles,
            extract_type_params, is_root_props_param, public_default_fingerprint, schema_subst,
        },
        resolve_caps, resolve_controller_tag,
        types::{NominalOrigin, TypeId, TypeSubst},
        unwrap_group,
    },
};
use fret_loader::schema::{CAP_MOTION, CAP_PAINT, CAP_TYPOGRAPHY};
use fret_syntax::BuiltinDirective;

mod paths;
pub(crate) mod structure;

const NATIVE_PART_CAPS: u16 = CAP_PAINT | CAP_TYPOGRAPHY | CAP_MOTION;
const MAX_RECURSION_CLONES: usize = 32;

/// Bounded flow-root cardinality (`0`, `1`, or `>= 2` / dynamic).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct FlowCardinality {
    /// Minimum flow roots produced (`0`, `1`, or `2` meaning `>= 2`).
    pub min: u8,
    /// Maximum flow roots produced (`0`, `1`, or `2` meaning `>= 2`).
    pub max: u8,
}

impl FlowCardinality {
    /// Zero flow roots (e.g. `@portal` or empty branch).
    pub const ZERO: Self = Self { min: 0, max: 0 };
    /// Exactly one flow root.
    pub const ONE: Self = Self { min: 1, max: 1 };
    /// Zero, one, or multiple flow roots.
    pub const ANY: Self = Self { min: 0, max: 2 };

    /// Sequential composition of two sibling flow items.
    pub const fn add(self, other: Self) -> Self {
        let min = self.min + other.min;
        let max = self.max + other.max;
        Self {
            min: if min > 2 { 2 } else { min },
            max: if max > 2 { 2 } else { max },
        }
    }

    /// Alternative composition across exclusive conditional branches.
    pub const fn either(self, other: Self) -> Self {
        Self {
            min: if self.min < other.min {
                self.min
            } else {
                other.min
            },
            max: if self.max > other.max {
                self.max
            } else {
                other.max
            },
        }
    }
}

/// Physical entities or projections of a fill on a single execution path.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RetainedCardinality {
    /// No entity on any path.
    #[default]
    Zero,
    /// Exactly one on every path.
    One,
    /// An optional singleton.
    ZeroOrOne,
    /// Multiple entities are possible or the callee is unresolved.
    ManyOrUnknown,
}

impl RetainedCardinality {
    fn repeated(self, times: Self) -> Self {
        use RetainedCardinality::*;
        match (self, times) {
            (Zero, _) | (_, Zero) => Zero,
            (One, x) | (x, One) => x,
            (ZeroOrOne, ZeroOrOne) => ZeroOrOne,
            _ => ManyOrUnknown,
        }
    }
}

// Share the iterative traversal while keeping layout bounds independent of
// physical identity (notably for portals, contents and exact-flow slots).
trait RootCount: Copy {
    const LAYOUT: bool;
    const ZERO: Self;
    const ONE: Self;
    const ANY: Self;
    fn add(self, rhs: Self) -> Self;
    fn either(self, rhs: Self) -> Self;
    fn roots(c: &ComponentContract) -> Self;
    fn fallback(s: &SlotContractSummary) -> Self;
}
impl RootCount for RetainedCardinality {
    const LAYOUT: bool = false;
    const ZERO: Self = Self::Zero;
    const ONE: Self = Self::One;
    const ANY: Self = Self::ManyOrUnknown;
    fn add(self, rhs: Self) -> Self {
        match (self, rhs) {
            (Self::Zero, x) | (x, Self::Zero) => x,
            _ => Self::ManyOrUnknown,
        }
    }
    fn either(self, rhs: Self) -> Self {
        match (self, rhs) {
            (Self::ManyOrUnknown, _) | (_, Self::ManyOrUnknown) => Self::ManyOrUnknown,
            (a, b) if a == b => a,
            _ => Self::ZeroOrOne,
        }
    }
    fn roots(c: &ComponentContract) -> Self {
        c.retained_roots
    }
    fn fallback(s: &SlotContractSummary) -> Self {
        s.retained_fallback
    }
}
impl RootCount for FlowCardinality {
    const LAYOUT: bool = true;
    const ZERO: Self = Self::ZERO;
    const ONE: Self = Self::ONE;
    const ANY: Self = Self::ANY;
    fn add(self, rhs: Self) -> Self {
        self.add(rhs)
    }
    fn either(self, rhs: Self) -> Self {
        self.either(rhs)
    }
    fn roots(c: &ComponentContract) -> Self {
        c.flow_roots
    }
    fn fallback(s: &SlotContractSummary) -> Self {
        s.fallback_cardinality
    }
}

/// Public summary of one component parameter (input or `inout` channel).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParamSummary {
    /// Parameter name.
    pub name: String,
    /// Human-readable resolved type label.
    pub ty_label: String,
    /// Canonical `PublicTypeGraph` type ID.
    pub public_type: String,
    /// Read/write binding direction (`In`, `Inout`, `RequiredInout`).
    pub direction: ParameterDirection,
    /// Whether a default expression is declared.
    pub has_default: bool,
    /// Authored channel ownership, independent of value nullability.
    pub inout_kind: Option<crate::hir::InoutKind>,
    /// Whether the parameter preserves `NonPercentLength`.
    pub non_percent: bool,
    /// Public default expression + folded value fingerprint.
    pub default_fingerprint: Option<String>,
}

impl ParamSummary {
    /// True if callers must supply this parameter or writable channel.
    pub fn required(&self) -> bool {
        self.direction.required(self.has_default)
    }
}

/// Resolved data-output classification for a `&handle.member` read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HandleOutputKind {
    /// Explicit `out <member>` port on a user component declaration.
    ComponentPort(OwnerId),
    /// Public value output on a custom catalog control or built-in/wrapped native controller.
    Native(crate::model::nodes::NativeOutput),
}

/// Single source of truth for classifying `&handle.member` data outputs across `sema` and `hir_emit`.
/// Returns `None` when `member` is not a data output (for example, a visual pseudo-state).
pub(crate) fn resolve_handle_output(
    universe: &SemaUniverse<'_>,
    file: FileId,
    body: &BodyHir,
    node_id: NodeId,
    wrapped_root: Option<(Option<NodeId>, &str)>,
    member: &str,
) -> Option<HandleOutputKind> {
    let node = body.nodes().get(node_id)?;
    let tag = nominal_name(body, node.tag)?;
    if let Some(sym) = universe
        .resolve(file, &tag)
        .filter(|s| s.kind == ItemKind::Component)
        && universe
            .component_contract(sym.owner)
            .is_some_and(|c| c.outputs.contains_key(member))
    {
        return Some(HandleOutputKind::ComponentPort(sym.owner));
    }
    if let Some(control) = universe.control(file, &tag) {
        return control
            .outputs
            .iter()
            .find(|out| out.key == member && out.usage == "value" && out.visibility == "public")
            .and_then(|out| crate::model::nodes::NativeOutput::catalog(&out.kind))
            .map(HandleOutputKind::Native);
    }
    crate::model::nodes::Controller::for_tag(&tag)
        .and_then(|c| c.output_type(member))
        .or_else(|| {
            wrapped_root
                .filter(|(root, _)| root.is_none_or(|r| r == node_id))
                .and_then(|(_, path)| crate::model::nodes::Controller::for_tag(path))
                .and_then(|c| c.output_type(member))
        })
        .map(HandleOutputKind::Native)
}

/// Public summary of one component `out` port.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OutputSummary {
    /// Output name.
    pub name: String,
    /// Human-readable resolved type label.
    pub ty_label: String,
    /// Canonical `PublicTypeGraph` type ID.
    pub public_type: String,
    /// Whether the output preserves `NonPercentLength`.
    pub non_percent: bool,
}

/// One typed payload element in a component `event` or forwarded `export on`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EventFieldSummary {
    /// Optional field label (`None` for positional payloads).
    pub name: Option<String>,
    /// Human-readable resolved type label.
    pub ty_label: String,
    /// Canonical `PublicTypeGraph` type ID.
    pub public_type: String,
}

/// Body-fingerprint-free rendered host semantics for early cutoff.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct SlotHostSemantics {
    /// Whether every branch has a proven uniform rendered host.
    pub is_uniform: bool,
    /// Number of proven rendered host branches (`0` means unknown).
    pub branch_count: u32,
    /// Whether any branch resets typography inheritance.
    pub any_typography_reset: bool,
    /// Whether any branch resets backdrop inheritance.
    pub any_backdrop_reset: bool,
}

/// Public and structural summary of one component slot (direct or delegated).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SlotContractSummary {
    /// Required nominal endpoint applied to each alternative root.
    pub wire: Option<String>,
    /// Target slot name (`""` for the default unnamed slot).
    pub name: String,
    /// Ordered payload fields `(name, ty_label)`.
    pub fields: Vec<(String, String)>,
    /// Whether callers must supply a fill.
    pub required: bool,
    /// Whether at least one branch provides a fallback body.
    pub has_fallback: bool,
    /// Flow-root cardinality accepted at fills.
    pub cardinality: SlotCardinality,
    /// Flow-root cardinality produced by fallback bodies.
    pub fallback_cardinality: FlowCardinality,
    /// Whether anchored directly or through delegation.
    pub anchored: bool,
    /// Whether instantiated inside a loop or repeatable slot.
    pub repeatable: bool,
    /// Number of times a supplied fill is projected across reachable paths.
    pub projections: RetainedCardinality,
    pub(crate) retained_fallback: RetainedCardinality,
    /// Unique part attached to the fill root, when unambiguous.
    pub part: Option<String>,
    /// All parts attached across declaration and delegation sites.
    pub parts: BTreeSet<String>,
    /// Style capability mask required on the fill root.
    pub capability_mask: u16,
    /// Body-fingerprint-independent host projection summary.
    pub host_semantics: SlotHostSemantics,
}

impl Default for SlotContractSummary {
    fn default() -> Self {
        Self {
            name: String::new(),
            fields: Vec::new(),
            required: false,
            has_fallback: false,
            cardinality: SlotCardinality::Any,
            wire: None,
            fallback_cardinality: FlowCardinality::ZERO,
            anchored: false,
            repeatable: false,
            projections: RetainedCardinality::ZERO,
            retained_fallback: RetainedCardinality::ZERO,
            part: None,
            parts: BTreeSet::new(),
            capability_mask: 0,
            host_semantics: SlotHostSemantics::default(),
        }
    }
}

impl SlotContractSummary {
    /// Projects this summary into the canonical [`SlotContract`] record.
    pub fn to_slot_contract(&self) -> SlotContract {
        SlotContract {
            wire: self.wire.clone(),
            name: self.name.clone(),
            fields: self
                .fields
                .iter()
                .map(|(name, ty)| SlotField {
                    name: name.clone(),
                    ty: ty.clone(),
                })
                .collect(),
            required: self.required,
            has_fallback: self.has_fallback,
            cardinality: self.cardinality,
            anchored: self.anchored,
            repeatable: self.repeatable,
            part: self.part.clone(),
            parts: self.parts.clone(),
            capability_mask: self.capability_mask,
        }
    }
}

/// Terminal root node reached by forwarding `...root: Props<...>`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ForwardedRootSummary {
    /// Wrapped controller and its forwarded event signatures at the terminal root.
    pub(super) controller: Option<(String, Vec<String>)>,
    /// File declaring the terminal native tag.
    pub file: FileId,
    /// Terminal native tag spelling.
    pub tag: String,
    /// Intersection of `...root` capability grants along the chain.
    pub capability_mask: u16,
}

/// Controller binding declared via `wraps headless::*`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct WrappedControllerSummary {
    /// Authored path (e.g. `"headless::Button"`, `"headless::Tabs::Panel"`).
    pub path: String,
    /// Matched canonical 50-controller ID from `hir::wire_table::CONTROLLERS`, if built-in.
    pub controller_id: Option<ControllerTypeId>,
    /// Canonical runtime controller tag (matches `CONTROL_TAGS` / native tags), if built-in.
    pub controller_tag: Option<String>,
    /// Subrole wire endpoint when 3-segment `headless::Controller::Role` is used.
    pub wire_role: Option<WireRole>,
}

/// Body-fingerprint-independent contract of one component declaration.
///
/// Downstream callers depend on this query so private style/body edits that preserve
/// the contract cut off invalidation cleanly (`0` downstream recomputes).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ComponentContract {
    pub(crate) payloads: Option<Arc<super::expr::ContractPayloads>>,
    /// Owning declaration identity.
    pub owner: OwnerId,
    /// Owning package identity.
    pub package: PackageId,
    /// Authored component name.
    pub name: String,
    /// Visibility (`Private`, `Package`, `Public`).
    pub visibility: Visibility,
    /// Generic type parameter names in declaration order.
    pub type_parameters: Vec<String>,
    /// Named parameters (excluding `...root: Props<...>`).
    pub parameters: BTreeMap<String, ParamSummary>,
    /// `out` ports keyed by name.
    pub outputs: BTreeMap<String, OutputSummary>,
    /// Declared and forwarded (`export on`) events keyed by outer name.
    pub events: BTreeMap<String, Vec<EventFieldSummary>>,
    /// Declared and forwarded (`export part`) visual parts and their capability masks.
    pub parts: BTreeMap<String, u16>,
    /// Declared `...root: Props<...>` capability mask, if present.
    pub root_capability_mask: Option<u16>,
    /// Individual properties withheld from the root grant.
    pub root_exclusions: BTreeSet<String>,
    /// Nominal providers and requirements passed through the rendered tree.
    pub state_scopes: ScopeContract,
    /// Terminal native tag and intersected grant for `...root` forwarding.
    pub forwarded_root: Option<ForwardedRootSummary>,
    /// Effective slot contracts keyed by slot name (`""` for default slot).
    pub slots: BTreeMap<String, SlotContractSummary>,
    /// Exact flow-root cardinality of the component body.
    pub flow_roots: FlowCardinality,
    /// Physical roots, including portal nodes and transparent layout containers.
    pub retained_roots: RetainedCardinality,
    /// True iff `flow_roots == FlowCardinality::ONE`.
    pub single_flow_root: bool,
    /// Native host proven through single-root component calls.
    pub(crate) native_host: Option<String>,
    /// Slot name when the sole flow root is a direct or delegated slot.
    pub root_slot: Option<String>,
    /// True when the verified single root node lacks `@portal_host` (transitively).
    pub root_lacks_portal_host: bool,
    /// Controller binding from `wraps ...`, if present.
    pub wraps: Option<WrappedControllerSummary>,
    /// Bounded recursion limit from `@max_depth`, if present.
    pub max_depth: Option<u8>,
    /// Direct component callees referenced in this component's body.
    pub callees: BTreeSet<OwnerId>,
}

/// Lower and upper occurrence bounds keyed by controller and role IDs.
pub type WireCounts = BTreeMap<(u8, u8), (u32, u32)>;

/// The same slot may be hosted by different controllers on exclusive branches.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct WirePath {
    owner: u8,
    roles: Vec<Option<&'static str>>,
}

/// One nested controller instance. Its exposed slots must be checked together,
/// independently of other instances of the same controller type.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SlotController {
    id: u8,
    slots: BTreeSet<String>,
    fixed: WireCounts,
}

/// Container lookup paths for each axis (inline = 1, block = 2). A slot can
/// have both kinds of path in different branches. Locally bound axes need neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContainerScope {
    ambient: u8,
    blocked: u8,
}

impl Default for ContainerScope {
    fn default() -> Self {
        Self {
            ambient: 3,
            blocked: 0,
        }
    }
}

/// State and geometry scopes and cross-component controller wire effects.
/// Body-local handles stay in the full summary.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ScopeContract {
    /// Providers declared in this template.
    pub provided: BTreeSet<String>,
    /// Names that must be bound by a caller.
    pub required: BTreeSet<String>,
    /// Providers available on every rendered path to each fill.
    pub at_slots: BTreeMap<String, BTreeSet<String>>,
    /// Slots that can be rendered under a portal.
    pub portal_slots: BTreeSet<String>,
    /// Axes read from an enclosing component, excluding locally satisfied queries.
    reads_container: u8,
    /// Rendered lookup paths to slots, including renamed and delegated slots.
    container_slots: BTreeMap<String, ContainerScope>,
    /// Fixed roles owned by this controller, excluding replaceable slot fallbacks.
    pub controller_roles: WireCounts,
    /// Unconsumed `@wire(headless::<Controller>::<Role>)` `(lo, hi)` counts exported to an
    /// enclosing controller root (`(controller_id, role_id) -> (lo, hi)`).
    pub wire_roles: WireCounts,
    /// Unconsumed `@wire` counts inside named slot fallback bodies (applied only when a caller
    /// does not explicitly `fill` that slot).
    pub slot_wire_roles: BTreeMap<String, WireCounts>,
    /// Controller-relative paths to each rendered slot, including the role of its parent.
    slot_paths: BTreeMap<String, BTreeSet<WirePath>>,
    // Nearest nominal owner, propagated through slot delegation.
    slot_protocols: BTreeMap<String, Option<String>>,
    nested_controllers: Vec<SlotController>,
    /// Endpoints a replacement must supply at this slot, even if a sibling has the same role.
    slot_required_roles: BTreeMap<String, BTreeSet<(u8, u8)>>,
    /// Enclosing nested controller IDs that own a slot across branches inside this
    /// component's body (propagates through `fill callee_slot => slot` forwards).
    pub slot_controllers: BTreeMap<String, BTreeSet<u8>>,
}

/// Complete demand-driven summary of one component declaration, including live
/// rendered-host slot projections and a deterministic structural digest.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ComponentSummary {
    pub(crate) typed: Arc<super::TypedBody>,
    /// Canonical nodes referenced by this component’s public ports.
    pub type_graph: PublicTypeGraph,
    /// Body-fingerprint-independent contract (parameters, outputs, events, slots, parts, flow roots, wraps).
    pub contract: ComponentContract,
    /// Rendered-host slot projections keyed by slot name (`""` for default slot).
    pub slot_host_projections: BTreeMap<String, SlotHostProjection>,
    /// Full lexical + rendered slot surface contracts keyed by slot name.
    pub slot_surface_contracts: BTreeMap<String, SlotSurfaceContract>,
    /// Diagnostics emitted while computing structural/contract facts for this component.
    pub diagnostics: Vec<CompilerDiagnostic>,
    /// Deterministic structural BLAKE3-64 digest of this summary.
    pub digest: u64,
}

impl ComponentSummary {
    /// Convenience accessor for the component's owning declaration identity.
    pub const fn owner(&self) -> OwnerId {
        self.contract.owner
    }

    /// Convenience accessor for the component's authored name.
    pub fn name(&self) -> &str {
        &self.contract.name
    }

    /// Convenience accessor for `single_flow_root`.
    pub const fn single_flow_root(&self) -> bool {
        self.contract.single_flow_root
    }

    /// Convenience accessor for `root_slot`.
    pub fn root_slot(&self) -> Option<&str> {
        self.contract.root_slot.as_deref()
    }

    /// Convenience accessor for `root_lacks_portal_host`.
    pub const fn root_lacks_portal_host(&self) -> bool {
        self.contract.root_lacks_portal_host
    }

    /// Convenience accessor for `wraps` controller binding.
    pub fn wraps(&self) -> Option<&WrappedControllerSummary> {
        self.contract.wraps.as_ref()
    }
}

/// Discovers direct component callees and delegated-slot callees referenced in `body`.
pub fn direct_component_callees(
    body: &BodyHir,
    scope: &ModuleScope,
) -> (BTreeSet<OwnerId>, BTreeSet<OwnerId>) {
    let mut callees = BTreeSet::new();
    let mut delegated_callees = BTreeSet::new();
    for (_, node) in body.nodes().iter() {
        let Some(tag) = nominal_name(body, node.tag) else {
            continue;
        };
        let Some(sym) = scope.resolve(&tag) else {
            continue;
        };
        if sym.kind != ItemKind::Component {
            continue;
        }
        callees.insert(sym.owner);
        if node_has_slot_delegation(body, node) {
            delegated_callees.insert(sym.owner);
        }
    }
    (callees, delegated_callees)
}

fn node_has_slot_delegation(body: &BodyHir, node: &HirNode) -> bool {
    let Some(node_body) = node_body_block(body, node) else {
        return false;
    };
    body.block(node_body).unwrap_or_default().iter().any(|s| {
        matches!(*s,HirStmt::Control(Control::ExportGroup(ForwardKind::Slot),_)) || matches!(*s, HirStmt::Forward(fid) if body.forwards().get(fid).is_some_and(|f| f.kind == ForwardKind::Slot))
    })
}

/// Extracts `@max_depth(limit)` or `@max_depth(limit, remaining)` from a component body.
pub fn extract_max_depth(body: &BodyHir) -> Option<(u8, Option<String>)> {
    for stmt in body.block(body.root().fields).unwrap_or_default() {
        if let HirStmt::Declare(Declaration::MaxDepth, block) = *stmt {
            let stmts = body.block(block).unwrap_or_default();
            let limit = stmts.iter().find_map(|s| match *s {
                HirStmt::Modifier(sym) => body.text(sym)?.parse::<u8>().ok(),
                _ => None,
            })?;
            let binder = stmts.iter().find_map(|s| match *s {
                HirStmt::Binder(sym) => body.text(sym).map(str::to_owned),
                _ => None,
            });
            return Some((limit, binder));
        }
    }
    None
}

/// Extracts the `ComponentBody` block of a component declaration.
pub(crate) fn component_body_block(body: &BodyHir) -> Option<Block> {
    body.block(body.root().fields)?
        .iter()
        .find_map(|s| match *s {
            HirStmt::Control(Control::Scope, b) => Some(b),
            _ => None,
        })
}

/// Extracts the `Actuals` block of a `HirNode`.
pub(crate) fn node_actuals_block(body: &BodyHir, node: &HirNode) -> Option<Block> {
    body.block(node.children)?.iter().find_map(|s| match *s {
        HirStmt::Control(Control::Actuals, b) => Some(b),
        _ => None,
    })
}

/// Extracts the `NodeBody` block of a `HirNode`.
pub(crate) fn node_body_block(body: &BodyHir, node: &HirNode) -> Option<Block> {
    body.block(node.children)?.iter().find_map(|s| match *s {
        HirStmt::Control(Control::Scope, b) => Some(b),
        _ => None,
    })
}

/// Returns true if `node` carries the specified built-in directive (actuals, trailing, or standalone in body).
pub(crate) fn node_has_directive(body: &BodyHir, node: &HirNode, target: BuiltinDirective) -> bool {
    let check_stmt = |stmt: &HirStmt| -> bool {
        if let HirStmt::Attach(aid) = *stmt
            && let Some(att) = body.attachments().get(aid)
        {
            return att.kind == AttachmentKind::Directive(target);
        }
        false
    };
    for stmt in body.block(node.children).unwrap_or_default() {
        if check_stmt(stmt) {
            return true;
        }
        if let HirStmt::Control(Control::Actuals | Control::Scope, b) = *stmt
            && body.block(b).unwrap_or_default().iter().any(check_stmt)
        {
            return true;
        }
    }
    false
}

/// Returns true if `node` carries `@theme(apply: ...)`.
fn node_has_theme_apply(body: &BodyHir, node: &HirNode) -> bool {
    let check_stmt = |stmt: &HirStmt| -> bool {
        if let HirStmt::Attach(aid) = *stmt
            && let Some(att) = body.attachments().get(aid)
        {
            return matches!(att.kind, AttachmentKind::ThemeApply(_));
        }
        false
    };
    for stmt in body.block(node.children).unwrap_or_default() {
        if check_stmt(stmt) {
            return true;
        }
        if let HirStmt::Control(Control::Actuals | Control::Scope, b) = *stmt
            && body.block(b).unwrap_or_default().iter().any(check_stmt)
        {
            return true;
        }
    }
    false
}

/// Returns the last expression assigned to named property `key_name` in a node's actuals or direct body.
pub(crate) fn node_prop_expr(body: &BodyHir, node: &HirNode, key_name: &str) -> Option<ExprId> {
    let mut found = None;
    for stmt in body.block(node.children).unwrap_or_default() {
        if let HirStmt::Control(Control::Actuals, actuals) = *stmt {
            for item in body.block(actuals).unwrap_or_default() {
                if let HirStmt::Attr(aid) = *item {
                    match body.attrs().get(aid) {
                        Some(HirAttr::Property(Some(sym), expr))
                            if body.text(*sym) == Some(key_name) =>
                        {
                            found = Some(*expr);
                        }
                        Some(HirAttr::Binding(sym, _, b)) if body.text(*sym) == Some(key_name) => {
                            if let Some(expr) =
                                body.block(*b)
                                    .unwrap_or_default()
                                    .iter()
                                    .find_map(|s| match *s {
                                        HirStmt::Expr(e) => Some(e),
                                        _ => None,
                                    })
                            {
                                found = Some(expr);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    found
}

fn node_is_display_contents(body: &BodyHir, node: &HirNode) -> bool {
    node_prop_expr(body, node, "display").and_then(|e| dot_member_name(body, e)) == Some("contents")
}

/// Computes `ComponentContract`, live `SlotHostProjection`s, and `ComponentSummary` for `owner`.
pub fn compute_component_summary(
    universe: &SemaUniverse<'_>,
    owner: OwnerId,
    callee_summaries: &BTreeMap<OwnerId, Arc<ComponentSummary>>,
) -> Option<ComponentSummary> {
    let (snapshot, item_id, body) = universe.body(owner)?;
    let header = snapshot.items().items().get(item_id)?;
    let scope = universe.scope(owner.file)?;
    let name = snapshot
        .items()
        .name(item_id)
        .unwrap_or_default()
        .to_owned();
    let visibility = header.visibility;

    let mut resolver = HirResolver::new(universe);
    resolver.check_declarations(owner, body);
    let mut public_graph = PublicTypeGraph::default();
    let nominal_id_fn =
        |origin: NominalOrigin, n: &str| canonical_nominal_id(origin.package, origin.owner, n);
    let type_parameters = extract_type_params(body);
    let subst = schema_subst(&mut resolver.types, owner, &type_parameters);

    // 1. Parameters & `...root: Props<...>`
    let mut parameters = BTreeMap::new();
    let mut param_types = BTreeMap::new();
    let mut root_capability_mask = None;

    for (pid, param) in extract_param_handles(body) {
        if is_root_props_param(&param) {
            if let Some(caps) = param.caps {
                let (mask, unknown) = resolve_caps(body, caps);
                for (cap_h, cap_name) in unknown {
                    resolver.error_at(
                        owner,
                        cap_h,
                        "E412",
                        format!("unknown style capability `{cap_name}`"),
                    );
                }
                root_capability_mask = Some(mask);
            }
            continue;
        }
        let pname = body.text(param.name).unwrap_or_default().to_owned();
        if param.inout_kind == Some(crate::hir::InoutKind::Relay) && param.default.is_some() {
            resolver.error_at(
                owner,
                pid,
                "E414",
                "inout? is a zero-slot relay and cannot have an initializer",
            );
        }
        let direction = match param.inout {
            Some(InoutMode::Required) => ParameterDirection::RequiredInout,
            Some(InoutMode::PureRelay | InoutMode::LocalState(_)) => ParameterDirection::Inout,
            None => ParameterDirection::In,
        };
        if direction == ParameterDirection::RequiredInout && param.default.is_some() {
            resolver.error_at(owner, pid, "E414", "bare inout default is invalid; use = state(...) for explicit local state or inout? for a zero-slot relay");
        }
        let (ty, non_percent) = match param.ty {
            Some(t) => {
                let resolved = match resolver.resolve_hir_type(owner, body, t, &subst) {
                    Ok(ty) => ty,
                    Err(err) => {
                        resolver.error_at(owner, t, err.code(), err.message());
                        resolver.types.unknown()
                    }
                };
                let np = resolver.is_non_percent_hir_type(owner.file, body, t);
                (resolved, np)
            }
            None => (resolver.types.unknown(), false),
        };
        param_types.insert(pname.clone(), ty);

        let default_fingerprint = param.default.and_then(|def_expr| {
            let folded =
                resolver.eval_const_expr(owner, body, def_expr, &BTreeMap::new(), Some(ty));
            public_default_fingerprint(body, def_expr, folded.as_ref())
        });
        let public_type =
            resolver
                .types
                .project_public_type(ty, non_percent, nominal_id_fn, &mut public_graph);
        parameters.insert(
            pname.clone(),
            ParamSummary {
                name: pname,
                ty_label: resolver.types.label(ty),
                public_type,
                direction,
                has_default: param.default.is_some(),
                inout_kind: param.inout_kind,
                non_percent,
                default_fingerprint,
            },
        );
    }

    // 2. `wraps` controller binding & `@max_depth`
    let wraps = extract_wraps(body);
    if visibility == Visibility::Private && wraps.as_ref().is_some_and(|w| w.wire_role.is_some()) {
        resolver.error_owner(owner, "E205", "a compound controller role must be exported");
    }
    let max_depth = extract_max_depth(body).map(|(limit, _)| limit);

    // 3. Direct callees
    let (callees, _) = direct_component_callees(body, scope);

    // 4. Component body: outputs, declared events, forwarded events, parts, slots, flow roots, host projections
    let mut outputs = BTreeMap::new();
    let mut events = BTreeMap::<String, Vec<EventFieldSummary>>::new();
    let mut parts = BTreeMap::<String, u16>::new();
    let mut slots_acc = BTreeMap::<String, SlotAcc>::new();
    let mut host_branches =
        BTreeMap::<String, Vec<(Vec<BranchCondition>, Option<RenderedHost>)>>::new();
    let mut forwarded_surfaces = BTreeMap::new();
    let mut slot_decl_handles = BTreeMap::<String, SlotId>::new();
    let mut flow_roots = FlowCardinality::ZERO;
    let mut retained_roots = RetainedCardinality::ZERO;
    let mut root_slot = None;
    let mut verified_root_node = None;
    let mut exclusive_roots = BTreeSet::new();
    let mut root_lacks_portal_host = false;
    let mut forwarded_root = None;
    let mut spread_on_verified_root = false;

    let spreads = body
        .attrs()
        .values()
        .iter()
        .filter(|a| matches!(a, HirAttr::Spread(_)))
        .count();
    if let Some(comp_body) = component_body_block(body) {
        // 4a. Collect `out` and `event` declarations.
        for stmt in body.block(comp_body).unwrap_or_default() {
            match *stmt {
                HirStmt::Declare(Declaration::Output, oblock) => {
                    let ostmts = body.block(oblock).unwrap_or_default();
                    let oname = ostmts
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Binder(sym) => body.text(sym).map(str::to_owned),
                            _ => None,
                        })
                        .unwrap_or_default();
                    let ty_h = ostmts.iter().find_map(|s| match *s {
                        HirStmt::Type(t) => Some(t),
                        _ => None,
                    });
                    let (ty, non_percent) = match ty_h {
                        Some(t) => (
                            resolver
                                .resolve_hir_type(owner, body, t, &subst)
                                .unwrap_or_else(|_| resolver.types.unknown()),
                            resolver.is_non_percent_hir_type(owner.file, body, t),
                        ),
                        None => (resolver.types.unknown(), false),
                    };
                    let public_type = resolver.types.project_public_type(
                        ty,
                        non_percent,
                        nominal_id_fn,
                        &mut public_graph,
                    );
                    outputs.insert(
                        oname.clone(),
                        OutputSummary {
                            name: oname,
                            ty_label: resolver.types.label(ty),
                            public_type,
                            non_percent,
                        },
                    );
                }
                HirStmt::Declare(Declaration::Event, eblock) => {
                    let estmts = body.block(eblock).unwrap_or_default();
                    let ename = estmts
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Binder(sym) => body.text(sym).map(str::to_owned),
                            _ => None,
                        })
                        .unwrap_or_default();
                    let fields = resolve_event_fields(
                        &mut resolver,
                        owner,
                        body,
                        estmts,
                        &subst,
                        &mut public_graph,
                        nominal_id_fn,
                    );
                    events.insert(ename, fields);
                }
                _ => {}
            }
        }

        if let Some(protocol) = wraps
            .as_ref()
            .and_then(|w| resolver.universe.protocol(owner.file, &w.path))
        {
            for port in protocol.ports() {
                let matches = if port.is_output() {
                    outputs
                        .get(port.name())
                        .is_some_and(|o| o.ty_label == port.ty())
                } else {
                    parameters.get(port.name()).is_some_and(|p| {
                        p.ty_label == port.ty()
                            && (p.direction != ParameterDirection::In) == port.writable()
                    })
                };
                if !matches {
                    let direction = if port.is_output() {
                        "out"
                    } else if port.writable() {
                        "inout"
                    } else {
                        "in"
                    };
                    resolver.error_owner(
                        owner,
                        "E205",
                        format!(
                            "controller requires {direction} {} of type {}",
                            port.name(),
                            port.ty()
                        ),
                    );
                }
            }
        }
        // 4b. Collect local slot declarations & delegations, parts, and forwarded events.
        let mut ctx = SlotWalkCtx {
            universe,
            snapshot,
            owner,
            body,
            scope,
            param_types: &param_types,
            resolver: &mut resolver,
            callee_summaries,
            event_sites: Default::default(),
            events: &mut events,
            parts: &mut parts,
            slots: &mut slots_acc,
            host_branches: &mut host_branches,
            forwarded_surfaces: &mut forwarded_surfaces,
            slot_decl_handles: &mut slot_decl_handles,
            ancestor_skins: Vec::new(),
            branch_stack: Vec::new(),
            enclosing_host: None,
            in_repeated: false,
            local_types: param_types.clone(),
            local_changes: Vec::new(),
        };
        ctx.walk_block(comp_body);

        // 4c. Compute fallback cardinalities and flow-root cardinality.
        let slot_exact_map: BTreeMap<String, bool> = slots_acc
            .iter()
            .map(|(k, v)| (k.clone(), v.exact))
            .collect();
        let flow = HirFlow {
            body,
            scope,
            universe,
            slot_exact: &slot_exact_map,
        };
        // Compute fallback cardinality for each slot & delegation.
        collect_fallback_cardinalities(&flow, body, comp_body, &mut slots_acc);

        flow_roots = flow.block(comp_body);
        retained_roots = flow.flow(FlowTask::Block(comp_body));
        root_slot = flow.root_slot(comp_body);

        flow.validate_calls(owner, &mut resolver);
        // 4d. Verified single root node, mutually-exclusive single-root branches,
        // forwarded root, and portal host tracking.
        let flow_items: Vec<HirStmt> = body
            .block(comp_body)
            .unwrap_or_default()
            .iter()
            .copied()
            .filter(|s| is_flow_stmt(*s))
            .collect();
        if let [HirStmt::Node(root_id)] = flow_items.as_slice()
            && flow_roots == FlowCardinality::ONE
        {
            verified_root_node = Some(*root_id);
        }
        if flow_roots == FlowCardinality::ONE
            && !collect_exclusive_roots(body, comp_body, &mut exclusive_roots)
        {
            exclusive_roots.clear();
        }
        if !exclusive_roots.is_empty() {
            root_lacks_portal_host = exclusive_roots.iter().all(|&root_id| {
                body.nodes().get(root_id).is_none_or(|root_node| {
                    let root_tag = nominal_name(body, root_node.tag).unwrap_or_default();
                    let root_callee = scope
                        .resolve(&root_tag)
                        .filter(|s| s.kind == ItemKind::Component)
                        .map(|s| s.owner);
                    let has_portal_host =
                        node_has_directive(body, root_node, BuiltinDirective::PortalHost);
                    !has_portal_host
                        && root_callee.is_none_or(|c| {
                            universe
                                .component_contracts
                                .get(&c)
                                .is_none_or(|contract| contract.root_lacks_portal_host)
                        })
                })
            });
        }
        if let Some(root_caps) = root_capability_mask
            && spreads == 1
        {
            let single_spread = body.nodes().iter().find_map(|(nid, node)| {
                let actuals = node_actuals_block(body, node)?;
                body.block(actuals)?.iter().find_map(|stmt| match *stmt {
                    HirStmt::Attr(aid) => match body.attrs().get(aid) {
                        Some(HirAttr::Spread(caps)) => Some((nid, node, *caps)),
                        _ => None,
                    },
                    _ => None,
                })
            });
            if let Some((spread_nid, spread_node, spread_caps)) = single_spread {
                let on_root = verified_root_node == Some(spread_nid);
                let mask = match spread_caps {
                    crate::hir::SpreadCaps::Whole if on_root => Some(root_caps),
                    crate::hir::SpreadCaps::Whole => None,
                    crate::hir::SpreadCaps::Explicit(caps) => {
                        let mut bits = 0u16;
                        let mut valid = true;
                        for cap in caps.get(body.caps().values()).unwrap_or_default() {
                            if let Some(bit) = body.text(cap.name).and_then(super::cap_bit) {
                                bits |= bit;
                            } else {
                                valid = false;
                                break;
                            }
                        }
                        valid.then_some(bits & root_caps)
                    }
                };
                if let Some(mask) = mask.filter(|&m| m != 0) {
                    let target_tag = nominal_name(body, spread_node.tag).unwrap_or_default();
                    let target_callee = scope
                        .resolve(&target_tag)
                        .filter(|s| s.kind == ItemKind::Component)
                        .map(|s| s.owner);
                    if let Some(callee_owner) = target_callee {
                        if let Some(callee_contract) =
                            universe.component_contracts.get(&callee_owner)
                            && let Some(inner) = &callee_contract.forwarded_root
                            && (inner.capability_mask & mask) != 0
                        {
                            spread_on_verified_root = on_root;
                            forwarded_root = Some(ForwardedRootSummary {
                                controller: inner.controller.clone(),
                                file: inner.file,
                                tag: inner.tag.clone(),
                                capability_mask: inner.capability_mask & mask,
                            });
                        }
                    } else if !target_tag.is_empty() {
                        spread_on_verified_root = on_root;
                        forwarded_root = Some(ForwardedRootSummary {
                            controller: None,
                            file: owner.file,
                            tag: target_tag,
                            capability_mask: mask,
                        });
                    }
                }
            }
        }
    }

    if wraps.is_some() && verified_root_node.is_none() {
        resolver.error_owner(
            owner,
            "E411",
            "wrapped components require a single concrete flow root",
        );
    }
    if root_capability_mask.is_some() && spreads == 0 {
        resolver.error_owner(
            owner,
            "E_UNUSED_ROOT_SPREAD",
            "declared root props are unused",
        );
    }
    let slot_wires = slot_wires(&mut resolver, owner, body, &slots_acc);
    let (root_exclusions, state_scopes, projections) = paths::validate(
        &mut resolver,
        owner,
        body,
        verified_root_node,
        &exclusive_roots,
        wraps.as_ref(),
        (&slot_wires, &slots_acc),
    );
    // 5. Finalize slots & SlotHostProjection / SlotSurfaceContract
    let mut slots = BTreeMap::new();
    let mut slot_host_projections = BTreeMap::new();
    let mut slot_surface_contracts = BTreeMap::new();

    for (slot_name, acc) in slots_acc {
        let branches = host_branches.remove(&slot_name).unwrap_or_default();
        let (projection, host_semantics) = build_host_projection(branches);
        if acc.exact && acc.has_fallback && acc.fallback_cardinality != FlowCardinality::ONE {
            resolver.error_owner(
                owner,
                "E410",
                format!("slot {slot_name} fallback requires exactly one flow root"),
            );
        }
        if let Some(sid) = slot_decl_handles.get(&slot_name)
            && let Some(qualified_slot) = owner.qualify(snapshot, *sid)
        {
            let surface =
                SlotSurfaceContract::new(qualified_slot, owner).with_host(projection.clone());
            slot_surface_contracts.insert(slot_name.clone(), surface);
        }
        if !slot_surface_contracts.contains_key(&slot_name)
            && let Some(source) = forwarded_surfaces.remove(&slot_name)
        {
            slot_surface_contracts.insert(
                slot_name.clone(),
                SlotSurfaceContract::new(source, owner).with_host(projection.clone()),
            );
        }
        slot_host_projections.insert(slot_name.clone(), projection);

        let part = if acc.parts.len() == 1 {
            acc.parts.iter().next().cloned()
        } else {
            None
        };

        slots.insert(
            slot_name.clone(),
            SlotContractSummary {
                wire: acc.wire,
                projections: projections
                    .get(&slot_name)
                    .copied()
                    .unwrap_or(RetainedCardinality::ManyOrUnknown),
                name: slot_name,
                fields: acc.fields,
                required: acc.exact && !acc.can_omit,
                has_fallback: acc.has_fallback,
                cardinality: if acc.exact {
                    SlotCardinality::ExactOne
                } else {
                    SlotCardinality::Any
                },
                fallback_cardinality: acc.fallback_cardinality,
                anchored: acc.anchored,
                repeatable: acc.repeatable,
                retained_fallback: acc.retained_fallback,
                part,
                parts: acc.parts,
                capability_mask: acc.capability_mask,
                host_semantics,
            },
        );
    }

    // 6. Run typed expression check for this component to obtain refined slot payload types.
    let mut diags = resolver.diagnostics;
    let inherited = (wraps.is_none()
        && verified_root_node.is_some()
        && !scope.package_surface.contains_key(&name))
    .then(|| delegated_controller(universe, owner))
    .flatten();
    let mut body_out = crate::sema::expr::check_component_body(
        universe,
        owner,
        &param_types,
        wraps.as_ref().or(inherited.as_ref()),
        verified_root_node,
    );
    body_out.typed.slot_wires = slot_wires;
    if let Some(payloads) = &body_out.payloads {
        for (name, fields) in &payloads.fields.events {
            events.insert(
                name.clone(),
                fields
                    .iter()
                    .map(|(name, ty)| EventFieldSummary {
                        name: name.clone(),
                        ty_label: payloads.types.label(*ty),
                        public_type: payloads.types.project_public_type(
                            *ty,
                            false,
                            nominal_id_fn,
                            &mut public_graph,
                        ),
                    })
                    .collect(),
            );
        }
    }

    for (sname, typed_fields) in &body_out.slot_payload_types {
        if let Some(slot) = slots.get_mut(sname) {
            slot.fields.clone_from(typed_fields);
        }
    }
    diags.extend(body_out.diagnostics);

    if spread_on_verified_root && let (Some(w), Some(root)) = (&wraps, &mut forwarded_root) {
        root.controller = Some((
            w.path.clone(),
            body_out
                .controller_relays
                .iter()
                .filter_map(|name| events.get(name))
                .filter_map(|fs| {
                    if let [f] = fs.as_slice() {
                        Some(f.ty_label.clone())
                    } else {
                        None
                    }
                })
                .collect(),
        ));
    }
    let native_host = verified_root_node.and_then(|id| {
        let tag = nominal_name(body, body.nodes().get(id)?.tag)?;
        if let Some(symbol) = scope
            .resolve(&tag)
            .filter(|symbol| symbol.kind == ItemKind::Component)
        {
            universe
                .component_contract(symbol.owner)?
                .native_host
                .clone()
        } else {
            Some(tag)
        }
    });
    let contract = ComponentContract {
        native_host,
        payloads: body_out.payloads,
        owner,
        package: scope.package,
        name,
        visibility,
        type_parameters,
        parameters,
        outputs,
        events,
        parts,
        root_capability_mask,
        root_exclusions,
        state_scopes,
        forwarded_root,
        slots,
        flow_roots,
        retained_roots,
        single_flow_root: flow_roots == FlowCardinality::ONE,
        root_slot,
        root_lacks_portal_host,
        wraps,
        max_depth,
        callees,
    };

    let digest = digest_component_summary(&contract, &slot_host_projections);
    Some(ComponentSummary {
        typed: Arc::new(body_out.typed),
        type_graph: public_graph,
        contract,
        slot_host_projections,
        slot_surface_contracts,
        diagnostics: diags,
        digest,
    })
}

pub(crate) fn canonical_nominal_id(package: PackageId, owner: OwnerId, name: &str) -> String {
    let mut h = crate::Blake3Hasher::new();
    h.update(&package.raw().to_le_bytes());
    h.update(&owner.file.raw().to_le_bytes());
    h.update(&owner.local.canonical_name.to_le_bytes());
    h.update(&owner.local.disambiguator.to_le_bytes());
    h.update(name.as_bytes());
    let bytes = h.finalize();
    let mut out = String::from("@");
    for b in bytes.iter().take(16) {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn digest_component_summary(
    contract: &ComponentContract,
    projections: &BTreeMap<String, SlotHostProjection>,
) -> u64 {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(contract.name.as_bytes());
    bytes.push(0);
    bytes.push(contract.visibility as u8);
    bytes.push(u8::from(contract.single_flow_root));
    bytes.push(contract.flow_roots.min);
    bytes.push(contract.flow_roots.max);
    bytes.push(contract.retained_roots as u8);
    bytes.push(u8::from(contract.root_lacks_portal_host));
    if let Some(rs) = &contract.root_slot {
        bytes.push(1);
        bytes.extend_from_slice(rs.as_bytes());
    } else {
        bytes.push(0);
    }
    // Hash the full scope contract, including ambient reads and per-slot container paths.
    bytes.extend(format!("{:?}{:?}", contract.root_exclusions, contract.state_scopes).as_bytes());
    bytes.extend(contract.root_capability_mask.unwrap_or(0).to_le_bytes());
    bytes.push(u8::from(contract.root_capability_mask.is_some()));
    if let Some(fr) = &contract.forwarded_root {
        bytes.push(1);
        bytes.extend_from_slice(fr.tag.as_bytes());
        bytes.extend(fr.capability_mask.to_le_bytes());
        if let Some((tag, events)) = &fr.controller {
            bytes.extend_from_slice(tag.as_bytes());
            for event in events {
                bytes.extend_from_slice(event.as_bytes());
                bytes.push(0);
            }
        }
    } else {
        bytes.push(0);
    }
    if let Some(w) = &contract.wraps {
        bytes.push(1);
        bytes.extend_from_slice(w.path.as_bytes());
        if let Some(wr) = w.wire_role {
            bytes.push(wr.controller.0);
            bytes.push(wr.role.0);
        }
    } else {
        bytes.push(0);
    }
    for (k, p) in &contract.parameters {
        bytes.extend_from_slice(k.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(p.ty_label.as_bytes());
        bytes.extend_from_slice(p.public_type.as_bytes());
        bytes.push(u8::from(p.non_percent));
        bytes.push(p.direction as u8);
        bytes.push(p.inout_kind.map_or(0, |k| k as u8 + 1));
        bytes.push(u8::from(p.has_default));
        if let Some(fp) = &p.default_fingerprint {
            bytes.extend_from_slice(fp.as_bytes());
        }
    }
    for (k, o) in &contract.outputs {
        bytes.extend_from_slice(k.as_bytes());
        bytes.extend_from_slice(o.ty_label.as_bytes());
        bytes.extend_from_slice(o.public_type.as_bytes());
        bytes.push(u8::from(o.non_percent));
    }
    for (k, ev) in &contract.events {
        bytes.extend_from_slice(k.as_bytes());
        for f in ev {
            if let Some(n) = &f.name {
                bytes.extend_from_slice(n.as_bytes());
            }
            bytes.extend_from_slice(f.ty_label.as_bytes());
            bytes.extend_from_slice(f.public_type.as_bytes());
        }
    }
    for (k, &caps) in &contract.parts {
        bytes.extend_from_slice(k.as_bytes());
        bytes.extend(caps.to_le_bytes());
    }
    for (k, s) in &contract.slots {
        bytes.extend_from_slice(k.as_bytes());
        let host = &s.host_semantics;
        bytes.extend_from_slice(&host.branch_count.to_le_bytes());
        bytes.extend_from_slice(&[
            host.is_uniform as u8,
            host.any_typography_reset as u8,
            host.any_backdrop_reset as u8,
        ]);
        bytes.push(u8::from(s.required));
        bytes.push(u8::from(s.has_fallback));
        bytes.push(u8::from(s.cardinality == SlotCardinality::ExactOne));
        bytes.push(s.fallback_cardinality.min);
        bytes.push(s.fallback_cardinality.max);
        if let Some(path) = &s.wire {
            bytes.extend(path.as_bytes());
            bytes.push(0);
        }
        bytes.push(u8::from(s.anchored));
        bytes.push(u8::from(s.repeatable));
        bytes.extend([s.projections as u8, s.retained_fallback as u8]);
        bytes.extend(s.capability_mask.to_le_bytes());
        for (fnm, fty) in &s.fields {
            bytes.extend_from_slice(fnm.as_bytes());
            bytes.extend_from_slice(fty.as_bytes());
        }
        for p in &s.parts {
            bytes.extend_from_slice(p.as_bytes());
        }
    }
    for (k, proj) in projections {
        bytes.extend_from_slice(k.as_bytes());
        match proj {
            SlotHostProjection::Unknown => bytes.push(0),
            SlotHostProjection::Uniform(h) => {
                bytes.push(1);
                bytes.push(u8::from(h.typography_reset));
                bytes.push(u8::from(h.backdrop_reset));
            }
            SlotHostProjection::MultiBranch(bs) => {
                bytes.push(2);
                bytes.extend_from_slice(&(bs.len() as u32).to_le_bytes());
                for b in bs.iter() {
                    bytes.push(u8::from(b.host.typography_reset));
                    bytes.push(u8::from(b.host.backdrop_reset));
                    bytes.extend_from_slice(&(b.conditions.len() as u32).to_le_bytes());
                }
            }
        }
    }
    hash_bytes_64(&bytes)
}

// A private root helper can implement a wrapper's controller. Only inherit
// the controller when every local call delegates the root to that helper.
fn delegated_controller(
    universe: &SemaUniverse<'_>,
    owner: OwnerId,
) -> Option<WrappedControllerSummary> {
    use crate::sema::resolve::ResolvedBinding;
    let scope = universe.scope(owner.file)?;
    let mut inherited: Option<WrappedControllerSummary> = None;
    for binding in scope.local.values() {
        let ResolvedBinding::Symbol(sym) = binding else {
            continue;
        };
        if sym.kind != ItemKind::Component || sym.owner.file != owner.file {
            continue;
        }
        let (_, _, body) = universe.body(sym.owner)?;
        for (id, node) in body.nodes().iter() {
            let Some(tag) = nominal_name(body, node.tag) else {
                continue;
            };
            if scope.resolve(&tag).is_none_or(|s| s.owner != owner) {
                continue;
            }
            let mut roots = body
                .block(component_body_block(body)?)?
                .iter()
                .copied()
                .filter(|s| is_flow_stmt(*s));
            if !matches!(roots.next(), Some(HirStmt::Node(n)) if n == id) || roots.next().is_some()
            {
                return None;
            }
            let controller = extract_wraps(body)?;
            if inherited
                .as_ref()
                .is_some_and(|w| w.path != controller.path)
            {
                return None;
            }
            inherited = Some(controller);
        }
    }
    inherited
}

pub(super) fn extract_wraps(body: &BodyHir) -> Option<WrappedControllerSummary> {
    for stmt in body.block(body.root().fields).unwrap_or_default() {
        if let HirStmt::Wraps(expr_id, wire_role) = *stmt {
            let path = body_path_string(body, expr_id).unwrap_or_default();
            let (controller_id, controller_tag) = match resolve_controller_tag(&path) {
                Some((id, tag)) => (id.map(ControllerTypeId), Some(tag.to_owned())),
                None => (None, None),
            };
            return Some(WrappedControllerSummary {
                path,
                controller_id,
                controller_tag,
                wire_role,
            });
        }
    }
    None
}

fn resolve_event_fields(
    resolver: &mut HirResolver<'_>,
    owner: OwnerId,
    body: &BodyHir,
    estmts: &[HirStmt],
    subst: &TypeSubst,
    public_graph: &mut PublicTypeGraph,
    nominal_id_fn: impl Fn(NominalOrigin, &str) -> String + Copy,
) -> Vec<EventFieldSummary> {
    let Some(pblock) = estmts.iter().find_map(|s| match *s {
        HirStmt::Declare(Declaration::Payload, b) => Some(b),
        _ => None,
    }) else {
        return Vec::new();
    };
    let pstmts = body.block(pblock).unwrap_or_default();
    if let Some(pos_ty) = pstmts.iter().find_map(|s| match *s {
        HirStmt::Type(t) => Some(t),
        _ => None,
    }) {
        let ty = resolver
            .resolve_hir_type(owner, body, pos_ty, subst)
            .unwrap_or_else(|_| resolver.types.unknown());
        let public_type =
            resolver
                .types
                .project_public_type(ty, false, nominal_id_fn, public_graph);
        return vec![EventFieldSummary {
            name: None,
            ty_label: resolver.types.label(ty),
            public_type,
        }];
    }
    let mut fields = Vec::new();
    for stmt in pstmts {
        if let HirStmt::Declare(Declaration::Field, fblock) = *stmt {
            let fstmts = body.block(fblock).unwrap_or_default();
            let fname = fstmts.iter().find_map(|s| match *s {
                HirStmt::Label(sym) | HirStmt::Binder(sym) => body.text(sym).map(str::to_owned),
                _ => None,
            });
            let ty = fstmts
                .iter()
                .find_map(|s| match *s {
                    HirStmt::Type(t) => Some(t),
                    _ => None,
                })
                .map(|t| {
                    resolver
                        .resolve_hir_type(owner, body, t, subst)
                        .unwrap_or_else(|_| resolver.types.unknown())
                })
                .unwrap_or_else(|| resolver.types.unknown());
            let public_type =
                resolver
                    .types
                    .project_public_type(ty, false, nominal_id_fn, public_graph);
            fields.push(EventFieldSummary {
                name: fname,
                ty_label: resolver.types.label(ty),
                public_type,
            });
        }
    }
    fields
}

#[derive(Default, Clone)]
struct SlotAcc {
    wire: Option<String>,
    fields: Vec<(String, String)>,
    exact: bool,
    anchored: bool,
    repeatable: bool,
    can_omit: bool,
    has_fallback: bool,
    parts: BTreeSet<String>,
    capability_mask: u16,
    fallback_cardinality: FlowCardinality,
    retained_fallback: RetainedCardinality,
    fallback_seen: bool,
}

impl SlotAcc {
    fn merge(&mut self, other: Self) {
        if self.fields.is_empty() {
            self.fields = other.fields;
        }
        self.exact |= other.exact;
        self.anchored |= other.anchored;
        self.repeatable |= other.repeatable;
        self.can_omit &= other.can_omit;
        self.has_fallback |= other.has_fallback;
        self.parts.extend(other.parts);
        self.capability_mask |= other.capability_mask;
        if other.fallback_seen {
            self.add_fallback(other.fallback_cardinality, other.retained_fallback);
        }
    }
    fn add_fallback(&mut self, layout: FlowCardinality, retained: RetainedCardinality) {
        if self.fallback_seen {
            self.fallback_cardinality = self.fallback_cardinality.either(layout);
            self.retained_fallback = self.retained_fallback.either(retained);
        } else {
            self.fallback_cardinality = layout;
            self.retained_fallback = retained;
            self.fallback_seen = true;
        }
    }
}

type HostBranchesMap = BTreeMap<String, Vec<(Vec<BranchCondition>, Option<RenderedHost>)>>;

struct SlotWalkCtx<'a, 'b> {
    universe: &'a SemaUniverse<'a>,
    snapshot: &'a ModuleSnapshot,
    owner: OwnerId,
    body: &'a BodyHir,
    scope: &'a ModuleScope,
    param_types: &'a BTreeMap<String, TypeId>,
    resolver: &'b mut HirResolver<'a>,
    callee_summaries: &'a BTreeMap<OwnerId, Arc<ComponentSummary>>,
    event_sites: BTreeMap<String, Vec<Vec<BranchCondition>>>,
    events: &'b mut BTreeMap<String, Vec<EventFieldSummary>>,
    parts: &'b mut BTreeMap<String, u16>,
    slots: &'b mut BTreeMap<String, SlotAcc>,
    host_branches: &'b mut HostBranchesMap,
    forwarded_surfaces: &'b mut BTreeMap<String, crate::hir::OwnerQualified<crate::hir::Slot>>,
    slot_decl_handles: &'b mut BTreeMap<String, SlotId>,
    ancestor_skins: Vec<Vec<SkinSummary>>,
    branch_stack: Vec<BranchCondition>,
    enclosing_host: Option<RenderedHost>,
    in_repeated: bool,
    local_types: BTreeMap<String, TypeId>,
    local_changes: Vec<(&'a str, Option<TypeId>)>,
}

enum SlotTask {
    Block(Block),
    RestoreLocals(usize),
    Stmt(HirStmt),
    Child(HirStmt, Option<OwnerId>),
    ExitNode(Option<RenderedHost>),
    EnterBranch(BranchCondition),
    ExitBranch,
    RestoreRepeat(bool),
}
impl<'a> SlotWalkCtx<'a, '_> {
    fn walk_block(&mut self, block: Block) {
        use SlotTask::*;
        let mut work = vec![Block(block)];
        while let Some(task) = work.pop() {
            match task {
                Block(b) => {
                    work.push(RestoreLocals(self.local_changes.len()));
                    work.extend(
                        self.body
                            .block(b)
                            .unwrap_or_default()
                            .iter()
                            .rev()
                            .copied()
                            .map(Stmt),
                    );
                }
                RestoreLocals(saved) => {
                    for (name, previous) in self.local_changes.drain(saved..).rev() {
                        if let Some(ty) = previous {
                            self.local_types.insert(name.to_owned(), ty);
                        } else {
                            self.local_types.remove(name);
                        }
                    }
                }
                Stmt(stmt) => self.walk_stmt(stmt, &mut work),
                Child(stmt, owner) => self.walk_child(stmt, owner, &mut work),
                ExitNode(host) => {
                    self.enclosing_host = host;
                    self.ancestor_skins.pop();
                }
                EnterBranch(cond) => self.branch_stack.push(cond),
                ExitBranch => {
                    self.branch_stack.pop();
                }
                RestoreRepeat(repeated) => self.in_repeated = repeated,
            }
        }
    }

    fn walk_stmt(&mut self, stmt: HirStmt, work: &mut Vec<SlotTask>) {
        match stmt {
            HirStmt::Node(nid) => self.walk_node(nid, work),
            HirStmt::Slot(sid) => self.record_slot_decl(sid, work),
            HirStmt::Control(Control::If, b) => self.walk_if(b, work),
            HirStmt::Control(Control::Match, b) => self.walk_match(b, work),
            HirStmt::Control(Control::For, b) => {
                work.push(SlotTask::RestoreRepeat(self.in_repeated));
                self.in_repeated = true;
                for item in self.body.block(b).unwrap_or_default().iter().rev() {
                    if let HirStmt::Control(Control::Scope, body_b) = *item {
                        work.push(SlotTask::Block(body_b));
                    }
                }
            }
            HirStmt::Control(Control::Scope, b) => work.push(SlotTask::Block(b)),
            HirStmt::Declare(Declaration::Let | Declaration::State | Declaration::Computed, b) => {
                let stmts = self.body.block(b).unwrap_or_default();
                let ty = stmts.iter().find_map(|s| match *s {
                    HirStmt::Type(t) => self
                        .resolver
                        .resolve_hir_type(self.owner, self.body, t, &TypeSubst::new())
                        .ok(),
                    _ => None,
                });
                if let Some(ty) = ty {
                    for s in stmts {
                        if let HirStmt::Binder(sym) = *s
                            && let Some(n) = self.body.text(sym)
                        {
                            let old = self.local_types.insert(n.to_owned(), ty);
                            self.local_changes.push((n, old));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn walk_if(&mut self, block: Block, work: &mut Vec<SlotTask>) {
        let stmts = self.body.block(block).unwrap_or_default();
        let mut cond_expr: Option<ExprId> = None;
        let mut scopes = Vec::new();
        let mut else_block = None;
        for s in stmts {
            match *s {
                HirStmt::Control(Control::Scope, b) => scopes.push(b),
                HirStmt::Control(Control::Else, b) => else_block = Some(b),
                _ => {}
            }
        }
        if let Some(&cond_scope) = scopes.first() {
            for cs in self.body.block(cond_scope).unwrap_or_default() {
                match *cs {
                    HirStmt::Expr(e) => cond_expr = Some(e),
                    HirStmt::Control(Control::IfLet, ilb) => {
                        cond_expr =
                            self.body.block(ilb).unwrap_or_default().iter().find_map(
                                |x| match *x {
                                    HirStmt::Expr(e) => Some(e),
                                    _ => None,
                                },
                            );
                    }
                    _ => {}
                }
            }
        }
        let qualified_cond = cond_expr.and_then(|e| self.owner.qualify(self.snapshot, e));
        if let Some(eb) = else_block {
            if qualified_cond.is_some() {
                work.push(SlotTask::ExitBranch);
            }
            for &s in self.body.block(eb).unwrap_or_default().iter().rev() {
                if matches!(s, HirStmt::Control(Control::Scope | Control::If, _)) {
                    work.push(SlotTask::Stmt(s));
                }
            }
            if let Some(q) = qualified_cond {
                work.push(SlotTask::EnterBranch(BranchCondition::WhenFalse(q)));
            }
        }
        if let Some(&b) = scopes.get(1) {
            if let Some(q) = qualified_cond {
                self.branch_stack.push(BranchCondition::WhenTrue(q));
                work.push(SlotTask::ExitBranch);
            }
            work.push(SlotTask::Block(b));
        }
    }

    fn walk_match(&mut self, block: Block, work: &mut Vec<SlotTask>) {
        let stmts = self.body.block(block).unwrap_or_default();
        let scrutinee = stmts.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        });
        let qualified_input = scrutinee.and_then(|e| self.owner.qualify(self.snapshot, e));
        let start = work.len();
        let mut arm_index = 0;
        for &s in stmts {
            if let HirStmt::Control(Control::Arm, ab) = s {
                if let Some(input) = qualified_input {
                    work.push(SlotTask::EnterBranch(BranchCondition::MatchArm {
                        input,
                        arm_index,
                    }));
                }
                for &item in self.body.block(ab).unwrap_or_default() {
                    if let HirStmt::Control(Control::Scope, b) = item {
                        work.push(SlotTask::Block(b));
                    }
                }
                if qualified_input.is_some() {
                    work.push(SlotTask::ExitBranch);
                }
                arm_index += 1;
            }
        }
        work[start..].reverse();
    }

    fn walk_node(&mut self, nid: NodeId, work: &mut Vec<SlotTask>) {
        let Some(node) = self.body.nodes().get(nid) else {
            return;
        };
        let tag = nominal_name(self.body, node.tag).unwrap_or_default();
        let callee_owner = self
            .scope
            .resolve(&tag)
            .filter(|s| s.kind == ItemKind::Component)
            .map(|s| s.owner);
        let callee_contract = callee_owner.and_then(|c| self.universe.component_contracts.get(&c));

        self.check_styles(nid, node, callee_contract.map(Arc::as_ref));
        // 1. Collect `as [export] part` declarations on this node.
        for stmt in self.body.block(node.children).unwrap_or_default() {
            if let HirStmt::Part(pid) = *stmt
                && let Some(part) = self.body.parts().get(pid)
                && part.exported
                && let Some(pname) = self.body.text(part.name)
            {
                let requested = part.caps.map(|c| resolve_caps(self.body, c).0);
                let caps = if let Some(inner_sym) = part.inner
                    && let Some(inner_name) = self.body.text(inner_sym)
                {
                    let inner_caps = callee_contract
                        .and_then(|c| c.parts.get(inner_name).copied())
                        .unwrap_or(NATIVE_PART_CAPS);
                    requested.unwrap_or(inner_caps)
                } else if let Some(callee) = callee_contract {
                    requested
                        .or(callee.root_capability_mask)
                        .unwrap_or(NATIVE_PART_CAPS)
                } else {
                    requested.unwrap_or(NATIVE_PART_CAPS)
                };
                if self
                    .parts
                    .insert(pname.to_owned(), caps)
                    .is_some_and(|old| old != caps)
                {
                    self.resolver.error_at(
                        self.owner,
                        pid,
                        "E417",
                        "export part capabilities differ across branches",
                    );
                }
            }
        }

        // 2. Collect attached skins on this node for ancestor part cap propagation.
        let attached = collect_attached_skins(self.universe, self.owner.file, self.body, node);
        self.ancestor_skins.push(attached);

        // 3. Compute rendered host if this is a native non-contents node.
        let prev_host = self.enclosing_host;
        if callee_owner.is_none()
            && !node_is_display_contents(self.body, node)
            && let Some(qualified_node) = self.owner.qualify(self.snapshot, nid)
        {
            let (typo_reset, backdrop_reset) = node_visual_resets(self.body, node);
            self.enclosing_host = Some(RenderedHost::new(
                qualified_node,
                typo_reset || prev_host.is_some_and(|h| h.typography_reset),
                backdrop_reset || prev_host.is_some_and(|h| h.backdrop_reset),
            ));
        }

        work.push(SlotTask::ExitNode(prev_host));
        if let Some(b) = node_body_block(self.body, node) {
            work.extend(
                self.body
                    .block(b)
                    .unwrap_or_default()
                    .iter()
                    .rev()
                    .map(|&s| SlotTask::Child(s, callee_owner)),
            );
        }
    }

    fn walk_child(&mut self, stmt: HirStmt, owner: Option<OwnerId>, work: &mut Vec<SlotTask>) {
        let callee = owner
            .and_then(|c| self.universe.component_contracts.get(&c))
            .map(Arc::as_ref);
        match stmt {
            HirStmt::Forward(fid) => self.handle_forward(fid, owner, callee, work),
            HirStmt::Control(Control::ExportGroup(_), group) => {
                for &s in self.body.block(group).unwrap_or_default().iter().rev() {
                    if matches!(s, HirStmt::Forward(_)) {
                        work.push(SlotTask::Child(s, owner));
                    }
                }
            }
            HirStmt::Control(Control::Fill(_), fb) => self.handle_fill(fb, callee, work),
            other => {
                work.push(SlotTask::RestoreRepeat(self.in_repeated));
                self.in_repeated |= callee
                    .and_then(|c| c.slots.get(""))
                    .is_some_and(|s| s.repeatable);
                work.push(SlotTask::Stmt(other));
            }
        }
    }

    fn handle_forward(
        &mut self,
        fid: crate::hir::Handle<crate::hir::Forward>,
        callee_owner: Option<OwnerId>,
        callee: Option<&ComponentContract>,
        work: &mut Vec<SlotTask>,
    ) {
        let Some(fwd) = self.body.forwards().get(fid) else {
            return;
        };
        match fwd.kind {
            ForwardKind::Part => {
                let Some(outer) = fwd.effective_outer.and_then(|s| self.body.text(s)) else {
                    return;
                };
                let inner = fwd.inner.and_then(|s| self.body.text(s)).unwrap_or(outer);
                let requested = fwd.caps.map(|c| resolve_caps(self.body, c).0);
                self.check_part_forward(fid, outer, inner, requested, callee);
                if let Some(&inner_caps) = callee.and_then(|c| c.parts.get(inner)) {
                    let caps = requested.unwrap_or(inner_caps);
                    self.parts.entry(outer.to_owned()).or_insert(caps);
                }
            }
            ForwardKind::Event => {
                let Some(outer) = fwd.effective_outer.and_then(|s| self.body.text(s)) else {
                    return;
                };
                let inner = fwd.inner.and_then(|s| self.body.text(s)).unwrap_or(outer);
                let paths = self.event_sites.entry(outer.to_owned()).or_default();
                if paths
                    .iter()
                    .any(|p| !structure::exclusive(p, &self.branch_stack))
                {
                    self.resolver.error_at(
                        self.owner,
                        fid,
                        "E408",
                        format!("duplicate exported event {outer}"),
                    );
                }
                paths.push(self.branch_stack.clone());
                if let Some(inner_fields) = callee.and_then(|c| c.events.get(inner)) {
                    self.events
                        .entry(outer.to_owned())
                        .or_insert_with(|| inner_fields.clone());
                }
            }
            ForwardKind::Slot => {
                let inner_name = fwd
                    .inner
                    .and_then(|s| self.body.text(s))
                    .unwrap_or_default();
                let outer_name = fwd
                    .effective_outer
                    .and_then(|s| self.body.text(s))
                    .unwrap_or_default()
                    .to_owned();
                if callee.is_none_or(|c| !c.slots.contains_key(inner_name))
                    || self.host_branches.get(&outer_name).is_some_and(|sites| {
                        sites
                            .iter()
                            .any(|(path, _)| !structure::exclusive(path, &self.branch_stack))
                    })
                {
                    self.resolver.error_at(
                        self.owner,
                        fid,
                        "E410",
                        format!("unknown or duplicate exported slot {outer_name}"),
                    );
                }
                let mut acc = if let Some(target) = callee.and_then(|c| c.slots.get(inner_name)) {
                    SlotAcc {
                        wire: target.wire.clone(),
                        fields: target.fields.clone(),
                        exact: target.cardinality == SlotCardinality::ExactOne,
                        anchored: target.anchored,
                        repeatable: target.repeatable || self.in_repeated,
                        can_omit: target.has_fallback || !target.required,
                        has_fallback: target.has_fallback,
                        parts: target.parts.clone(),
                        capability_mask: target.capability_mask,
                        fallback_cardinality: target.fallback_cardinality,
                        retained_fallback: target.retained_fallback,
                        fallback_seen: true,
                    }
                } else {
                    SlotAcc {
                        repeatable: self.in_repeated,
                        ..SlotAcc::default()
                    }
                };

                // Inspect delegation scope (`Control::Scope` inside `fwd.payload`).
                let mut explicit_fallback_block = None;
                for s in self.body.block(fwd.payload).unwrap_or_default() {
                    if let HirStmt::Control(Control::Scope, dblock) = *s {
                        for ds in self.body.block(dblock).unwrap_or_default() {
                            match *ds {
                                HirStmt::Control(Control::Payload(true), args_b) => {
                                    let explicit = self.parse_slot_args(args_b);
                                    if explicit.wire.is_some() && acc.wire.is_none() {
                                        acc.can_omit = false;
                                        acc.has_fallback = false;
                                        acc.fallback_cardinality = FlowCardinality::ZERO;
                                        acc.retained_fallback = RetainedCardinality::Zero;
                                    }
                                    if let Some(path) = explicit.wire
                                        && acc.wire.replace(path.clone()).is_some_and(|p| p != path)
                                    {
                                        self.resolver.error_at(
                                            self.owner,
                                            fid,
                                            "E410",
                                            "conflicting forwarded slot wire",
                                        );
                                    }
                                    if !explicit.fields.is_empty() {
                                        acc.fields = explicit.fields;
                                    }
                                    acc.anchored |= explicit.anchored;
                                    acc.exact |= explicit.exact;
                                    acc.parts.extend(explicit.parts);
                                }
                                HirStmt::Control(Control::Scope, fb_b) => {
                                    acc.fallback_seen = false;
                                    acc.has_fallback = true;
                                    acc.can_omit = true;
                                    explicit_fallback_block = Some(fb_b);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                for part in &acc.parts {
                    acc.capability_mask |= self.ancestor_part_cap_mask(part);
                }

                // Propagate rendered host projection from callee summary if available.
                let mut propagated_host = false;
                if let Some(c_owner) = callee_owner
                    && let Some(c_sum) = self.callee_summaries.get(&c_owner)
                    && let Some(c_proj) = c_sum.slot_host_projections.get(inner_name)
                {
                    if let Some(surface) = c_sum.slot_surface_contracts.get(inner_name) {
                        self.forwarded_surfaces
                            .insert(outer_name.clone(), surface.slot);
                    }
                    match c_proj {
                        SlotHostProjection::Uniform(host) => {
                            self.host_branches
                                .entry(outer_name.clone())
                                .or_default()
                                .push((self.branch_stack.clone(), Some(*host)));
                            propagated_host = true;
                        }
                        SlotHostProjection::MultiBranch(branches) => {
                            for b in branches.iter() {
                                let mut conds = self.branch_stack.clone();
                                conds.extend(b.conditions.iter().copied());
                                self.host_branches
                                    .entry(outer_name.clone())
                                    .or_default()
                                    .push((conds, Some(b.host)));
                            }
                            propagated_host = true;
                        }
                        SlotHostProjection::Unknown => {}
                    }
                }
                if !propagated_host {
                    self.host_branches
                        .entry(outer_name.clone())
                        .or_default()
                        .push((self.branch_stack.clone(), self.enclosing_host));
                }

                if let Some(existing) = self.slots.get_mut(&outer_name) {
                    if existing.fields != acc.fields
                        || existing.exact != acc.exact
                        || existing.wire != acc.wire
                        || existing.anchored != acc.anchored
                    {
                        self.resolver.error_at(
                            self.owner,
                            fid,
                            "E410",
                            "inconsistent exported slot contracts across branches",
                        );
                    }
                    existing.merge(acc);
                } else {
                    self.slots.insert(outer_name, acc);
                }

                if let Some(fb_b) = explicit_fallback_block {
                    work.push(SlotTask::Block(fb_b));
                }
            }
        }
    }

    fn handle_fill(
        &mut self,
        fb: Block,
        callee: Option<&'a ComponentContract>,
        work: &mut Vec<SlotTask>,
    ) {
        let stmts = self.body.block(fb).unwrap_or_default();
        let fill_name = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Label(sym) => self.body.text(sym),
                _ => None,
            })
            .unwrap_or_default();
        let dest = callee.and_then(|c| c.slots.get(fill_name));
        work.push(SlotTask::RestoreRepeat(self.in_repeated));
        if dest.is_some_and(|d| d.repeatable) {
            self.in_repeated = true;
        }
        for s in stmts.iter().rev() {
            if let HirStmt::Control(Control::Scope, body_b) = *s {
                work.push(SlotTask::Block(body_b));
            }
        }
    }

    fn record_slot_decl(&mut self, sid: SlotId, work: &mut Vec<SlotTask>) {
        let Some(slot) = self.body.slots().get(sid) else {
            return;
        };
        let slot_name = slot
            .name
            .and_then(|n| self.body.text(n))
            .unwrap_or_default()
            .to_owned();
        if self.host_branches.get(&slot_name).is_some_and(|sites| {
            sites
                .iter()
                .any(|(path, _)| !structure::exclusive(path, &self.branch_stack))
        }) {
            self.resolver.error_at(
                self.owner,
                sid,
                "E410",
                format!("slot {slot_name} sites must be mutually exclusive"),
            );
        }
        self.slot_decl_handles
            .entry(slot_name.clone())
            .or_insert(sid);

        let mut acc = SlotAcc {
            repeatable: self.in_repeated,
            has_fallback: slot.has_fallback,
            can_omit: slot.has_fallback,
            ..SlotAcc::default()
        };
        let mut fallback_block = None;
        for s in self.body.block(slot.contract).unwrap_or_default() {
            match *s {
                HirStmt::Control(Control::Payload(true), args_b) => {
                    let parsed = self.parse_slot_args(args_b);
                    acc.wire = parsed.wire;
                    acc.fields = parsed.fields;
                    acc.anchored = parsed.anchored;
                    acc.exact = parsed.exact;
                    acc.parts = parsed.parts;
                }
                HirStmt::Control(Control::Scope, fb_b) => {
                    fallback_block = Some(fb_b);
                }
                _ => {}
            }
        }
        for part in &acc.parts {
            acc.capability_mask |= self.ancestor_part_cap_mask(part);
        }

        self.host_branches
            .entry(slot_name.clone())
            .or_default()
            .push((self.branch_stack.clone(), self.enclosing_host));

        if let Some(existing) = self.slots.get_mut(&slot_name) {
            if existing.wire != acc.wire
                || existing.anchored != acc.anchored
                || existing.exact != acc.exact
                || existing
                    .fields
                    .iter()
                    .map(|x| &x.0)
                    .ne(acc.fields.iter().map(|x| &x.0))
            {
                self.resolver.error_at(
                    self.owner,
                    sid,
                    "E410",
                    "slot sites must have matching signatures",
                );
            }
            existing.merge(acc);
        } else {
            self.slots.insert(slot_name, acc);
        }
        if let Some(fb_b) = fallback_block {
            work.push(SlotTask::Block(fb_b));
        }
    }

    fn parse_slot_args(&mut self, args_block: Block) -> SlotAcc {
        let mut acc = SlotAcc::default();
        let mut has_handle = false;
        for item in self.body.block(args_block).unwrap_or_default() {
            if let HirStmt::Control(Control::Payload(false), arg_b) = *item {
                let stmts = self.body.block(arg_b).unwrap_or_default();
                let key = stmts.iter().find_map(|s| match *s {
                    HirStmt::Label(sym) | HirStmt::Binder(sym) => self.body.text(sym),
                    _ => None,
                });
                match key {
                    Some("wire") => {
                        let path = stmts.iter().find_map(|s| {
                            if let HirStmt::Expr(id) = *s {
                                body_path_string(self.body, id)
                            } else {
                                None
                            }
                        });
                        if path.is_none() || acc.wire.is_some() {
                            self.resolver.error_owner(
                                self.owner,
                                "E410",
                                "expected a single nominal slot wire",
                            );
                        }
                        acc.wire = path;
                    }
                    Some("anchor") => acc.anchored = true,
                    Some("handle") => has_handle = true,
                    Some("part") => {
                        if let Some(part_name) = stmts
                            .iter()
                            .filter_map(|s| match *s {
                                HirStmt::Label(sym) => self.body.text(sym),
                                _ => None,
                            })
                            .nth(1)
                        {
                            acc.parts.insert(part_name.to_owned());
                        }
                    }

                    Some(param_name) => {
                        let expr = stmts.iter().find_map(|s| match *s {
                            HirStmt::Expr(e) => Some(e),
                            _ => None,
                        });
                        let ty_label = expr
                            .map(|e| self.quick_slot_expr_type(e))
                            .unwrap_or_else(|| "<unresolved>".to_owned());
                        acc.fields.push((param_name.to_owned(), ty_label));
                    }
                    None => {}
                }
            }
        }
        acc.exact = acc.wire.is_some() || acc.anchored || has_handle || !acc.parts.is_empty();
        acc
    }

    fn quick_slot_expr_type(&self, expr_id: ExprId) -> String {
        let expr_id = unwrap_group(self.body, expr_id);
        let Some(expr) = self.body.exprs().get(expr_id) else {
            return "<unresolved>".to_owned();
        };
        match *expr {
            HirExpr::Ident(sym) => {
                if let Some(name) = self.body.text(sym)
                    && let Some(&ty) = self
                        .local_types
                        .get(name)
                        .or_else(|| self.param_types.get(name))
                {
                    return self.resolver.types.label(ty);
                }
                "<unresolved>".to_owned()
            }
            HirExpr::Literal(crate::hir::Literal::Str(_) | crate::hir::Literal::RawStr(_)) => {
                "String".to_owned()
            }
            HirExpr::Literal(crate::hir::Literal::Bool(_)) => "Bool".to_owned(),
            HirExpr::Literal(crate::hir::Literal::Int(_)) => "Int".to_owned(),
            HirExpr::Literal(crate::hir::Literal::U64(_)) => "u64".to_owned(),
            HirExpr::Literal(crate::hir::Literal::Float(_)) => "Number".to_owned(),
            HirExpr::Literal(crate::hir::Literal::Color(_)) => "Color".to_owned(),
            _ => "<unresolved>".to_owned(),
        }
    }

    fn ancestor_part_cap_mask(&self, part: &str) -> u16 {
        let mut mask = 0u16;
        for skins in &self.ancestor_skins {
            for skin in skins {
                if let Some(&caps) = skin.part_caps.get(part) {
                    mask |= caps;
                }
            }
        }
        mask
    }
}

fn node_visual_resets(body: &BodyHir, node: &HirNode) -> (bool, bool) {
    let mut typo_reset = node_has_directive(body, node, BuiltinDirective::Portal);
    let mut backdrop_reset = typo_reset || node_has_theme_apply(body, node);
    for stmt in structure::node_items(body, node) {
        if let HirStmt::Attach(id) = stmt
            && body
                .attachments()
                .get(id)
                .is_some_and(|a| a.patch.is_some())
        {
            backdrop_reset = true;
        }
        if let HirStmt::Attr(aid) = stmt
            && let Some(HirAttr::Property(Some(k), e)) = body.attrs().get(aid)
            && let Some(prop) = body.text(*k)
        {
            match prop {
                "typography_boundary" if dot_member_name(body, *e) == Some("reset") => {
                    typo_reset = true;
                }
                "color" | "font_size" | "font_family" | "font_weight" | "line_height"
                | "letter_spacing"
                    if dot_member_name(body, *e) != Some("inherit") =>
                {
                    typo_reset = true;
                }
                "bg" | "bg_gradient" | "backdrop_blur"
                    if dot_member_name(body, *e) != Some("transparent") =>
                {
                    backdrop_reset = true;
                }
                _ => {}
            }
        }
    }
    (typo_reset, backdrop_reset)
}

pub(super) struct AttachedSkinCall {
    pub(super) skin: SkinSummary,
    pub(super) args: Vec<HirArg>,
    pub(super) arm_scope: Option<usize>,
    pub(super) arm_locals: BTreeSet<String>,
}

pub(super) fn collect_attached_skins(
    universe: &SemaUniverse<'_>,
    file: FileId,
    body: &BodyHir,
    node: &HirNode,
) -> Vec<SkinSummary> {
    collect_attached_skin_calls(universe, file, body, node)
        .into_iter()
        .map(|call| call.skin)
        .collect()
}

pub(super) fn collect_attached_skin_calls(
    universe: &SemaUniverse<'_>,
    file: FileId,
    body: &BodyHir,
    node: &HirNode,
) -> Vec<AttachedSkinCall> {
    let Some(skin_expr) = node_prop_expr(body, node, "skin") else {
        return Vec::new();
    };
    let mut pending: Vec<(ExprId, Option<usize>, BTreeSet<String>)> =
        vec![(skin_expr, None, BTreeSet::new())];
    let mut next_arm_scope = 0usize;
    let mut out = Vec::new();
    while let Some((eid, arm_scope, arm_locals)) = pending.pop() {
        let eid = unwrap_group(body, eid);
        let Some(expr) = body.exprs().get(eid) else {
            continue;
        };
        let mut name_expr = None;
        let mut call_args = Vec::new();
        match *expr {
            HirExpr::Ident(_) | HirExpr::Path(_) | HirExpr::Specialized(_) => {
                name_expr = Some(eid);
            }
            HirExpr::Call { callee, args } => {
                name_expr = Some(callee);
                call_args = args.get(body.args()).unwrap_or_default().to_vec();
            }
            HirExpr::List(args) => {
                for arg in args.get(body.args()).unwrap_or_default() {
                    match *arg {
                        HirArg::Value(e) | HirArg::Spread(e) => {
                            pending.push((e, arm_scope, arm_locals.clone()));
                        }
                        _ => {}
                    }
                }
            }
            HirExpr::Ternary {
                then_expr,
                else_expr,
                ..
            } => {
                pending.push((then_expr, arm_scope, arm_locals.clone()));
                pending.push((else_expr, arm_scope, arm_locals.clone()));
            }
            HirExpr::Binary {
                op: crate::hir::BinaryOp::Coalesce,
                lhs,
                rhs,
            } => {
                pending.push((lhs, arm_scope, arm_locals.clone()));
                pending.push((rhs, arm_scope, arm_locals.clone()));
            }
            HirExpr::Match { arms, .. } => {
                for arm in body.block(arms).unwrap_or_default() {
                    if let HirStmt::ValueArm(ab) = *arm {
                        let stmts = body.block(ab).unwrap_or_default();
                        if let Some(HirStmt::Expr(e)) = stmts.last() {
                            let scope_id = next_arm_scope;
                            next_arm_scope += 1;
                            let mut locals = arm_locals.clone();
                            for stmt in stmts {
                                if let HirStmt::Pattern(pat) = *stmt {
                                    collect_pattern_binders(body, pat, &mut locals);
                                }
                            }
                            pending.push((*e, Some(scope_id), locals));
                        }
                    }
                }
            }
            _ => {}
        }
        if let Some(ne) = name_expr
            && let Some(name) = body_path_string(body, ne)
            && let Some(sym) = universe.resolve(file, &name)
            && sym.kind == ItemKind::Skin
            && let Some(skin) = universe.skins.get(&sym.owner)
        {
            out.push(AttachedSkinCall {
                skin: skin.clone(),
                args: call_args,
                arm_scope,
                arm_locals,
            });
        }
    }
    out
}

fn collect_pattern_binders(
    body: &BodyHir,
    pat: crate::hir::Handle<crate::hir::HirPattern>,
    out: &mut BTreeSet<String>,
) {
    use crate::hir::HirPattern;
    let mut stack = vec![pat];
    while let Some(id) = stack.pop() {
        let Some(p) = body.patterns().get(id) else {
            continue;
        };
        match *p {
            HirPattern::Bind(sym) => {
                if let Some(name) = body.text(sym) {
                    out.insert(name.to_owned());
                }
            }
            HirPattern::Named(_, child) => {
                stack.push(child);
            }
            HirPattern::Alternative(block)
            | HirPattern::Tuple(block)
            | HirPattern::Variant(_, block, _) => {
                for stmt in body.block(block).unwrap_or_default() {
                    if let HirStmt::Pattern(child) = *stmt {
                        stack.push(child);
                    }
                }
            }
            _ => {}
        }
    }
}

fn build_host_projection(
    branches: Vec<(Vec<BranchCondition>, Option<RenderedHost>)>,
) -> (SlotHostProjection, SlotHostSemantics) {
    if branches.is_empty() || branches.iter().any(|(_, host)| host.is_none()) {
        return (SlotHostProjection::Unknown, SlotHostSemantics::default());
    }
    let resolved: Vec<HostBranch> = branches
        .into_iter()
        .filter_map(|(conds, host)| {
            let host = host?;
            let conds: Box<[BranchCondition]> = if conds.is_empty() {
                Box::from([BranchCondition::Unconditional])
            } else {
                conds.into_boxed_slice()
            };
            Some(HostBranch::new(conds, host))
        })
        .collect();
    if resolved.is_empty() {
        return (SlotHostProjection::Unknown, SlotHostSemantics::default());
    }
    let any_typography_reset = resolved.iter().any(|b| b.host.typography_reset);
    let any_backdrop_reset = resolved.iter().any(|b| b.host.backdrop_reset);
    let first_host = resolved[0].host;
    let all_unconditional_same = resolved
        .iter()
        .all(|b| b.host == first_host && b.conditions.as_ref() == [BranchCondition::Unconditional]);
    if all_unconditional_same {
        (
            SlotHostProjection::Uniform(first_host),
            SlotHostSemantics {
                is_uniform: true,
                branch_count: 1,
                any_typography_reset,
                any_backdrop_reset,
            },
        )
    } else {
        let count = resolved.len() as u32;
        (
            SlotHostProjection::MultiBranch(Arc::from(resolved)),
            SlotHostSemantics {
                is_uniform: false,
                branch_count: count,
                any_typography_reset,
                any_backdrop_reset,
            },
        )
    }
}

pub(super) fn is_flow_stmt(stmt: HirStmt) -> bool {
    matches!(
        stmt,
        HirStmt::Node(_)
            | HirStmt::Slot(_)
            | HirStmt::Control(Control::If | Control::Match | Control::For, _)
    )
}

pub(super) fn node_has_root_spread(body: &BodyHir, node: &HirNode) -> bool {
    let Some(actuals) = node_actuals_block(body, node) else {
        return false;
    };
    body.block(actuals).unwrap_or_default().iter().any(|s| {
        matches!(*s, HirStmt::Attr(aid) if matches!(body.attrs().get(aid), Some(HirAttr::Spread(_))))
    })
}

#[derive(Clone, Copy)]
struct HirFlow<'a> {
    body: &'a BodyHir,
    scope: &'a ModuleScope,
    universe: &'a SemaUniverse<'a>,
    slot_exact: &'a BTreeMap<String, bool>,
}

enum FlowTask<C> {
    Guarded(Block, C),
    Block(Block),
    Stmt(HirStmt),
    Free(Vec<HirStmt>),
    Value(C),
    Sum(usize),
    Either(usize),
}
impl HirFlow<'_> {
    fn block(&self, b: Block) -> FlowCardinality {
        self.flow(FlowTask::Block(b))
    }
    fn flow<C: RootCount>(&self, root: FlowTask<C>) -> C {
        use FlowTask::*;
        let mut work = vec![root];
        let mut values = Vec::new();
        let items = |b| self.body.block(b).unwrap_or_default();
        let scope = |s: &HirStmt| {
            if let HirStmt::Control(Control::Scope, b) = *s {
                Some(b)
            } else {
                None
            }
        };
        while let Some(task) = work.pop() {
            match task {
                Guarded(block, omitted) => {
                    work.push(Either(values.len()));
                    work.push(Value(omitted));
                    work.push(Block(block));
                }
                Sum(start) | Either(start) => {
                    let group = values.drain(start..);
                    let value = if matches!(task, Sum(_)) {
                        group.fold(C::ZERO, C::add)
                    } else {
                        group.reduce(C::either).unwrap_or(C::ZERO)
                    };
                    values.push(value);
                }
                Value(v) => values.push(v),
                Block(b) => {
                    work.push(Sum(values.len()));
                    work.extend(items(b).iter().rev().copied().map(Stmt));
                }
                Free(stmts) => {
                    work.push(Sum(values.len()));
                    work.extend(stmts.into_iter().rev().map(Stmt));
                }
                Stmt(HirStmt::Node(id)) => work.push(self.node_task(id)),
                Stmt(HirStmt::Control(Control::Scope, b)) => work.push(Block(b)),
                Stmt(HirStmt::Control(Control::If, b)) => {
                    let then = items(b).iter().filter_map(scope).nth(1).map(Block);
                    let other = items(b)
                        .iter()
                        .find_map(|s| {
                            if let HirStmt::Control(Control::Else, b) = *s {
                                Some(b)
                            } else {
                                None
                            }
                        })
                        .and_then(|b| {
                            items(b)
                                .iter()
                                .find(|s| {
                                    matches!(s, HirStmt::Control(Control::Scope | Control::If, _))
                                })
                                .copied()
                        })
                        .map(Stmt);
                    work.push(Either(values.len()));
                    work.push(other.unwrap_or(Value(C::ZERO)));
                    work.push(then.unwrap_or(Value(C::ZERO)));
                }
                Stmt(HirStmt::Control(Control::Match, b)) => {
                    work.push(Either(values.len()));
                    for &s in items(b).iter().rev() {
                        if let HirStmt::Control(Control::Arm, arm) = s {
                            work.push(
                                items(arm)
                                    .iter()
                                    .find_map(scope)
                                    .map_or(Value(C::ZERO), Block),
                            );
                        }
                    }
                }
                Stmt(s) => values.push(self.leaf(s)),
            }
        }
        values.pop().unwrap_or(C::ZERO)
    }
    fn leaf<C: RootCount>(&self, stmt: HirStmt) -> C {
        match stmt {
            HirStmt::Control(Control::For, _) => C::ANY,
            HirStmt::Slot(sid) => {
                let name = self
                    .body
                    .slots()
                    .get(sid)
                    .and_then(|s| s.name)
                    .and_then(|n| self.body.text(n))
                    .unwrap_or_default();
                if C::LAYOUT && self.slot_exact.get(name).copied().unwrap_or(false) {
                    C::ONE
                } else {
                    C::ANY
                }
            }
            HirStmt::Forward(fid) => {
                if let Some(f) = self.body.forwards().get(fid)
                    && f.kind == ForwardKind::Slot
                {
                    let name = f
                        .effective_outer
                        .and_then(|n| self.body.text(n))
                        .unwrap_or_default();
                    if C::LAYOUT && self.slot_exact.get(name).copied().unwrap_or(false) {
                        C::ONE
                    } else {
                        C::ANY
                    }
                } else {
                    C::ZERO
                }
            }
            _ => C::ZERO,
        }
    }

    fn node_task<C: RootCount>(&self, nid: NodeId) -> FlowTask<C> {
        let Some(node) = self.body.nodes().get(nid) else {
            return FlowTask::Value(C::ANY);
        };
        if C::LAYOUT && node_has_directive(self.body, node, BuiltinDirective::Portal) {
            return FlowTask::Value(C::ZERO);
        }
        if C::LAYOUT && node_is_display_contents(self.body, node) {
            return node_body_block(self.body, node)
                .map_or(FlowTask::Value(C::ZERO), FlowTask::Block);
        }
        let Some(tag) = nominal_name(self.body, node.tag) else {
            return FlowTask::Value(C::ONE);
        };
        let Some(callee_sym) = self
            .scope
            .resolve(&tag)
            .filter(|s| s.kind == ItemKind::Component)
        else {
            return FlowTask::Value(C::ONE);
        };
        let Some(callee) = self.universe.component_contracts.get(&callee_sym.owner) else {
            return FlowTask::Value(if C::LAYOUT { C::ONE } else { C::ANY });
        };
        if let Some(root_slot) = &callee.root_slot {
            let omitted = callee.slots.get(root_slot).map_or(C::ANY, C::fallback);
            return self
                .fill_task(node, root_slot, omitted)
                .unwrap_or(FlowTask::Value(omitted));
        }
        FlowTask::Value(C::roots(callee))
    }

    fn fill_task<C: RootCount>(
        &self,
        node: &HirNode,
        target_slot: &str,
        omitted: C,
    ) -> Option<FlowTask<C>> {
        let body_b = node_body_block(self.body, node)?;
        let stmts = structure::flattened(self.body, body_b);
        let mut free_items = Vec::new();
        let mut has_any = false;
        for &stmt in stmts {
            has_any = true;
            match stmt {
                HirStmt::Control(Control::Fill(_), fb) => {
                    let fstmts = self.body.block(fb).unwrap_or_default();
                    let name = fstmts
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Label(sym) => self.body.text(sym),
                            _ => None,
                        })
                        .unwrap_or_default();
                    if name == target_slot {
                        let guarded = fstmts.iter().any(|stmt| matches!(stmt, HirStmt::Expr(_)));
                        let card = fstmts
                            .iter()
                            .find_map(|s| match *s {
                                HirStmt::Control(Control::Scope, sc) if guarded => {
                                    Some(FlowTask::Guarded(sc, omitted))
                                }
                                HirStmt::Control(Control::Scope, sc) => Some(FlowTask::Block(sc)),
                                _ => None,
                            })
                            .unwrap_or(FlowTask::Value(C::ZERO));
                        return Some(card);
                    }
                }
                HirStmt::Forward(fid) => {
                    if let Some(f) = self.body.forwards().get(fid)
                        && f.kind == ForwardKind::Slot
                    {
                        let inner = f.inner.and_then(|s| self.body.text(s)).unwrap_or_default();
                        if inner == target_slot {
                            return Some(FlowTask::Stmt(stmt));
                        }
                    }
                }
                other if is_flow_stmt(other) => free_items.push(other),
                _ => {}
            }
        }
        if target_slot.is_empty() && (!free_items.is_empty() || !has_any) {
            return Some(FlowTask::Free(free_items));
        }
        None
    }

    fn root_slot(&self, comp_body: Block) -> Option<String> {
        let mut items = self
            .body
            .block(comp_body)?
            .iter()
            .copied()
            .filter(|s| is_flow_stmt(*s));
        let root = items.next().filter(|_| items.next().is_none())?;
        match root {
            HirStmt::Slot(sid) => Some(
                self.body
                    .slots()
                    .get(sid)?
                    .name
                    .and_then(|n| self.body.text(n))
                    .unwrap_or_default()
                    .to_owned(),
            ),
            HirStmt::Node(nid) => {
                let node = self.body.nodes().get(nid)?;
                if node_has_directive(self.body, node, BuiltinDirective::Portal) {
                    return None;
                }
                let tag = nominal_name(self.body, node.tag)?;
                let callee_sym = self
                    .scope
                    .resolve(&tag)
                    .filter(|s| s.kind == ItemKind::Component)?;
                let inner_slot = self
                    .universe
                    .component_contracts
                    .get(&callee_sym.owner)?
                    .root_slot
                    .as_deref()?;
                let body_b = node_body_block(self.body, node)?;
                for &s in structure::flattened(self.body, body_b) {
                    if let HirStmt::Forward(fid) = s
                        && let Some(f) = self.body.forwards().get(fid)
                        && f.kind == ForwardKind::Slot
                    {
                        let inner = f.inner.and_then(|n| self.body.text(n)).unwrap_or_default();
                        if inner == inner_slot
                            && !self
                                .body
                                .block(f.payload)?
                                .iter()
                                .any(|s| matches!(s, HirStmt::Expr(_)))
                        {
                            return Some(
                                f.effective_outer
                                    .and_then(|n| self.body.text(n))
                                    .unwrap_or_default()
                                    .to_owned(),
                            );
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }
}

fn collect_exclusive_roots(body: &BodyHir, block: Block, out: &mut BTreeSet<NodeId>) -> bool {
    let flow_items: Vec<HirStmt> = body
        .block(block)
        .unwrap_or_default()
        .iter()
        .copied()
        .filter(|s| is_flow_stmt(*s))
        .collect();
    let [only] = flow_items.as_slice() else {
        return false;
    };
    collect_exclusive_roots_stmt(body, *only, out)
}

fn collect_exclusive_roots_stmt(body: &BodyHir, stmt: HirStmt, out: &mut BTreeSet<NodeId>) -> bool {
    match stmt {
        HirStmt::Node(nid) => {
            out.insert(nid);
            true
        }
        HirStmt::Control(Control::Scope, inner) => collect_exclusive_roots(body, inner, out),
        HirStmt::Control(Control::If, ctrl) => {
            let stmts = body.block(ctrl).unwrap_or_default();
            let mut scopes = Vec::new();
            let mut else_block = None;
            for &s in stmts {
                match s {
                    HirStmt::Control(Control::Scope, b) => scopes.push(b),
                    HirStmt::Control(Control::Else, b) => else_block = Some(b),
                    _ => {}
                }
            }
            let (Some(&then_body), Some(eb)) = (scopes.get(1), else_block) else {
                return false;
            };
            if !collect_exclusive_roots(body, then_body, out) {
                return false;
            }
            let else_items: Vec<HirStmt> = body
                .block(eb)
                .unwrap_or_default()
                .iter()
                .copied()
                .filter(|s| matches!(s, HirStmt::Control(Control::Scope | Control::If, _)))
                .collect();
            let [else_stmt] = else_items.as_slice() else {
                return false;
            };
            collect_exclusive_roots_stmt(body, *else_stmt, out)
        }
        HirStmt::Control(Control::Match, ctrl) => {
            let mut saw_arm = false;
            for &s in body.block(ctrl).unwrap_or_default() {
                if let HirStmt::Control(Control::Arm, ab) = s {
                    saw_arm = true;
                    let arm_scopes: Vec<Block> = body
                        .block(ab)
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|item| match *item {
                            HirStmt::Control(Control::Scope, b) => Some(b),
                            _ => None,
                        })
                        .collect();
                    let [arm_body] = arm_scopes.as_slice() else {
                        return false;
                    };
                    if !collect_exclusive_roots(body, *arm_body, out) {
                        return false;
                    }
                }
            }
            saw_arm
        }
        _ => false,
    }
}

fn collect_fallback_cardinalities(
    flow: &HirFlow<'_>,
    body: &BodyHir,
    block: Block,
    slots: &mut BTreeMap<String, SlotAcc>,
) {
    let mut work = vec![body.block(block).unwrap_or_default()];
    while let Some(items) = work.pop() {
        let Some((&stmt, rest)) = items.split_first() else {
            continue;
        };
        if !rest.is_empty() {
            work.push(rest);
        }
        let start = work.len();
        match stmt {
            HirStmt::Slot(sid) => {
                if let Some(slot) = body.slots().get(sid) {
                    let sname = slot
                        .name
                        .and_then(|n| body.text(n))
                        .unwrap_or_default()
                        .to_owned();
                    let fb = body
                        .block(slot.contract)
                        .unwrap_or_default()
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Control(Control::Scope, sc) => Some(sc),
                            _ => None,
                        });
                    let card = fb.map_or(FlowCardinality::ZERO, |sc| flow.block(sc));
                    if let Some(acc) = slots.get_mut(&sname) {
                        let retained = fb.map_or(RetainedCardinality::Zero, |sc| {
                            flow.flow(FlowTask::Block(sc))
                        });
                        acc.add_fallback(card, retained);
                    }
                    if let Some(sc) = fb {
                        work.push(body.block(sc).unwrap_or_default());
                    }
                }
            }
            HirStmt::Forward(fid) => {
                if let Some(fwd) = body.forwards().get(fid)
                    && fwd.kind == ForwardKind::Slot
                {
                    let outer = fwd
                        .effective_outer
                        .and_then(|n| body.text(n))
                        .unwrap_or_default()
                        .to_owned();
                    for s in body.block(fwd.payload).unwrap_or_default() {
                        if let HirStmt::Control(Control::Scope, dblock) = *s {
                            for ds in body.block(dblock).unwrap_or_default() {
                                if let HirStmt::Control(Control::Scope, fb_b) = *ds {
                                    let card = flow.block(fb_b);
                                    if let Some(acc) = slots.get_mut(&outer) {
                                        acc.add_fallback(card, flow.flow(FlowTask::Block(fb_b)));
                                    }
                                    work.push(body.block(fb_b).unwrap_or_default());
                                }
                            }
                        }
                    }
                }
            }
            HirStmt::Node(nid) => {
                if let Some(node) = body.nodes().get(nid)
                    && let Some(nb) = node_body_block(body, node)
                {
                    work.push(body.block(nb).unwrap_or_default());
                }
            }
            HirStmt::Control(_, b) => {
                work.push(body.block(b).unwrap_or_default());
            }
            _ => {}
        }
        work[start..].reverse();
    }
}

/// Computes strongly connected components in topological (callee-first) order and validates
/// unbounded vs `@max_depth`-bounded component recursion (`E216`).
pub fn analyze_component_dag(
    graph: &BTreeMap<OwnerId, BTreeSet<OwnerId>>,
    universe: &SemaUniverse<'_>,
) -> (Vec<OwnerId>, Vec<CompilerDiagnostic>) {
    let sccs = kosaraju_sccs(graph);
    let mut diagnostics = Vec::new();
    let mut order = Vec::with_capacity(graph.len());

    // Kosaraju produces SCCs in topological order from callers -> callees when built from `graph`;
    // reverse so callees come BEFORE callers.
    for group in sccs.into_iter().rev() {
        let is_cyclic = group.len() > 1
            || group
                .first()
                .is_some_and(|first| graph.get(first).is_some_and(|deps| deps.contains(first)));
        if is_cyclic {
            let bounds: BTreeMap<OwnerId, (u8, Option<String>)> = group
                .iter()
                .filter_map(|&owner| {
                    let (_, _, body) = universe.body(owner)?;
                    let (limit, binder) = extract_max_depth(body)?;
                    (1..=8).contains(&limit).then_some((owner, (limit, binder)))
                })
                .collect();
            if bounds.len() < group.len() {
                for &owner in &group {
                    if let Some(snap) = universe.snapshot(owner.file) {
                        diagnostics.push(CompilerDiagnostic::error(
                            "E216",
                            universe.path(owner.file),
                            owner_span(snap, owner),
                            "component call graph contains a cycle",
                        ));
                    }
                }
            } else {
                let group_set: BTreeSet<OwnerId> = group.iter().copied().collect();
                for &owner in &group {
                    let mut memo = BTreeMap::new();
                    let cost = check_bounded_recursion(
                        universe,
                        owner,
                        0,
                        &group_set,
                        &bounds,
                        &mut memo,
                        &mut diagnostics,
                    );
                    if cost > MAX_RECURSION_CLONES
                        && let Some(snap) = universe.snapshot(owner.file)
                    {
                        diagnostics.push(CompilerDiagnostic::error(
                            "E216",
                            universe.path(owner.file),
                            owner_span(snap, owner),
                            format!(
                                "recursive component expansion exceeds the {MAX_RECURSION_CLONES}-template limit"
                            ),
                        ));
                    }
                }
            }
        }
        order.extend(group);
    }
    (order, diagnostics)
}

fn check_bounded_recursion(
    universe: &SemaUniverse<'_>,
    owner: OwnerId,
    depth: u8,
    group: &BTreeSet<OwnerId>,
    bounds: &BTreeMap<OwnerId, (u8, Option<String>)>,
    memo: &mut BTreeMap<(OwnerId, u8), usize>,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) -> usize {
    if let Some(&cost) = memo.get(&(owner, depth)) {
        return cost;
    }
    let Some((limit, binder)) = bounds.get(&owner) else {
        return 1;
    };
    let Some((snap, _, body)) = universe.body(owner) else {
        return 1;
    };
    let Some(scope) = universe.scope(owner.file) else {
        return 1;
    };
    let remaining = limit.saturating_sub(depth).saturating_sub(1);
    let mut surviving = Vec::new();
    if let Some(comp_body) = component_body_block(body) {
        collect_surviving_nodes(
            body,
            comp_body,
            binder.as_deref(),
            i64::from(remaining),
            &mut surviving,
        );
    }
    let mut cost = 1usize;
    for nid in surviving {
        let Some(node) = body.nodes().get(nid) else {
            continue;
        };
        let Some(tag) = nominal_name(body, node.tag) else {
            continue;
        };
        let Some(callee) = scope
            .resolve(&tag)
            .filter(|s| s.kind == ItemKind::Component)
            .map(|s| s.owner)
        else {
            continue;
        };
        if !group.contains(&callee) {
            continue;
        }
        let callee_limit = bounds.get(&callee).map_or(0, |(l, _)| *l);
        if remaining == 0 || depth + 1 >= callee_limit {
            diagnostics.push(CompilerDiagnostic::error(
                "E216",
                universe.path(owner.file),
                checked_span(snap, owner, nid),
                format!(
                    "recursive component call survives @max_depth specialization at depth #{depth}; guard it with the remaining depth"
                ),
            ));
            continue;
        }
        let sub = check_bounded_recursion(
            universe,
            callee,
            depth + 1,
            group,
            bounds,
            memo,
            diagnostics,
        );
        cost = (cost + sub).min(MAX_RECURSION_CLONES + 1);
    }
    memo.insert((owner, depth), cost);
    cost
}

fn collect_surviving_nodes(
    body: &BodyHir,
    block: Block,
    binder: Option<&str>,
    remaining: i64,
    out: &mut Vec<NodeId>,
) {
    let mut work = vec![(body.block(block).unwrap_or_default(), binder)];
    while let Some((items, mut binder)) = work.pop() {
        let Some((&stmt, rest)) = items.split_first() else {
            continue;
        };
        let start = work.len();
        match stmt {
            HirStmt::Node(nid) => {
                out.push(nid);
                if let Some(node) = body.nodes().get(nid)
                    && let Some(nb) = node_body_block(body, node)
                {
                    work.push((body.block(nb).unwrap_or_default(),binder));
                }
            }
            HirStmt::Control(Control::If, ib) => {
                let stmts = body.block(ib).unwrap_or_default();
                let scopes: Vec<Block> = stmts
                    .iter()
                    .filter_map(|s| match *s {
                        HirStmt::Control(Control::Scope, sc) => Some(sc),
                        _ => None,
                    })
                    .collect();
                let cond_val = scopes.first().and_then(|&cb| {
                    body.block(cb)
                        .unwrap_or_default()
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Expr(e) => eval_depth_cond(body, e, binder, remaining),
                            _ => None,
                        })
                });
                if cond_val != Some(false)
                    && let Some(&then_b) = scopes.get(1)
                {
                    work.push((body.block(then_b).unwrap_or_default(),binder));
                }
                if cond_val != Some(true)
                    && let Some(HirStmt::Control(Control::Else, eb)) = stmts
                        .iter()
                        .find(|s| matches!(s, HirStmt::Control(Control::Else, _)))
                {
                    work.push((body.block(*eb).unwrap_or_default(),binder));
                }
            }
            HirStmt::Declare(_, b) if binder.is_some() && body.block(b).unwrap_or_default().iter().any(|s|match *s {
                HirStmt::Binder(n)=>body.text(n)==binder,
                HirStmt::Pattern(p)=>matches!(body.patterns().get(p),Some(crate::hir::HirPattern::Bind(n)) if body.text(*n)==binder),
                _=>false,
            }) => binder=None,
            HirStmt::Control(_, b) => {
                work.push((body.block(b).unwrap_or_default(),binder));
            }
            _ => {}
        }
        if !rest.is_empty() {
            work.push((rest, binder));
        }
        work[start..].reverse();
    }
}

fn eval_depth_cond(
    body: &BodyHir,
    expr_id: ExprId,
    binder: Option<&str>,
    remaining: i64,
) -> Option<bool> {
    use crate::hir::{BinaryOp as Op, Literal, UnaryOp};
    #[derive(Clone, Copy, PartialEq)]
    enum Scalar {
        Bool(bool),
        Int(i64),
    }
    use Scalar::*;
    let result = crate::hir::worklist::fold_ops(
        body,
        expr_id,
        |expr| match expr {
            HirExpr::Ident(k) if binder == body.text(k) => Some(Int(remaining)),
            HirExpr::Literal(Literal::Bool(b)) => Some(Bool(b)),
            HirExpr::Literal(Literal::Int(k)) => {
                Some(Int(body.text(k)?.replace('_', "").parse().ok()?))
            }
            _ => None,
        },
        |op, v| match (op, v) {
            (UnaryOp::Not, Bool(v)) => Some(Bool(!v)),
            _ => None,
        },
        |op, l| {
            matches!(
                (op, l),
                (_, None) | (Op::And, Some(Bool(false))) | (Op::Or, Some(Bool(true)))
            )
        },
        |op, l, r| match (op, l?, r?) {
            (Op::And, Bool(a), Bool(b)) => Some(Bool(a && b)),
            (Op::Or, Bool(a), Bool(b)) => Some(Bool(a || b)),
            (Op::Equal, a, b) => Some(Bool(a == b)),
            (Op::NotEqual, a, b) => Some(Bool(a != b)),
            (Op::Less, Int(a), Int(b)) => Some(Bool(a < b)),
            (Op::LessEqual, Int(a), Int(b)) => Some(Bool(a <= b)),
            (Op::Greater, Int(a), Int(b)) => Some(Bool(a > b)),
            (Op::GreaterEqual, Int(a), Int(b)) => Some(Bool(a >= b)),
            _ => None,
        },
    )?;
    if let Bool(v) = result { Some(v) } else { None }
}

pub(crate) fn kosaraju_sccs(graph: &BTreeMap<OwnerId, BTreeSet<OwnerId>>) -> Vec<Vec<OwnerId>> {
    let mut rev: BTreeMap<OwnerId, Vec<OwnerId>> = BTreeMap::new();
    for (&u, edges) in graph {
        rev.entry(u).or_default();
        for &v in edges {
            if graph.contains_key(&v) {
                rev.entry(v).or_default().push(u);
            }
        }
    }
    let mut visited = BTreeSet::new();
    let mut order = Vec::with_capacity(graph.len());
    for &root in graph.keys() {
        if visited.contains(&root) {
            continue;
        }
        let mut stack = vec![(root, false)];
        while let Some((u, exit)) = stack.pop() {
            if exit {
                order.push(u);
            } else if visited.insert(u) {
                stack.push((u, true));
                if let Some(edges) = graph.get(&u) {
                    for &v in edges {
                        if graph.contains_key(&v) && !visited.contains(&v) {
                            stack.push((v, false));
                        }
                    }
                }
            }
        }
    }
    visited.clear();
    let mut sccs = Vec::new();
    for root in order.into_iter().rev() {
        if visited.contains(&root) {
            continue;
        }
        let mut group = Vec::new();
        let mut stack = vec![root];
        while let Some(u) = stack.pop() {
            if visited.insert(u) {
                group.push(u);
                if let Some(parents) = rev.get(&u) {
                    for &p in parents {
                        if !visited.contains(&p) {
                            stack.push(p);
                        }
                    }
                }
            }
        }
        group.sort();
        sccs.push(group);
    }
    sccs
}

pub(crate) fn builtin_wire(path: &str) -> Option<WireRole> {
    let (controller, role) = path.strip_prefix("headless::")?.split_once("::")?;
    WireRole::lookup(controller, role)
}

pub(crate) fn explicit_wire(b: &BodyHir, node: &HirNode) -> Option<String> {
    structure::node_items(b, node).find_map(|s| {
        let HirStmt::Attach(id) = s else { return None };
        let a = b.attachments().get(id)?;
        if a.kind != AttachmentKind::Directive(BuiltinDirective::Wire) {
            return None;
        }
        let &[HirArg::Value(e)] = a.args.get(b.args())? else {
            return None;
        };
        body_path_string(b, e)
    })
}

fn slot_wires(
    r: &mut HirResolver<'_>,
    owner: OwnerId,
    b: &BodyHir,
    slots: &BTreeMap<String, SlotAcc>,
) -> BTreeMap<NodeId, String> {
    let scope = |block| {
        b.block(block)?.iter().find_map(|s| match *s {
            HirStmt::Control(Control::Scope, x) => Some(x),
            _ => None,
        })
    };
    let mut roots = BTreeMap::new();
    let mut sites = Vec::new();
    for acc in slots.values() {
        if let Some(path) = &acc.wire
            && builtin_wire(path).is_none()
            && r.universe.protocol_role(owner.file, path).is_none()
        {
            r.error_owner(owner, "E205", format!("unknown slot wire {path}"));
        }
    }
    for slot in b.slots().values() {
        let name = slot.name.and_then(|n| b.text(n)).unwrap_or_default();
        if let Some(path) = slots.get(name).and_then(|a| a.wire.as_deref())
            && let Some(block) = scope(slot.contract)
        {
            sites.push((block, path.to_owned()));
        }
    }
    for (id, node) in b.nodes().iter() {
        let Some(block) = node_body_block(b, node) else {
            continue;
        };
        let Some(target) = nominal_name(b, node.tag)
            .and_then(|tag| r.universe.resolve(owner.file, &tag))
            .and_then(|sym| r.universe.component_contract(sym.owner))
        else {
            continue;
        };
        let mut default_fill = false;
        for &stmt in structure::flattened(b, block) {
            let (name, payload, content) = match stmt {
                HirStmt::Control(Control::Fill(_), args) => (
                    b.block(args).unwrap_or_default().iter().find_map(|s| {
                        if let HirStmt::Label(n) = *s {
                            b.text(n)
                        } else {
                            None
                        }
                    }),
                    args,
                    scope(args),
                ),
                HirStmt::Forward(fid)
                    if let Some(f) = b.forwards().get(fid)
                        && f.kind == ForwardKind::Slot =>
                {
                    (
                        f.inner.and_then(|n| b.text(n)),
                        f.payload,
                        scope(f.payload).and_then(scope),
                    )
                }
                _ => continue,
            };
            default_fill |= name.is_none();
            let Some(slot) = target.slots.get(name.unwrap_or_default()) else {
                continue;
            };
            if slot.required
                && b.block(payload)
                    .unwrap_or_default()
                    .iter()
                    .any(|s| matches!(s, HirStmt::Expr(_)))
            {
                r.error_at(
                    owner,
                    id,
                    "E410",
                    "a guarded fill needs a fallback for a required slot",
                );
            }
            let effective = if let HirStmt::Forward(fid) = stmt
                && let Some(f) = b.forwards().get(fid)
            {
                let outer = f
                    .effective_outer
                    .and_then(|n| b.text(n))
                    .unwrap_or_default();
                slots
                    .get(outer)
                    .and_then(|s| s.wire.as_ref())
                    .or(slot.wire.as_ref())
            } else {
                slot.wire.as_ref()
            };
            if let (Some(content), Some(path)) = (content, effective) {
                sites.push((content, path.clone()));
            }
        }
        if !default_fill
            && let Some(path) = target.slots.get("").and_then(|s| s.wire.as_ref())
            && b.block(block)
                .unwrap_or_default()
                .iter()
                .any(|s| is_flow_stmt(*s))
        {
            sites.push((block, path.clone()));
        }
    }
    for (block, path) in sites {
        let mut nodes = BTreeSet::new();
        if !collect_exclusive_roots(b, block, &mut nodes) {
            r.error_owner(
                owner,
                "E410",
                "a wired slot requires exactly one concrete flow root on every path",
            );
            continue;
        }
        for id in nodes {
            let Some(node) = b.nodes().get(id) else {
                continue;
            };
            if let Some(existing) = explicit_wire(b, node) {
                if existing != path {
                    r.error_at(
                        owner,
                        id,
                        "E205",
                        format!("slot requires {path}, conflicting @wire({existing})"),
                    );
                }
            } else {
                roots.insert(id, path.clone());
            }
        }
    }
    roots
}
