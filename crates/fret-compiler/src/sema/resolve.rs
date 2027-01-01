//! HIR-only module scope resolution, item signature tables, tokens/themes, and constant folding.

mod constants;
mod items;
mod scope;
mod skins;
mod tokens;
mod type_resolution;
mod values;

pub use scope::build_module_scope;
pub(super) use skins::attachment_caps;
pub(crate) use skins::{collect_style_block_caps, expanded_skin_caps, spread_owner};
pub(crate) use tokens::collect_token_fields;
pub(super) use values::match_const_pattern;
pub(crate) use values::pattern_literal;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use crate::{
    CompilerDiagnostic, ParameterDirection,
    hir::{
        BodyHir, Declaration, ExprId, Handle, HirArg, HirExpr, HirParam, HirPattern, HirStmt,
        HirType, ItemId, ItemKind, ItemTree, Literal, ModuleSnapshot, OwnerId, Visibility,
    },
    query::{FileId, PackageId},
    sema::{
        body_path_string, decode_literal_string, owner_span, token_key_segment,
        types::{ConstValue, NominalKind, PrimitiveType, TypeArena, TypeId, TypeKind, TypeSubst},
        unwrap_group,
    },
};

/// A resolved declaration target across files and packages.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct ResolvedSymbol {
    /// Stable owning declaration identity.
    pub owner: OwnerId,
    /// Declaration kind.
    pub kind: ItemKind,
    /// Owning package identity.
    pub package: PackageId,
    /// Original authored declaration name.
    pub name: String,
    /// Optional member name when referencing a `bus` member (`Bus::member`).
    pub bus_member: Option<String>,
}

/// A resolved module namespace produced by `import "path" as ns`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ResolvedNamespace {
    /// Target file imported by this namespace alias.
    pub file: FileId,
    /// Owning package of the imported file.
    pub package: PackageId,
    /// Visible bindings inside this namespace.
    pub members: BTreeMap<String, ResolvedBinding>,
}

/// One name binding in a module or namespace scope.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResolvedBinding {
    /// A declaration symbol.
    Symbol(ResolvedSymbol),
    /// A nested namespace alias.
    Namespace(Arc<ResolvedNamespace>),
}

/// Complete resolved scope for one module (local, package-visible, and public surfaces).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ModuleScope {
    /// Owning file identity.
    pub file: FileId,
    /// Owning package identity.
    pub package: PackageId,
    /// All names visible inside this module (locals + imports).
    pub local: BTreeMap<String, ResolvedBinding>,
    /// Names visible to sibling modules in the same package (`export` + `export(package)`).
    pub package_surface: BTreeMap<String, ResolvedBinding>,
    /// Names visible to external packages (`export`).
    pub public_surface: BTreeMap<String, ResolvedBinding>,
    /// Bus members keyed by `(bus_owner, member_name)`.
    pub bus_members: BTreeMap<(OwnerId, String), BusMemberKind>,
    /// Resolved direct import map (`import_path => target FileId`).
    pub direct_imports: BTreeMap<String, FileId>,
    /// Diagnostics emitted while resolving imports and duplicate bindings.
    pub diagnostics: Vec<CompilerDiagnostic>,
}

/// Whether a member declared inside a `bus` block is an `extern` or an `action`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BusMemberKind {
    /// Host `extern` slot.
    Extern,
    /// Host `action`.
    Action,
}

/// Summary of one struct field declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StructFieldSummary {
    /// Field name.
    pub name: String,
    /// Human-readable resolved type label.
    pub ty_label: String,
    /// Whether the field declares a default initializer.
    pub has_default: bool,
    /// Whether the field preserves `NonPercentLength`.
    pub non_percent: bool,
}

/// Resolved summary of a `struct` declaration.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StructSummary {
    /// Owning declaration identity.
    pub owner: Option<OwnerId>,
    /// Struct name.
    pub name: String,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Generic type parameter names in declaration order.
    pub type_parameters: Vec<String>,
    /// Fields in declaration order.
    pub fields: Vec<StructFieldSummary>,
}

/// Resolved summary of an `enum` declaration.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EnumSummary {
    /// Owning declaration identity.
    pub owner: Option<OwnerId>,
    /// Enum name.
    pub name: String,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Generic type parameter names in declaration order.
    pub type_parameters: Vec<String>,
    /// Variants in declaration order `(name, optional payload type label)`.
    pub variants: Vec<(String, Option<String>)>,
}

/// Resolved summary of a `type` alias declaration.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TypeAliasSummary {
    /// Owning declaration identity.
    pub owner: Option<OwnerId>,
    /// Alias name.
    pub name: String,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Generic type parameter names.
    pub type_parameters: Vec<String>,
    /// Resolved aliased type label.
    pub target_label: String,
    /// Whether the alias resolves to `NonPercentLength`.
    pub non_percent: bool,
}

/// Resolved summary of a `const` declaration.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConstSummary {
    pub(crate) ty: TypeId,
    /// Owning declaration identity.
    pub owner: Option<OwnerId>,
    /// Constant name.
    pub name: String,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Resolved type label.
    pub ty_label: String,
    /// Folded compile-time value, when statically reducible.
    pub value: Option<ConstValue>,
}

/// Summary of a pure function parameter.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FnParamSummary {
    /// Parameter name.
    pub name: String,
    /// Resolved type label.
    pub ty_label: String,
    /// Direction (`In`).
    pub direction: ParameterDirection,
    /// Whether a default expression is provided.
    pub has_default: bool,
}

/// Resolved summary of a `fn` declaration.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FnSummary {
    /// Owning declaration identity.
    pub owner: Option<OwnerId>,
    /// Function name.
    pub name: String,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Generic type parameter names.
    pub type_parameters: Vec<String>,
    /// Parameters in declaration order.
    pub parameters: Vec<FnParamSummary>,
    /// Resolved return type label.
    pub return_type_label: String,
}

/// One resolved slot inside a `tokens` schema.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct TokenSlotSummary {
    pub(crate) ty: TypeId,
    /// Dot-prefixed token path (e.g. `.surface.base`).
    pub path: String,
    /// Resolved type label.
    pub ty_label: String,
    /// Folded default value.
    pub value: Option<ConstValue>,
}

/// Resolved summary of a `tokens` declaration.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct TokenSchemaSummary {
    /// Owning declaration identity.
    pub owner: Option<OwnerId>,
    /// Schema name.
    pub name: String,
    /// Optional alias (`tokens Foo as foo`).
    pub alias: Option<String>,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Flattened token slots keyed by dot path.
    pub slots: BTreeMap<String, TokenSlotSummary>,
}

/// Resolved summary of a `theme` declaration.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ThemeSummary {
    /// Owning declaration identity.
    pub owner: Option<OwnerId>,
    /// Theme name.
    pub name: String,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Target token schema owner.
    pub schema_owner: Option<OwnerId>,
    /// Target token schema name.
    pub schema_name: String,
    /// Optional base theme owner (`extends`).
    pub base_theme: Option<OwnerId>,
    /// Whether marked `@high_contrast`.
    pub is_high_contrast: bool,
    /// Resolved token values (including inherited overrides and alias resolution).
    pub values: BTreeMap<String, ConstValue>,
    /// Slots transitively affected by overrides, even when reset to their defaults.
    pub affected: BTreeSet<String>,
    /// Slots explicitly overridden in this theme or its `extends` chain.
    pub explicit_overrides: BTreeSet<String>,
}

/// Resolved summary of a `skin` declaration (parameters + style capability profile).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SkinSummary {
    /// Owning declaration identity.
    pub owner: Option<OwnerId>,
    /// Skin name.
    pub name: String,
    /// Visibility.
    pub visibility: Option<Visibility>,
    /// Parameters in declaration order.
    pub parameters: Vec<FnParamSummary>,
    /// Capability mask used on the skin root.
    pub root_caps: u16,
    /// Capability masks used on named parts inside the skin.
    pub part_caps: BTreeMap<String, u16>,
    /// Referenced spread skins.
    pub spreads: Vec<OwnerId>,
}

/// Resolved summary of a `bus` member (`extern` or `action`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BusMemberSummary {
    /// Member name.
    pub name: String,
    /// Kind (`Extern` or `Action`).
    pub is_action: bool,
    /// Resolved host wire key.
    pub host_key: String,
    /// Resolved type or payload label.
    pub ty_label: Option<String>,
    /// True if `readonly` (`extern` only).
    pub readonly: bool,
}

impl BusMemberSummary {
    // Top-level actions and externs have independent namespaces. A bus member
    // reserves its qualified host key across both namespaces.
    pub(super) fn reserve_wire<'a>(
        &'a self,
        owner: OwnerId,
        wires: &mut BTreeSet<(bool, &'a str)>,
    ) -> bool {
        let fresh = wires.insert((self.is_action, &self.host_key));
        if owner.local.kind == ItemKind::Bus {
            return wires.insert((!self.is_action, &self.host_key)) && fresh;
        }
        fresh
    }
}

/// Contract-level non-component item summaries for one module.
///
/// Deliberately excludes private component body layout styles so edits to private
/// component interiors preserve equality and trigger early cutoff for downstream consumers.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ModuleItemTable {
    pub(crate) types: TypeArena,
    /// Owning file identity.
    pub file: FileId,
    /// Owning package identity.
    pub package: PackageId,
    /// Struct declarations keyed by `OwnerId`.
    pub structs: BTreeMap<OwnerId, StructSummary>,
    /// Enum declarations keyed by `OwnerId`.
    pub enums: BTreeMap<OwnerId, EnumSummary>,
    /// Type alias declarations keyed by `OwnerId`.
    pub type_aliases: BTreeMap<OwnerId, TypeAliasSummary>,
    /// Const declarations keyed by `OwnerId`.
    pub consts: BTreeMap<OwnerId, ConstSummary>,
    /// Pure function signatures keyed by `OwnerId`.
    pub functions: BTreeMap<OwnerId, FnSummary>,
    /// Body fingerprints of exported (`export` / `export(package)`) functions for const-folding invalidation.
    pub exported_fn_digests: BTreeMap<OwnerId, u64>,
    /// Context declarations keyed by `OwnerId` `(name, ty_label, has_default)`.
    pub contexts: BTreeMap<OwnerId, (String, String, bool)>,
    /// Token schemas keyed by `OwnerId`.
    pub tokens: BTreeMap<OwnerId, TokenSchemaSummary>,
    /// Theme declarations keyed by `OwnerId`.
    pub themes: BTreeMap<OwnerId, ThemeSummary>,
    /// Skin summaries keyed by `OwnerId`.
    pub skins: BTreeMap<OwnerId, SkinSummary>,
    /// Type and initializer fingerprint for module values.
    pub values: BTreeMap<OwnerId, (String, u64)>,
    /// Capability mask and body fingerprint for motion attachments.
    pub keyframe_caps: BTreeMap<OwnerId, (u16, u64)>,
    /// Keyframe declaration names keyed by `OwnerId`.
    pub keyframes: BTreeMap<OwnerId, String>,
    /// Keymap declaration names keyed by `OwnerId`.
    pub keymaps: BTreeMap<OwnerId, String>,
    /// Mod override targets keyed by `OwnerId`.
    pub mod_overrides: BTreeMap<OwnerId, String>,
    /// Bus members keyed by `(OwnerId, member_name)`.
    pub bus_members: BTreeMap<(OwnerId, String), BusMemberSummary>,
    /// Top-level externs keyed by `OwnerId`.
    pub externs: BTreeMap<OwnerId, BusMemberSummary>,
    /// Top-level actions keyed by `OwnerId`.
    pub actions: BTreeMap<OwnerId, BusMemberSummary>,
    /// Semantic diagnostics emitted during item signature, token, theme, and const resolution.
    pub diagnostics: Vec<CompilerDiagnostic>,
}

/// Full semantic check output for one module (item table + typed bodies + diagnostics).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ModuleSemantics {
    /// Owning file identity.
    pub file: FileId,
    /// Owning package identity.
    pub package: PackageId,
    /// Resolved item table for this module.
    pub items: Arc<ModuleItemTable>,
    /// Typed bodies keyed by `OwnerId` (components, functions, skins, etc.).
    pub bodies: BTreeMap<OwnerId, Arc<crate::sema::expr::TypedBody>>,
    /// All semantic diagnostics for this module in canonical order.
    pub diagnostics: Vec<CompilerDiagnostic>,
}

/// Read-only view over pre-fetched module snapshots and scopes for HIR resolution.
#[derive(Debug)]
pub struct SemaUniverse<'a> {
    pub(crate) catalogs: Option<&'a crate::query::LoadedCatalogs>,
    pub(crate) function_reads: std::cell::RefCell<BTreeSet<OwnerId>>,
    /// Module snapshots indexed by `FileId`.
    pub(crate) snapshots: &'a BTreeMap<FileId, ModuleSnapshot>,
    /// Module scopes indexed by `FileId`.
    pub(crate) scopes: &'a BTreeMap<FileId, Arc<ModuleScope>>,
    /// Normalized file paths indexed by `FileId` for diagnostics.
    pub(crate) paths: &'a BTreeMap<FileId, String>,
    /// Pre-computed component contracts indexed by `OwnerId`.
    pub(crate) component_contracts:
        &'a BTreeMap<OwnerId, Arc<crate::sema::component::ComponentContract>>,
    /// Pre-computed skin summaries indexed by `OwnerId`.
    pub(crate) skins: &'a BTreeMap<OwnerId, SkinSummary>,
}

impl<'a> SemaUniverse<'a> {
    pub(crate) fn protocol(
        &self,
        file: FileId,
        path: &str,
    ) -> Option<&'a fret_loader::ControllerProtocol> {
        self.catalogs?
            .get(self.scopes.get(&file)?.package)?
            .0
            .protocol(path)
    }
    pub(crate) fn protocol_role(
        &self,
        file: FileId,
        path: &str,
    ) -> Option<(&'a fret_loader::ControllerProtocol, usize)> {
        let (controller, name) = path.rsplit_once("::")?;
        let p = self.protocol(file, controller)?;
        Some((p, p.role_index(name)?))
    }
    pub(crate) fn control(&self, file: FileId, tag: &str) -> Option<&'a crate::catalog::Control> {
        let (catalogs, index) = self.catalogs?.get(self.scopes.get(&file)?.package)?;
        catalogs.get(catalogs.resolve_tag(index, tag)?)
    }
    /// Returns the diagnostic path label for `file`.
    pub fn path(&self, file: FileId) -> &str {
        self.paths.get(&file).map_or("", String::as_str)
    }

    /// Returns the snapshot for `file`.
    pub fn snapshot(&self, file: FileId) -> Option<&'a ModuleSnapshot> {
        self.snapshots.get(&file)
    }

    /// Returns the scope for `file`.
    pub fn scope(&self, file: FileId) -> Option<&'a ModuleScope> {
        self.scopes.get(&file).map(Arc::as_ref)
    }

    /// Resolves `owner` to its current `(snapshot, item_id, body)` tuple.
    pub fn body(&self, owner: OwnerId) -> Option<(&'a ModuleSnapshot, ItemId, &'a BodyHir)> {
        if owner.local.kind == ItemKind::Fn {
            self.function_reads.borrow_mut().insert(owner);
        }
        let snap = self.snapshots.get(&owner.file)?;
        let item_id = snap.item_id(owner.local)?;
        let body = snap.hir().body(item_id)?;
        Some((snap, item_id, body))
    }

    /// Resolves `name` in `file`'s scope.
    pub fn resolve(&self, file: FileId, name: &str) -> Option<ResolvedSymbol> {
        self.scope(file)?.resolve(name)
    }

    /// Only callable declarations take precedence over scalar Prelude calls.
    pub(crate) fn math_intrinsic(
        &self,
        file: FileId,
        name: &str,
    ) -> Option<fret_loader::MathIntrinsic> {
        let math = fret_loader::MathIntrinsic::by_name(name)?;
        if self
            .resolve(file, name)
            .is_some_and(|symbol| matches!(symbol.kind, ItemKind::Fn | ItemKind::Skin))
        {
            return None;
        }
        Some(math)
    }

    /// Returns the pre-computed component contract for `owner`, if present.
    pub fn component_contract(
        &self,
        owner: OwnerId,
    ) -> Option<&'a crate::sema::component::ComponentContract> {
        self.component_contracts.get(&owner).map(Arc::as_ref)
    }
}

type TokenOverlay = (OwnerId, BTreeMap<String, (OwnerId, ExprId)>);

/// Stateful HIR type, token, and constant evaluator scoped to a [`SemaUniverse`].
#[derive(Debug)]
pub struct HirResolver<'a> {
    /// Read-only universe of snapshots and scopes.
    pub universe: &'a SemaUniverse<'a>,
    /// Interned semantic type arena.
    pub types: TypeArena,
    /// Diagnostics accumulated during resolution.
    pub diagnostics: Vec<CompilerDiagnostic>,
    active_nominals: BTreeSet<OwnerId>,
    active_aliases: BTreeSet<OwnerId>,
    active_consts: BTreeSet<OwnerId>,
    reject_token_defaults: bool,
    active_tokens: BTreeSet<(OwnerId, String)>,
    const_cache: BTreeMap<OwnerId, Option<ConstValue>>,
    token_cache: BTreeMap<(OwnerId, String), Option<ConstValue>>,
    // Types belong to source expressions, while folded values depend on the active theme.
    slot_checks: BTreeMap<(OwnerId, ExprId), bool>,
    token_overlay: Option<TokenOverlay>,
    overlay_read: bool,
    pub(super) specialized: Option<&'a ThemeSummary>,
    active_functions: BTreeSet<OwnerId>,
}

impl<'a> HirResolver<'a> {
    /// Creates a new resolver over `universe`.
    pub fn new(universe: &'a SemaUniverse<'a>) -> Self {
        Self {
            universe,
            types: TypeArena::new(),
            diagnostics: Vec::new(),
            active_nominals: BTreeSet::new(),
            active_aliases: BTreeSet::new(),
            active_consts: BTreeSet::new(),
            reject_token_defaults: false,
            active_tokens: BTreeSet::new(),
            const_cache: BTreeMap::new(),
            token_cache: BTreeMap::new(),
            slot_checks: BTreeMap::new(),
            token_overlay: None,
            overlay_read: false,
            specialized: None,
            active_functions: BTreeSet::new(),
        }
    }

    /// Records an error diagnostic at a checked span inside `owner`.
    pub fn error_at<T: crate::hir::BodyRecord + crate::hir::Mapped>(
        &mut self,
        owner: OwnerId,
        handle: Handle<T>,
        code: &str,
        message: impl Into<String>,
    ) {
        self.error_at_with_help(owner, handle, code, message, None);
    }

    pub(super) fn error_at_with_help<T: crate::hir::BodyRecord + crate::hir::Mapped>(
        &mut self,
        owner: OwnerId,
        handle: Handle<T>,
        code: &str,
        message: impl Into<String>,
        help: Option<&str>,
    ) {
        let span = self
            .universe
            .snapshot(owner.file)
            .and_then(|snap| crate::sema::checked_span(snap, owner, handle));
        let mut diagnostic =
            CompilerDiagnostic::error(code, self.universe.path(owner.file), span, message);
        diagnostic.suggestion = help.map(str::to_owned);
        self.diagnostics.push(diagnostic);
    }

    /// Records an error diagnostic at the declaration span of `owner`.
    pub fn error_owner(&mut self, owner: OwnerId, code: &str, message: impl Into<String>) {
        let span = self
            .universe
            .snapshot(owner.file)
            .and_then(|snap| owner_span(snap, owner));
        self.diagnostics.push(CompilerDiagnostic::error(
            code,
            self.universe.path(owner.file),
            span,
            message,
        ));
    }
}

pub(crate) fn first_binder_in_block(body: &BodyHir, block: crate::hir::Block) -> Option<String> {
    body.block(block)?.iter().find_map(|s| match *s {
        HirStmt::Binder(sym) | HirStmt::Label(sym) => body.text(sym).map(str::to_owned),
        _ => None,
    })
}

fn type_handle(stmt: &HirStmt) -> Option<Handle<HirType>> {
    if let HirStmt::Type(t) = *stmt {
        Some(t)
    } else {
        None
    }
}

/// Extracts generic type parameter names from a declaration body (`struct`, `enum`, `type`, `fn`, `component`).
pub(crate) fn extract_type_params(body: &BodyHir) -> Vec<String> {
    let mut out = Vec::new();
    for stmt in body.block(body.root().fields).unwrap_or_default() {
        if let HirStmt::Declare(Declaration::Parameter, block) = *stmt {
            for item in body.block(block).unwrap_or_default() {
                if let HirStmt::Generic(sym) = *item
                    && let Some(text) = body.text(sym)
                {
                    out.push(text.to_owned());
                }
            }
        }
    }
    out
}

/// Extracts function or component `HirParam` entries from a declaration body.
pub(crate) fn extract_fn_params(body: &BodyHir) -> Vec<HirParam> {
    let mut out = Vec::new();
    for stmt in body.block(body.root().fields).unwrap_or_default() {
        match *stmt {
            HirStmt::Declare(Declaration::Parameter, block) => {
                for item in body.block(block).unwrap_or_default() {
                    if let HirStmt::Param(pid) = *item
                        && let Some(p) = body.params().get(pid)
                    {
                        out.push(*p);
                    }
                }
            }
            HirStmt::Param(pid) => {
                if let Some(p) = body.params().get(pid) {
                    out.push(*p);
                }
            }
            _ => {}
        }
    }
    out
}

/// Extracts `(param_handle, HirParam)` entries from a declaration body.
pub(crate) fn extract_param_handles(body: &BodyHir) -> Vec<(Handle<HirParam>, HirParam)> {
    let mut out = Vec::new();
    for stmt in body.block(body.root().fields).unwrap_or_default() {
        match *stmt {
            HirStmt::Declare(Declaration::Parameter, block) => {
                for item in body.block(block).unwrap_or_default() {
                    if let HirStmt::Param(pid) = *item
                        && let Some(p) = body.params().get(pid)
                    {
                        out.push((pid, *p));
                    }
                }
            }
            HirStmt::Param(pid) => {
                if let Some(p) = body.params().get(pid) {
                    out.push((pid, *p));
                }
            }
            _ => {}
        }
    }
    out
}

/// Builds a symbolic generic parameter substitution map for signature reflection.
pub(crate) fn schema_subst(types: &mut TypeArena, owner: OwnerId, params: &[String]) -> TypeSubst {
    let mut subst = TypeSubst::new();
    for (i, name) in params.iter().enumerate() {
        let ty = types.type_param(owner, i as u16, name.clone());
        subst.insert(name.clone(), ty);
    }
    subst
}

/// Helper to check whether a component parameter is a `...root: Props<...>` parameter.
pub(crate) fn is_root_props_param(param: &HirParam) -> bool {
    param.caps.is_some()
}

/// Resolves a `HirExpr` default expression's public default digest from `BodyHir::exact()`.
pub(crate) fn public_default_fingerprint(
    body: &BodyHir,
    expr_id: ExprId,
    folded: Option<&ConstValue>,
) -> Option<String> {
    let exact = body.exact().iter().find_map(|d| match d {
        crate::hir::ExactDigest::PublicDefault(id, bytes) if *id == expr_id => Some(*bytes),
        _ => None,
    })?;
    let mut hex = String::with_capacity(48);
    for b in exact.iter().take(8) {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02x}");
    }
    if let Some(val) = folded {
        use std::fmt::Write;
        let _ = write!(hex, ":{:016x}", val.digest());
    } else {
        hex.push_str("-expression-only");
    }
    Some(hex)
}

impl ModuleItemTable {
    // Owner IDs are stable hashes. A duplicate wire must point at the later declaration.
    pub(super) fn host_members(
        &self,
        snapshot: &ModuleSnapshot,
    ) -> Vec<(OwnerId, &BusMemberSummary)> {
        let mut members: Vec<_> = self
            .externs
            .iter()
            .chain(&self.actions)
            .chain(self.bus_members.iter().map(|((o, _), m)| (o, m)))
            .map(|(&owner, m)| (owner, m))
            .collect();
        members.sort_by_key(|&(owner, _)| super::owner_span(snapshot, owner));
        members
    }
}
