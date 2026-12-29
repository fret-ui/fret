//! HIR-only module scope resolution, item signature tables, tokens/themes, and constant folding.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use super::lut::Predicate;
use crate::model::Taint;
use crate::{
    CompilerDiagnostic, ParameterDirection,
    hir::{
        BodyHir, Control, Declaration, ExprId, Handle, HirArg, HirAttr, HirExpr, HirParam,
        HirPattern, HirStmt, HirType, ImportSelection, ItemId, ItemKind, ItemTree, Literal,
        ModuleSnapshot, OwnerId, UnaryOp, Visibility,
    },
    query::{FileId, PackageId},
    sema::{
        body_path_string, decode_literal_string, nominal_name, owner_span, parse_color_literal,
        property_caps_hir, split_numeric, token_key_segment,
        types::{
            ConstValue, LENGTH_UNIT_PERCENT, NominalKind, NominalOrigin, PrimitiveType,
            SIZE_UNIT_FR, TypeArena, TypeError, TypeId, TypeKind, TypeSubst,
        },
        unwrap_group,
    },
};
use fret_loader::{
    LEN_TAG_DP, LEN_TAG_PX, LEN_TAG_REM, LEN_TAG_VH, LEN_TAG_VMAX, LEN_TAG_VMIN, LEN_TAG_VW,
};
use std::rc::Rc;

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

impl ModuleScope {
    /// Resolves a local or `::`-qualified symbol name from this module's lexical scope.
    ///
    /// Mirrors `LinkedProgram::resolve`, including single-token-schema namespace sugar
    /// (e.g. `$hud.panel` when namespace `hud` exposes exactly one `tokens` schema).
    pub fn resolve(&self, name: &str) -> Option<ResolvedSymbol> {
        self.resolve_in(&self.local, name, true)
    }

    /// Resolves a local or `::`-qualified binding (symbol or namespace).
    pub fn resolve_binding<'a>(&'a self, name: &str) -> Option<&'a ResolvedBinding> {
        let mut segments = name.split("::");
        let first = segments.next()?;
        let mut current = self.local.get(first)?;
        for seg in segments {
            let ResolvedBinding::Namespace(ns) = current else {
                return None;
            };
            current = ns.members.get(seg)?;
        }
        Some(current)
    }

    /// Resolves a public binding through this module's exported surface.
    pub fn resolve_public(&self, name: &str) -> Option<ResolvedSymbol> {
        self.resolve_in(&self.public_surface, name, false)
    }

    fn resolve_in(
        &self,
        root: &BTreeMap<String, ResolvedBinding>,
        name: &str,
        allow_token_ns_sugar: bool,
    ) -> Option<ResolvedSymbol> {
        let mut segments = name.split("::").peekable();
        let first = segments.next()?;
        let mut current = root.get(first)?;
        while let Some(seg) = segments.next() {
            match current {
                ResolvedBinding::Namespace(ns) => {
                    current = ns.members.get(seg)?;
                }
                ResolvedBinding::Symbol(sym)
                    if sym.kind == ItemKind::Bus && segments.peek().is_none() =>
                {
                    if let Some(&member_kind) = self.bus_members.get(&(sym.owner, seg.to_owned())) {
                        return Some(ResolvedSymbol {
                            owner: sym.owner,
                            kind: match member_kind {
                                BusMemberKind::Extern => ItemKind::Extern,
                                BusMemberKind::Action => ItemKind::Action,
                            },
                            package: sym.package,
                            name: sym.name.clone(),
                            bus_member: Some(seg.to_owned()),
                        });
                    }
                    return None;
                }
                ResolvedBinding::Symbol(_) => return None,
            }
        }
        match current {
            ResolvedBinding::Symbol(sym) => Some(sym.clone()),
            ResolvedBinding::Namespace(ns) if allow_token_ns_sugar => {
                // Single visible token schema sugar (e.g. `$hud.panel`).
                let mut found: Option<&ResolvedSymbol> = None;
                for binding in ns.members.values() {
                    if let ResolvedBinding::Symbol(sym) = binding
                        && sym.kind == ItemKind::Tokens
                    {
                        if let Some(prev) = found {
                            if prev.owner != sym.owner {
                                return None;
                            }
                        } else {
                            found = Some(sym);
                        }
                    }
                }
                found.cloned()
            }
            ResolvedBinding::Namespace(_) => None,
        }
    }

    /// True if `sym` is a nominal `enum` declared in a different package than `self.package`.
    pub fn is_external_enum(&self, sym: &ResolvedSymbol) -> bool {
        sym.kind == ItemKind::Enum && sym.package != self.package
    }
}

/// Builds a [`ModuleScope`] purely from `snapshot`'s [`ItemTree`] and [`crate::hir::HirModule`] plus
/// pre-resolved upstream [`ModuleScope`]s.
pub fn build_module_scope(
    file: FileId,
    package: PackageId,
    path_label: &str,
    snapshot: &ModuleSnapshot,
    direct_imports: &BTreeMap<String, FileId>,
    upstream: &BTreeMap<FileId, Arc<ModuleScope>>,
) -> ModuleScope {
    let items = snapshot.items();
    let hir = snapshot.hir();
    let mut scope = ModuleScope {
        file,
        package,
        direct_imports: direct_imports.clone(),
        ..ModuleScope::default()
    };

    let insert_binding =
        |scope: &mut ModuleScope, owner: OwnerId, name: &str, binding: ResolvedBinding| {
            if let Some(previous) = scope.local.get(name) {
                if *previous != binding {
                    scope.diagnostics.push(CompilerDiagnostic::error(
                        "E207",
                        path_label,
                        owner_span(snapshot, owner),
                        format!("duplicate module binding `{name}`"),
                    ));
                }
            } else {
                scope.local.insert(name.to_owned(), binding);
            }
        };
    // 1. Collect all imported bus_members from upstream scopes so cross-module `Bus::member` works.
    for up in upstream.values() {
        scope
            .bus_members
            .extend(up.bus_members.iter().map(|(k, v)| (k.clone(), *v)));
    }

    // 2. Collect local declarations from ItemTree + bus members from BodyHir.
    for (id, header) in items.items().iter() {
        if header.import.is_some() {
            continue;
        }
        let owner = OwnerId::new(file, header.key);
        if header.key.kind == ItemKind::Bus
            && let Some(body) = hir.body(id)
        {
            collect_bus_member_kinds(body, owner, &mut scope.bus_members);
        }
        let binders = items.binders(id).unwrap_or_default();
        let primary = binders
            .first()
            .and_then(|b| items.text(b.name))
            .unwrap_or_default()
            .to_owned();
        for binder in binders {
            let Some(name) = items.text(binder.name) else {
                continue;
            };
            if name.is_empty() || name == "_" {
                continue;
            }
            let sym = ResolvedSymbol {
                owner,
                kind: header.key.kind,
                package,
                name: if primary.is_empty() {
                    name.to_owned()
                } else {
                    primary.clone()
                },
                bus_member: None,
            };
            let binding = ResolvedBinding::Symbol(sym);
            insert_binding(&mut scope, owner, name, binding.clone());
            if header.visibility != Visibility::Private {
                scope
                    .package_surface
                    .insert(name.to_owned(), binding.clone());
            }
            if header.visibility == Visibility::Public {
                scope.public_surface.insert(name.to_owned(), binding);
            }
        }
    }

    // 3. Apply imports & re-exports strictly via ItemTree import specs.
    for (id, header) in items.items().iter() {
        let Some(spec) = items.import(id) else {
            continue;
        };
        let Some(import_path) = items.text(spec.path) else {
            continue;
        };
        let Some(&dep_file) = direct_imports.get(import_path) else {
            continue;
        };
        let Some(target) = upstream.get(&dep_file) else {
            continue;
        };
        let same_package = target.package == package;
        let readable = if same_package {
            &target.package_surface
        } else {
            &target.public_surface
        };
        let is_public = header.visibility == Visibility::Public;
        let is_package_or_pub = header.visibility != Visibility::Private;
        let owner = OwnerId::new(file, header.key);

        match spec.selection {
            ImportSelection::All => {
                for (name, binding) in readable {
                    insert_binding(&mut scope, owner, name, binding.clone());
                    if is_package_or_pub {
                        scope
                            .package_surface
                            .entry(name.clone())
                            .or_insert_with(|| binding.clone());
                    }
                    if is_public && let Some(pub_binding) = target.public_surface.get(name) {
                        scope
                            .public_surface
                            .entry(name.clone())
                            .or_insert_with(|| pub_binding.clone());
                    }
                }
            }
            ImportSelection::Namespace => {
                for binder in items.binders(id).unwrap_or_default() {
                    let Some(alias) = items.text(binder.name) else {
                        continue;
                    };
                    let ns_readable = Arc::new(ResolvedNamespace {
                        file: dep_file,
                        package: target.package,
                        members: readable.clone(),
                    });
                    insert_binding(
                        &mut scope,
                        owner,
                        alias,
                        ResolvedBinding::Namespace(ns_readable.clone()),
                    );
                    if is_package_or_pub {
                        scope
                            .package_surface
                            .insert(alias.to_owned(), ResolvedBinding::Namespace(ns_readable));
                    }
                    if is_public {
                        let ns_public = Arc::new(ResolvedNamespace {
                            file: dep_file,
                            package: target.package,
                            members: target.public_surface.clone(),
                        });
                        scope
                            .public_surface
                            .insert(alias.to_owned(), ResolvedBinding::Namespace(ns_public));
                    }
                }
            }
            ImportSelection::Selective => {
                for binder in items.binders(id).unwrap_or_default() {
                    let Some(local_name) = items.text(binder.name) else {
                        continue;
                    };
                    let imported_name = binder
                        .imported
                        .and_then(|s| items.text(s))
                        .unwrap_or(local_name);
                    if let Some(binding) = readable.get(imported_name) {
                        insert_binding(&mut scope, owner, local_name, binding.clone());
                        if is_package_or_pub {
                            scope
                                .package_surface
                                .insert(local_name.to_owned(), binding.clone());
                        }
                        if is_public {
                            if let Some(pub_binding) = target.public_surface.get(imported_name) {
                                scope
                                    .public_surface
                                    .insert(local_name.to_owned(), pub_binding.clone());
                            } else {
                                scope.diagnostics.push(CompilerDiagnostic::error(
                                    if matches!(binding,ResolvedBinding::Symbol(sym) if sym.kind==ItemKind::Bus){"E109"}else{"E603"},
                                    path_label,
                                    owner_span(snapshot, owner),
                                    format!("cannot re-export non-public symbol `{imported_name}`"),
                                ));
                            }
                        }
                    } else {
                        scope.diagnostics.push(CompilerDiagnostic::error(
                            "E603",
                            path_label,
                            owner_span(snapshot, owner),
                            format!(
                                "imported symbol `{imported_name}` is missing or not visible from `{import_path}`"
                            ),
                        ));
                    }
                }
            }
        }
    }

    scope
}

fn collect_bus_member_kinds(
    body: &BodyHir,
    bus_owner: OwnerId,
    out: &mut BTreeMap<(OwnerId, String), BusMemberKind>,
) {
    let Some(stmts) = body.block(body.root().fields) else {
        return;
    };
    for stmt in stmts {
        match *stmt {
            HirStmt::Declare(Declaration::Extern, block) => {
                if let Some(name) = first_binder_in_block(body, block) {
                    out.insert((bus_owner, name), BusMemberKind::Extern);
                }
            }
            HirStmt::Declare(Declaration::Action, block) => {
                if let Some(name) = first_binder_in_block(body, block) {
                    out.insert((bus_owner, name), BusMemberKind::Action);
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn first_binder_in_block(body: &BodyHir, block: crate::hir::Block) -> Option<String> {
    body.block(block)?.iter().find_map(|s| match *s {
        HirStmt::Binder(sym) | HirStmt::Label(sym) => body.text(sym).map(str::to_owned),
        _ => None,
    })
}

/// Summary of one struct field declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StructFieldSummary {
    /// Field name.
    pub name: String,
    /// Human-readable resolved type label.
    pub ty_label: String,
    /// Taint classification of the field type.
    pub taint: Taint,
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
    /// Overall taint level of the struct.
    pub taint: Taint,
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
    /// Overall taint level.
    pub taint: Taint,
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
    /// Overall taint level.
    pub taint: Taint,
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
    /// Taint classification.
    pub taint: Taint,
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
    /// Taint level.
    pub taint: Taint,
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
    /// Taint level of the return type.
    pub return_taint: Taint,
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
    pub root_caps: u8,
    /// Capability masks used on named parts inside the skin.
    pub part_caps: BTreeMap<String, u8>,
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
    /// Taint classification.
    pub taint: Taint,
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
    /// Context declarations keyed by `OwnerId` `(name, ty_label, taint, has_default)`.
    pub contexts: BTreeMap<OwnerId, (String, String, Taint, bool)>,
    /// Token schemas keyed by `OwnerId`.
    pub tokens: BTreeMap<OwnerId, TokenSchemaSummary>,
    /// Theme declarations keyed by `OwnerId`.
    pub themes: BTreeMap<OwnerId, ThemeSummary>,
    /// Skin summaries keyed by `OwnerId`.
    pub skins: BTreeMap<OwnerId, SkinSummary>,
    /// Type, taint and initializer fingerprint for module values.
    pub values: BTreeMap<OwnerId, (String, Taint, u64)>,
    /// Capability mask and body fingerprint for motion attachments.
    pub keyframe_caps: BTreeMap<OwnerId, (u8, u64)>,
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
    /// All semantic and taint diagnostics for this module in canonical order.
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

enum NameResolution {
    Ready(TypeId),
    Decl(ResolvedSymbol),
}
type MemberLayout = (usize, Vec<(String, bool)>);
enum TypeTask {
    Visit(Handle<HirType>),
    Nullable(Handle<HirType>),
    Tuple(usize),
    Named(String, usize),
    Decl(Box<ResolvedSymbol>, Vec<TypeId>),
    Unknown,
    Payload(crate::hir::Block),
    Record(Vec<String>),
    ExitAlias(OwnerId),
    ExitNominal(OwnerId, TypeId, Box<MemberLayout>),
}
fn type_handle(stmt: &HirStmt) -> Option<Handle<HirType>> {
    if let HirStmt::Type(t) = *stmt {
        Some(t)
    } else {
        None
    }
}
fn field_task(stmts: &[HirStmt]) -> TypeTask {
    stmts
        .iter()
        .find_map(type_handle)
        .map_or(TypeTask::Unknown, TypeTask::Visit)
}
fn member_blocks<'b>(
    body: &'b BodyHir,
    fields: &'b [HirStmt],
    kind: Declaration,
) -> impl Iterator<Item = (String, &'b [HirStmt])> {
    fields.iter().filter_map(move |s| {
        let HirStmt::Declare(k, b) = *s else {
            return None;
        };
        if k != kind {
            return None;
        }
        let fields = body.block(b).unwrap_or_default();
        let name = fields
            .iter()
            .find_map(|s| match *s {
                HirStmt::Label(n) | HirStmt::Binder(n) => body.text(n),
                _ => None,
            })
            .unwrap_or_default();
        Some((name.to_owned(), fields))
    })
}
fn payload_task(body: &BodyHir, stmts: &[HirStmt]) -> Option<TypeTask> {
    let block = stmts.iter().find_map(|s| match *s {
        HirStmt::Declare(Declaration::Payload, b) => Some(b),
        _ => None,
    })?;
    let fields = body.block(block)?;
    if let Some(t) = fields.iter().find_map(type_handle) {
        return Some(TypeTask::Visit(t));
    }
    fields
        .iter()
        .any(|s| matches!(s, HirStmt::Declare(Declaration::Field, _)))
        .then_some(TypeTask::Payload(block))
}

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
        let span = self
            .universe
            .snapshot(owner.file)
            .and_then(|snap| crate::sema::checked_span(snap, owner, handle));
        self.diagnostics.push(CompilerDiagnostic::error(
            code,
            self.universe.path(owner.file),
            span,
            message,
        ));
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

    /// Resolves a [`HirType`] handle inside `owner` with generic substitution `subst`.
    pub fn resolve_hir_type(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        ty_id: Handle<HirType>,
        subst: &TypeSubst,
    ) -> Result<TypeId, TypeError> {
        self.resolve_tasks(Some((owner, body)), subst, TypeTask::Visit(ty_id))
    }

    /// Infers generic type arguments from a [`HirType`] against a concrete `value` type,
    /// transparently expanding generic `type` aliases (such as `type Inbox<T> = List<Packet<T>>`).
    pub fn infer_hir_type_args(
        &self,
        file: FileId,
        body: &BodyHir,
        hir_ty: Handle<HirType>,
        value: TypeId,
        type_params: &[String],
        bound: &mut TypeSubst,
    ) {
        struct InferCtx<'r, 'u> {
            resolver: &'r HirResolver<'u>,
            file: FileId,
            body: &'r BodyHir,
            type_params: &'r [String],
        }
        fn walk(
            ctx: &InferCtx<'_, '_>,
            hir_ty: Handle<HirType>,
            value: TypeId,
            bound: &mut TypeSubst,
            depth: usize,
        ) {
            let resolver = ctx.resolver;
            let body = ctx.body;
            if depth >= 32
                || resolver.types.is_null(value)
                || resolver.types.is_indeterminate(value)
            {
                return;
            }
            let Some(ty) = body.types().get(hir_ty) else {
                return;
            };
            match *ty {
                HirType::Group(block, nullable) => {
                    let inner_val = if nullable {
                        resolver.types.strip_option(value)
                    } else {
                        value
                    };
                    if let Some(HirStmt::Type(inner)) = body.block(block).and_then(|s| s.first()) {
                        walk(ctx, *inner, inner_val, bound, depth + 1);
                    }
                }
                HirType::Tuple(block, nullable) => {
                    let inner_val = if nullable {
                        resolver.types.strip_option(value)
                    } else {
                        value
                    };
                    if let TypeKind::Tuple(items) = resolver.types.get(inner_val).clone() {
                        let elems: Vec<_> = body
                            .block(block)
                            .unwrap_or_default()
                            .iter()
                            .filter_map(|s| match *s {
                                HirStmt::Type(t) => Some(t),
                                _ => None,
                            })
                            .collect();
                        if elems.len() == items.len() {
                            for (elem_hir, elem_val) in elems.into_iter().zip(items) {
                                walk(ctx, elem_hir, elem_val, bound, depth + 1);
                            }
                        }
                    }
                }
                HirType::Named {
                    path,
                    args,
                    nullable,
                } => {
                    let inner_val = if nullable {
                        resolver.types.strip_option(value)
                    } else {
                        value
                    };
                    let Some(name) = nominal_name(body, path) else {
                        return;
                    };
                    let arg_types: Vec<_> = body
                        .block(args)
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|s| match *s {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        })
                        .collect();
                    if arg_types.is_empty() {
                        if ctx.type_params.iter().any(|p| p == &name) {
                            bound.entry(name).or_insert(inner_val);
                        }
                        return;
                    }
                    match (name.as_str(), arg_types.as_slice()) {
                        ("List", &[elem_hir]) => {
                            if let TypeKind::List(elem_val) = *resolver.types.get(inner_val) {
                                walk(ctx, elem_hir, elem_val, bound, depth + 1);
                            }
                        }
                        ("KeyedTable", &[k, v]) => {
                            if let TypeKind::KeyedTable(key, value) = *resolver.types.get(inner_val)
                            {
                                walk(ctx, k, key, bound, depth + 1);
                                walk(ctx, v, value, bound, depth + 1);
                            }
                        }
                        ("VirtualAdapter", &[elem_hir]) => {
                            if let TypeKind::VirtualAdapter(elem_val) =
                                *resolver.types.get(inner_val)
                            {
                                walk(ctx, elem_hir, elem_val, bound, depth + 1);
                            }
                        }
                        ("Secret", &[elem_hir]) => {
                            let unwrapped =
                                resolver.types.secret_inner(inner_val).unwrap_or(inner_val);
                            walk(ctx, elem_hir, unwrapped, bound, depth + 1);
                        }
                        _ => {
                            let Some(sym) = resolver.universe.resolve(ctx.file, &name) else {
                                return;
                            };
                            if sym.kind == ItemKind::TypeAlias
                                && let Some((_, _, alias_body)) = resolver.universe.body(sym.owner)
                            {
                                let alias_params = extract_type_params(alias_body);
                                if alias_params.len() == arg_types.len()
                                    && let Some(target) = alias_body
                                        .block(alias_body.root().fields)
                                        .unwrap_or_default()
                                        .iter()
                                        .find_map(|s| match *s {
                                            HirStmt::Type(t) => Some(t),
                                            _ => None,
                                        })
                                {
                                    let alias_ctx = InferCtx {
                                        resolver,
                                        file: sym.owner.file,
                                        body: alias_body,
                                        type_params: &alias_params,
                                    };
                                    let mut alias_bound = TypeSubst::new();
                                    walk(
                                        &alias_ctx,
                                        target,
                                        inner_val,
                                        &mut alias_bound,
                                        depth + 1,
                                    );
                                    for (ap, arg_hir) in alias_params.into_iter().zip(arg_types) {
                                        if let Some(&inferred_arg) = alias_bound.get(&ap) {
                                            walk(ctx, arg_hir, inferred_arg, bound, depth + 1);
                                        }
                                    }
                                }
                                return;
                            }
                            let expected_origin = NominalOrigin::new(sym.owner, sym.package);
                            if let TypeKind::Nominal(def) = resolver.types.get(inner_val).clone()
                                && def.origin == Some(expected_origin)
                                && def.type_args.len() == arg_types.len()
                            {
                                for (arg_hir, arg_val) in arg_types.into_iter().zip(def.type_args) {
                                    walk(ctx, arg_hir, arg_val, bound, depth + 1);
                                }
                            }
                        }
                    }
                }
                HirType::Error => {}
            }
        }
        let ctx = InferCtx {
            resolver: self,
            file,
            body,
            type_params,
        };
        walk(&ctx, hir_ty, value, bound, 0);
    }

    /// Resolves a named type with already-resolved type arguments.
    pub fn resolve_named_type(
        &mut self,
        file: FileId,
        name: &str,
        args: &[TypeId],
        subst: &TypeSubst,
    ) -> Result<TypeId, TypeError> {
        match self.lookup_type(file, name, args, subst)? {
            NameResolution::Ready(id) => Ok(id),
            NameResolution::Decl(sym) => self.resolve_nominal_decl(&sym, args),
        }
    }

    fn lookup_type(
        &mut self,
        file: FileId,
        name: &str,
        args: &[TypeId],
        subst: &TypeSubst,
    ) -> Result<NameResolution, TypeError> {
        match (name, args) {
            ("List", &[elem]) => return Ok(NameResolution::Ready(self.types.list(elem))),
            ("Secret", &[inner]) => return self.types.secret(inner).map(NameResolution::Ready),
            ("KeyedTable", &[k, v]) => {
                return self.types.keyed_table(k, v).map(NameResolution::Ready);
            }
            ("VirtualAdapter", &[elem]) => {
                return Ok(NameResolution::Ready(self.types.virtual_adapter(elem)));
            }
            ("TextStyle", []) => return Ok(NameResolution::Ready(self.types.text_style())),
            ("VirtualCell", &[elem]) => {
                return Ok(NameResolution::Ready(self.types.virtual_cell(elem)));
            }
            (_, []) => {
                if let Some(&ty) = subst.get(name) {
                    return Ok(NameResolution::Ready(ty));
                }
                // Lexical type declarations shadow prelude spellings. A value with
                // the same name must not hide a built-in type.
                if let Some(sym) = self.universe.resolve(file, name)
                    && matches!(
                        sym.kind,
                        ItemKind::Struct | ItemKind::Enum | ItemKind::TypeAlias
                    )
                {
                    return Ok(NameResolution::Decl(sym));
                }
                if let Some(prim) = PrimitiveType::from_name(name) {
                    return Ok(NameResolution::Ready(self.types.primitive(prim)));
                }
            }
            _ => {}
        }
        if let Some(sym) = self.universe.resolve(file, name) {
            return Ok(NameResolution::Decl(sym));
        }
        if args.is_empty()
            && let Some(ty) = self.types.prelude_enum(name)
        {
            return Ok(NameResolution::Ready(ty));
        }
        Err(TypeError::Unknown)
    }

    /// Instantiates a nominal declaration or expands an alias.
    pub fn resolve_nominal_decl(
        &mut self,
        sym: &ResolvedSymbol,
        args: &[TypeId],
    ) -> Result<TypeId, TypeError> {
        self.resolve_tasks(
            None,
            &TypeSubst::new(),
            TypeTask::Decl(Box::new(sym.clone()), args.to_vec()),
        )
    }

    // Resolve each payload field independently. One bad annotation must not
    // suppress errors on the remaining fields of a declaration.
    fn resolve_payload_type(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        stmts: &[HirStmt],
        subst: &TypeSubst,
    ) -> Option<TypeId> {
        let payload = stmts.iter().find_map(|s| match *s {
            HirStmt::Declare(Declaration::Payload, b) => body.block(b),
            _ => None,
        })?;
        if let Some(t) = payload.iter().find_map(type_handle) {
            return Some(self.resolve_hir_type_reported(owner, body, t, subst));
        }
        let fields = member_blocks(body, payload, Declaration::Field)
            .filter_map(|(name, field)| {
                let ty = field.iter().find_map(type_handle)?;
                Some((name, self.resolve_hir_type_reported(owner, body, ty, subst)))
            })
            .collect::<Vec<_>>();
        (!fields.is_empty()).then(|| self.types.record(fields))
    }

    // A declaration changes the active substitution until its exit task. The
    // exit tasks double as an unwind log if a descendant fails to resolve.
    fn resolve_tasks(
        &mut self,
        root: Option<(OwnerId, &BodyHir)>,
        subst: &TypeSubst,
        first: TypeTask,
    ) -> Result<TypeId, TypeError> {
        use TypeTask::*;
        let mut scopes = Vec::<(OwnerId, &BodyHir, TypeSubst)>::new();
        let mut tasks = vec![first];
        let mut values = Vec::<TypeId>::new();
        let result = (|| {
            while let Some(task) = tasks.pop() {
                let scope = || {
                    scopes
                        .last()
                        .map(|(o, b, s)| (*o, *b, s))
                        .or_else(|| root.map(|(o, b)| (o, b, subst)))
                        .ok_or(TypeError::Unknown)
                };
                match task {
                    Visit(id) => {
                        let (_, body, _) = scope()?;
                        let ty = *body.types().get(id).ok_or(TypeError::Unknown)?;
                        match ty {
                            HirType::Error => values.push(TypeId::ERROR),
                            HirType::Group(block, nullable)
                            | HirType::Tuple(block, nullable)
                            | HirType::Named {
                                args: block,
                                nullable,
                                ..
                            } => {
                                if nullable {
                                    tasks.push(Nullable(id));
                                }
                                let mut args = body
                                    .block(block)
                                    .unwrap_or_default()
                                    .iter()
                                    .filter_map(type_handle);
                                match ty {
                                    HirType::Group(..) => {
                                        tasks.push(Visit(args.next().ok_or(TypeError::Unknown)?))
                                    }
                                    HirType::Tuple(..) => {
                                        tasks.push(Tuple(values.len()));
                                        tasks.extend(args.rev().map(Visit));
                                    }
                                    HirType::Named { path, .. } => {
                                        let name =
                                            nominal_name(body, path).ok_or(TypeError::Unknown)?;
                                        if name == "AssetRef" {
                                            let arg_handles: Vec<_> = args.collect();
                                            let id = match arg_handles.as_slice() {
                                                [arg] => {
                                                    let arg_name = body
                                                        .types()
                                                        .get(*arg)
                                                        .and_then(|t| match *t {
                                                            HirType::Named { path, .. } => {
                                                                nominal_name(body, path)
                                                            }
                                                            _ => None,
                                                        })
                                                        .ok_or(TypeError::Unknown)?;
                                                    let prim = match arg_name.as_str() {
                                                        "Icon" => PrimitiveType::AssetIcon,
                                                        "Image" => PrimitiveType::AssetImage,
                                                        "Cue" => PrimitiveType::AssetCue,
                                                        "Font" => PrimitiveType::AssetFont,
                                                        "Cursor" => PrimitiveType::AssetCursor,
                                                        _ => return Err(TypeError::Unknown),
                                                    };
                                                    self.types.primitive(prim)
                                                }
                                                _ => return Err(TypeError::Unknown),
                                            };
                                            values.push(id);
                                        } else {
                                            tasks.push(Named(name, values.len()));
                                            tasks.extend(args.rev().map(Visit));
                                        }
                                    }
                                    HirType::Error => unreachable!(),
                                }
                            }
                        }
                    }
                    Nullable(id) => {
                        let (owner, _, _) = scope()?;
                        let value = values.last_mut().ok_or(TypeError::Unknown)?;
                        *value = if self.types.as_primitive(*value)
                            == Some(PrimitiveType::UpperBound)
                        {
                            self.error_at(owner,id,"E205","UpperBound? cannot distinguish null from .unbounded; use UpperBound");
                            TypeId::ERROR
                        } else {
                            self.types.option(*value)
                        };
                    }
                    Tuple(start) => {
                        let args = values.split_off(start);
                        values.push(self.types.tuple(args));
                    }
                    Named(name, start) => {
                        let (owner, _, subst) = scope()?;
                        match self.lookup_type(owner.file, &name, &values[start..], subst) {
                            Ok(NameResolution::Ready(id)) => {
                                values.truncate(start);
                                values.push(id);
                            }
                            Ok(NameResolution::Decl(sym)) => {
                                tasks.push(Decl(Box::new(sym), values.split_off(start)))
                            }
                            // The declaration checks each member at its own source span.
                            // Keep the other members available when expanding a use site.
                            Err(TypeError::Unknown)
                                if !scopes.is_empty()
                                    && matches!(
                                        owner.local.kind,
                                        ItemKind::Struct | ItemKind::Enum
                                    ) =>
                            {
                                values.truncate(start);
                                values.push(TypeId::ERROR);
                            }
                            Err(err) => return Err(err),
                        }
                    }
                    Decl(sym, args) => {
                        let owner = sym.owner;
                        let (_, _, body) = self.universe.body(owner).ok_or(TypeError::Unknown)?;
                        let params = extract_type_params(body);
                        if params.len() != args.len() {
                            return Err(TypeError::Unknown);
                        }
                        let local = params.into_iter().zip(args.iter().copied()).collect();
                        let fields = body.block(body.root().fields).unwrap_or_default();
                        if sym.kind == ItemKind::TypeAlias {
                            if self.active_aliases.len() >= 128
                                || !self.active_aliases.insert(owner)
                            {
                                return Err(TypeError::Cycle);
                            }
                            tasks.push(ExitAlias(owner));
                            tasks.push(Visit(
                                fields
                                    .iter()
                                    .find_map(type_handle)
                                    .ok_or(TypeError::Unknown)?,
                            ));
                        } else {
                            let (kind, decl) = match sym.kind {
                                ItemKind::Struct => (NominalKind::Struct, Declaration::Field),
                                ItemKind::Enum => (NominalKind::Enum, Declaration::EnumCase),
                                _ => return Err(TypeError::Unknown),
                            };
                            let (id, fresh) = self.types.begin_nominal(
                                NominalOrigin::new(owner, sym.package),
                                args,
                                kind,
                                sym.name,
                            );
                            if !fresh {
                                values.push(id);
                                continue;
                            }
                            if self.active_nominals.len() >= 64
                                || !self.active_nominals.insert(owner)
                            {
                                self.types.rollback_nominal(id);
                                return Err(TypeError::Cycle);
                            }
                            let members = member_blocks(body, fields, decl);
                            let mut names = Vec::new();
                            let mut children = Vec::new();
                            for (name, stmts) in members {
                                let child = if kind == NominalKind::Struct {
                                    Some(field_task(stmts))
                                } else {
                                    payload_task(body, stmts)
                                };
                                names.push((name, child.is_some()));
                                children.extend(child);
                            }
                            tasks.push(ExitNominal(owner, id, Box::new((values.len(), names))));
                            tasks.extend(children.into_iter().rev());
                        }
                        scopes.push((owner, body, local));
                    }
                    Unknown => values.push(self.types.unknown()),
                    Payload(block) => {
                        let (_, body, _) = scope()?;
                        let (names, fields): (Vec<_>, Vec<_>) = member_blocks(
                            body,
                            body.block(block).unwrap_or_default(),
                            Declaration::Field,
                        )
                        .map(|(n, s)| (n, field_task(s)))
                        .unzip();
                        tasks.push(Record(names));
                        tasks.extend(fields.into_iter().rev());
                    }
                    Record(names) => {
                        let start = values.len() - names.len();
                        let fields = names.into_iter().zip(values.drain(start..)).collect();
                        values.push(self.types.record(fields));
                    }
                    ExitAlias(owner) => {
                        scopes.pop();
                        self.active_aliases.remove(&owner);
                    }
                    ExitNominal(owner, id, layout) => {
                        let (start, names) = *layout;
                        let mut results = values.drain(start..);
                        let members = names
                            .into_iter()
                            .map(|(name, present)| {
                                (name, if present { results.next() } else { None })
                            })
                            .collect();
                        drop(results);
                        self.types.finish_nominal(id, members);
                        self.active_nominals.remove(&owner);
                        scopes.pop();
                        values.push(id);
                    }
                }
            }
            values.pop().ok_or(TypeError::Unknown)
        })();
        if result.is_err() {
            for task in tasks.into_iter().rev() {
                match task {
                    ExitAlias(owner) => {
                        self.active_aliases.remove(&owner);
                    }
                    ExitNominal(owner, id, _) => {
                        self.active_nominals.remove(&owner);
                        self.types.rollback_nominal(id);
                    }
                    _ => {}
                }
            }
        }
        result
    }

    /// Checks whether a [`HirType`] preserves the `NonPercentLength` constraint across aliases.
    pub fn is_non_percent_hir_type(
        &self,
        file: FileId,
        body: &BodyHir,
        ty_id: Handle<HirType>,
    ) -> bool {
        fn check(
            universe: &SemaUniverse<'_>,
            file: FileId,
            body: &BodyHir,
            ty_id: Handle<HirType>,
            subst: &BTreeMap<String, bool>,
            remaining: &mut usize,
        ) -> bool {
            let Some(next) = remaining.checked_sub(1) else {
                return false;
            };
            *remaining = next;
            let Some(ty) = body.types().get(ty_id) else {
                return false;
            };
            match *ty {
                HirType::Group(block, _) => body
                    .block(block)
                    .and_then(|s| {
                        s.iter().find_map(|st| match *st {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        })
                    })
                    .is_some_and(|inner| check(universe, file, body, inner, subst, remaining)),
                HirType::Named { path, args, .. } => {
                    let Some(name) = nominal_name(body, path) else {
                        return false;
                    };
                    let arg_tys: Vec<_> = body
                        .block(args)
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|s| match *s {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        })
                        .collect();
                    if arg_tys.is_empty() {
                        if let Some(&val) = subst.get(&name) {
                            return val;
                        }
                        if name == "NonPercentLength" {
                            return true;
                        }
                    }
                    let Some(sym) = universe.resolve(file, &name) else {
                        return false;
                    };
                    if sym.kind != ItemKind::TypeAlias {
                        return false;
                    }
                    let Some((_, _, alias_body)) = universe.body(sym.owner) else {
                        return false;
                    };
                    let params = extract_type_params(alias_body);
                    if params.len() != arg_tys.len() {
                        return false;
                    }
                    let mut child_subst = BTreeMap::new();
                    for (p, arg) in params.into_iter().zip(arg_tys) {
                        let val = check(universe, file, body, arg, subst, remaining);
                        child_subst.insert(p, val);
                    }
                    let Some(target) = alias_body
                        .block(alias_body.root().fields)
                        .unwrap_or_default()
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        })
                    else {
                        return false;
                    };
                    check(
                        universe,
                        sym.owner.file,
                        alias_body,
                        target,
                        &child_subst,
                        remaining,
                    )
                }
                _ => false,
            }
        }
        let mut budget = 128;
        check(
            self.universe,
            file,
            body,
            ty_id,
            &BTreeMap::new(),
            &mut budget,
        )
    }

    /// Evaluates a constant HIR expression (literals, operators, `$Token.path`, `const`, pure `fn`).
    pub fn eval_const_expr(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        expr_id: ExprId,
        locals: &BTreeMap<String, ConstValue>,
        want: Option<TypeId>,
    ) -> Option<ConstValue> {
        self.eval_constant(ConstJob::Expr(
            owner,
            body,
            expr_id,
            ConstScope::Borrowed(locals),
            want,
        ))
    }

    // Static proofs must never reuse cached values evaluated with a theme.
    pub(super) fn without_token_defaults(&self) -> Self {
        let mut evaluator = Self::new(self.universe);
        evaluator.reject_token_defaults = true;
        evaluator
    }

    pub(super) fn axis_constant(&self, owner: OwnerId) -> Option<ConstValue> {
        self.without_token_defaults().eval_const_item(owner)
    }

    /// Evaluates a top-level `const` or `let` pure-alias declaration with cycle detection (`E216`).
    pub fn eval_const_item(&mut self, owner: OwnerId) -> Option<ConstValue> {
        self.eval_constant(ConstJob::Item(owner))
    }

    /// Evaluates one token slot in `schema_owner` (honoring any active theme overlay) with cycle detection (`E409`).
    pub fn eval_token_slot(
        &mut self,
        schema_owner: OwnerId,
        key: &str,
        call_site: Option<(OwnerId, ExprId)>,
    ) -> Option<ConstValue> {
        self.eval_constant(ConstJob::Token(schema_owner, key, call_site))
    }

    pub(super) fn eval_predicate(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        id: ExprId,
        probe: Predicate<'_>,
    ) -> Option<ConstValue> {
        self.eval_constant(ConstJob::Expr(
            owner,
            body,
            id,
            ConstScope::Predicate(Rc::new(probe)),
            None,
        ))
    }

    fn eval_constant(&mut self, root: ConstJob<'_>) -> Option<ConstValue> {
        crate::hir::worklist::run(self, root, async |mut frame, job| match job {
            ConstJob::Expr(owner, body, id, scope, want) => {
                frame.reduce_const(owner, body, id, &scope, want).await
            }
            ConstJob::Item(owner) => frame.eval_const_item(owner).await,
            ConstJob::Slot(schema, ty, owner, expr) => {
                frame.eval_slot_value(schema, ty, owner, expr).await
            }
            ConstJob::Token(owner, key, site) => frame.eval_token_slot(owner, key, site).await,
        })
    }

    pub(super) fn declared_value_type(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        id: ExprId,
    ) -> Option<TypeId> {
        let id = unwrap_group(body, id);
        let id = match *body.exprs().get(id)? {
            HirExpr::Call { callee, .. } => callee,
            _ => id,
        };
        let name = body_path_string(body, id)?;
        if let Some(sym) = self.universe.resolve(owner.file, &name)
            && matches!(
                sym.kind,
                ItemKind::Const | ItemKind::PureAlias | ItemKind::Fn
            )
        {
            let (_, _, decl) = self.universe.body(sym.owner)?;
            let h = decl
                .block(decl.root().fields)?
                .iter()
                .find_map(type_handle)?;
            let ty = self
                .resolve_hir_type(sym.owner, decl, h, &TypeSubst::new())
                .ok()?;
            return Some(ty);
        }
        let (ty, member) = name.rsplit_once("::")?;
        let ty = self
            .resolve_named_type(owner.file, ty, &[], &TypeSubst::new())
            .ok()?;
        self.types.variant(ty, member).map(|_| ty)
    }

    fn eval_literal(
        &self,
        body: &BodyHir,
        lit: Literal,
        negative: bool,
        want: Option<TypeId>,
    ) -> Option<ConstValue> {
        let want_prim = want.and_then(|t| self.types.as_primitive(self.types.strip_option(t)));
        Some(match lit {
            Literal::Bool(_)
            | Literal::Null
            | Literal::Str(_)
            | Literal::RawStr(_)
            | Literal::U64(_) => pattern_literal(body, lit, false)?,
            Literal::Color(s) => ConstValue::Color(parse_color_literal(body.text(s)?)?),
            Literal::Int(s) => {
                let ConstValue::Int(v) = pattern_literal(body, Literal::Int(s), negative)? else {
                    return None;
                };
                if v == 0
                    && matches!(
                        want_prim,
                        Some(
                            PrimitiveType::Length
                                | PrimitiveType::NonPercentLength
                                | PrimitiveType::Size
                                | PrimitiveType::TrackSize
                        )
                    )
                {
                    ConstValue::Length {
                        unit_tag: LEN_TAG_PX,
                        value_bits: 0.0f32.to_bits(),
                    }
                } else if matches!(
                    want_prim,
                    Some(
                        PrimitiveType::Number
                            | PrimitiveType::Ratio
                            | PrimitiveType::Duration
                            | PrimitiveType::Angle
                    )
                ) {
                    ConstValue::float(v as f64)
                } else if want_prim == Some(PrimitiveType::U64) && v >= 0 {
                    ConstValue::U64(v as u64)
                } else {
                    ConstValue::Int(v)
                }
            }
            Literal::Float(s) => {
                let v: f64 = body.text(s)?.replace('_', "").parse().ok()?;
                ConstValue::float(v)
            }
            Literal::Length(s) => {
                let (num, suffix) = split_numeric(body.text(s)?)?;
                let v: f64 = num.replace('_', "").parse().ok()?;
                match suffix {
                    "dp" => ConstValue::Length {
                        unit_tag: LEN_TAG_DP,
                        value_bits: (v as f32).to_bits(),
                    },
                    "px" => ConstValue::Length {
                        unit_tag: LEN_TAG_PX,
                        value_bits: (v as f32).to_bits(),
                    },
                    "rem" => ConstValue::Length {
                        unit_tag: LEN_TAG_REM,
                        value_bits: (v as f32).to_bits(),
                    },
                    "vw" => ConstValue::Length {
                        unit_tag: LEN_TAG_VW,
                        value_bits: (v as f32).to_bits(),
                    },
                    "vh" => ConstValue::Length {
                        unit_tag: LEN_TAG_VH,
                        value_bits: (v as f32).to_bits(),
                    },
                    "vmin" => ConstValue::Length {
                        unit_tag: LEN_TAG_VMIN,
                        value_bits: (v as f32).to_bits(),
                    },
                    "vmax" => ConstValue::Length {
                        unit_tag: LEN_TAG_VMAX,
                        value_bits: (v as f32).to_bits(),
                    },
                    "%" if want_prim == Some(PrimitiveType::Ratio) => ConstValue::float(v / 100.0),
                    "%" => ConstValue::Length {
                        unit_tag: LENGTH_UNIT_PERCENT,
                        value_bits: (v as f32).to_bits(),
                    },
                    "fr" => ConstValue::Length {
                        unit_tag: SIZE_UNIT_FR,
                        value_bits: (v as f32).to_bits(),
                    },
                    "ms" => ConstValue::float(v),
                    "s" => ConstValue::float(v * 1000.0),
                    "rad" => ConstValue::float(v),
                    "deg" => ConstValue::float(v.to_radians()),
                    "turn" => ConstValue::float(v * std::f64::consts::TAU),
                    "x" => ConstValue::float(v),
                    _ => return None,
                }
            }
        })
    }
}

static EMPTY_CONST_LOCALS: ConstLocals = BTreeMap::new();
type ConstLocals = BTreeMap<String, ConstValue>;
#[derive(Clone)]
enum ConstScope<'d> {
    Borrowed(&'d ConstLocals),
    Shared(Rc<ConstLocals>),
    Predicate(Rc<Predicate<'d>>),
}
impl std::ops::Deref for ConstScope<'_> {
    type Target = ConstLocals;
    fn deref(&self) -> &ConstLocals {
        match self {
            Self::Borrowed(env) => env,
            Self::Shared(env) => env,
            Self::Predicate(probe) => &probe.args,
        }
    }
}
impl<'d> ConstScope<'d> {
    fn probe(&self) -> Option<&Predicate<'d>> {
        if let Self::Predicate(p) = self {
            Some(p)
        } else {
            None
        }
    }
    fn bind(&mut self, name: String, value: Option<ConstValue>) {
        if let Self::Predicate(p) = self {
            Rc::make_mut(p).locals.insert(name, value);
        } else if let Some(value) = value {
            if let Self::Borrowed(env) = self {
                *self = Self::Shared(Rc::new((**env).clone()));
            }
            if let Self::Shared(env) = self {
                Rc::make_mut(env).insert(name, value);
            }
        }
    }

    fn shadow_pattern(&mut self, body: &BodyHir, pat: Handle<HirPattern>) -> Option<()> {
        let mut pending = vec![pat];
        while let Some(p) = pending.pop() {
            match *body.patterns().get(p)? {
                HirPattern::Bind(k) => {
                    let name = body.text(k)?;
                    if name != "_" {
                        self.bind(name.to_owned(), None);
                    }
                }
                HirPattern::Named(_, p) => pending.push(p),
                HirPattern::Tuple(block)
                | HirPattern::Alternative(block)
                | HirPattern::Variant(_, block, _) => {
                    pending.extend(body.block(block)?.iter().filter_map(|st| match *st {
                        HirStmt::Pattern(p) => Some(p),
                        _ => None,
                    }));
                }
                _ => {}
            }
        }
        Some(())
    }
}
enum ConstJob<'d> {
    Expr(OwnerId, &'d BodyHir, ExprId, ConstScope<'d>, Option<TypeId>),
    Item(OwnerId),
    Slot(OwnerId, Handle<HirType>, OwnerId, ExprId),
    Token(OwnerId, &'d str, Option<(OwnerId, ExprId)>),
}
impl<'d, 'a: 'd>
    crate::hir::worklist::Frame<'_, '_, HirResolver<'a>, ConstJob<'d>, Option<ConstValue>>
{
    async fn eval_const_expr(
        &mut self,
        owner: OwnerId,
        body: &'d BodyHir,
        expr_id: ExprId,
        locals: &ConstScope<'d>,
        want: Option<TypeId>,
    ) -> Option<ConstValue> {
        self.child(ConstJob::Expr(owner, body, expr_id, locals.clone(), want))
            .await
    }
    // During mask collection an unknown argument invalidates the value, but
    // later siblings still contribute dependencies to the same guard.
    async fn eval_args(
        &mut self,
        owner: OwnerId,
        body: &'d BodyHir,
        args: &[HirArg],
        locals: &ConstScope<'d>,
        payload: Option<TypeId>,
    ) -> Option<Vec<ConstValue>> {
        let collecting = locals.probe().is_some_and(Predicate::collecting);
        let mut values = Some(Vec::with_capacity(args.len()));
        for &arg in args {
            let (id, hint) = match arg {
                HirArg::Text(_) | HirArg::Escape(_) => continue,
                HirArg::Value(e) => (e, payload),
                HirArg::Interpolate(e, _) | HirArg::Spread(e) => (e, None),
                HirArg::Named(k, e) => (
                    e,
                    payload.and_then(|ty| self.types.field(ty, body.text(k)?).map(|(_, ty)| ty)),
                ),
            };
            match self.eval_const_expr(owner, body, id, locals, hint).await {
                Some(v) => {
                    if let Some(out) = &mut values {
                        out.push(v);
                    }
                }
                None if collecting => values = None,
                None => return None,
            }
        }
        values
    }

    async fn reduce_const(
        &mut self,
        owner: OwnerId,
        body: &'d BodyHir,
        expr_id: ExprId,
        locals: &ConstScope<'d>,
        want: Option<TypeId>,
    ) -> Option<ConstValue> {
        let expr_id = unwrap_group(body, expr_id);
        let expr = *body.exprs().get(expr_id)?;
        let probe = locals.probe();
        let collecting = probe.is_some_and(Predicate::collecting);
        match expr {
            HirExpr::Literal(lit) => self.eval_literal(body, lit, false, want),
            HirExpr::Ident(sym) => {
                let name = body.text(sym)?;
                if let Some(binding) = probe.and_then(|p| p.locals.get(name)) {
                    return binding.clone();
                }
                if let Some(p) = probe
                    && let Some(pos) = p.lets.iter().rposition(|(n, _, _)| n == name)
                {
                    let (_, annotation, init) = p.lets[pos];
                    let hint = annotation.and_then(|t| {
                        self.resolve_hir_type(owner, body, t, &TypeSubst::new())
                            .ok()
                    });
                    let mut prefix = p.clone();
                    prefix.locals.clear();
                    prefix.lets.to_mut().truncate(pos);
                    return self
                        .eval_const_expr(
                            owner,
                            body,
                            init,
                            &ConstScope::Predicate(Rc::new(prefix)),
                            hint.or(want),
                        )
                        .await;
                }
                if let Some(val) = locals.get(name) {
                    return Some(val.clone());
                }
                if probe.is_some_and(|p| p.param_types.contains_key(name)) {
                    return None;
                }
                self.eval_named_value(owner.file, name).await
            }
            HirExpr::Path(_) | HirExpr::Specialized(_) => {
                let name = body_path_string(body, expr_id)?;
                self.eval_named_value(owner.file, &name).await
            }
            HirExpr::TokenRef(path, _) if let Some(p) = probe => {
                p.token(body, path);
                None
            }
            HirExpr::TokenRef(..) if self.reject_token_defaults => None,
            HirExpr::TokenRef(segs, ns) => {
                self.eval_token_ref(owner, body, expr_id, segs, ns).await
            }
            HirExpr::DotMember {
                name,
                args,
                has_argument_list,
            } => {
                let member = body.text(name)?;
                let variant = want.and_then(|ty| self.types.variant(ty, member));
                if has_argument_list {
                    let args = args.get(body.args())?;
                    let values = self
                        .eval_args(owner, body, args, locals, variant.and_then(|(_, ty)| ty))
                        .await?;
                    let (tag, Some(_)) = variant? else {
                        return None;
                    };
                    return enum_payload(body, member, tag, args, values);
                }
                let variant = if want.is_some_and(|ty| self.types.is_enum(ty)) {
                    let (tag, None) = variant? else { return None };
                    tag
                } else if member == "transparent"
                    && want.is_some_and(|ty| {
                        self.types.as_primitive(self.types.strip_option(ty))
                            == Some(PrimitiveType::Color)
                    })
                {
                    return Some(ConstValue::Color([0; 4]));
                } else if let Some(p) = probe {
                    return p.member(member);
                } else {
                    0
                };
                Some(ConstValue::Enum {
                    variant,
                    name: member.to_owned(),
                    payload: None,
                })
            }
            HirExpr::Unary { op, expr } => {
                let expr = unwrap_group(body, expr);
                if op == UnaryOp::Negate
                    && let HirExpr::Literal(Literal::Int(k)) = *body.exprs().get(expr)?
                {
                    return self.eval_literal(body, Literal::Int(k), true, want);
                }
                let val = self
                    .eval_const_expr(owner, body, expr, locals, want)
                    .await?;
                match (op, val) {
                    (UnaryOp::Not, ConstValue::Bool(b)) => Some(ConstValue::Bool(!b)),
                    (UnaryOp::Negate, ConstValue::Int(i)) => i.checked_neg().map(ConstValue::Int),
                    (UnaryOp::Negate, ConstValue::FloatBits(bits)) => {
                        Some(ConstValue::float(-f64::from_bits(bits)))
                    }
                    (
                        UnaryOp::Negate,
                        ConstValue::Length {
                            unit_tag,
                            value_bits,
                        },
                    ) => Some(ConstValue::Length {
                        unit_tag,
                        value_bits: (-f32::from_bits(value_bits)).to_bits(),
                    }),
                    _ => None,
                }
            }
            HirExpr::Binary { op, lhs, rhs } => {
                use crate::hir::BinaryOp;
                use ConstValue as V;
                let (left_hint, right_hint) = if let Some(p) = probe
                    && matches!(
                        op,
                        BinaryOp::Equal | BinaryOp::NotEqual | BinaryOp::Coalesce
                    ) {
                    let left = p
                        .infer(self, owner, body, lhs)
                        .filter(|&t| self.types.is_enum(t));
                    let right = p
                        .infer(self, owner, body, rhs)
                        .filter(|&t| self.types.is_enum(t));
                    (left.or(right).or(want), right.or(left).or(want))
                } else if matches!(
                    op,
                    BinaryOp::Equal | BinaryOp::NotEqual | BinaryOp::Coalesce
                ) {
                    let dot = |id| {
                        matches!(
                            body.exprs().get(unwrap_group(body, id)),
                            Some(HirExpr::DotMember { .. })
                        )
                    };
                    let hint = if dot(rhs) {
                        self.declared_value_type(owner, body, lhs)
                            .filter(|&ty| self.types.is_enum(ty))
                    } else if dot(lhs) {
                        self.declared_value_type(owner, body, rhs)
                            .filter(|&ty| self.types.is_enum(ty))
                    } else {
                        None
                    };
                    (hint.or(want), hint.or(want))
                } else {
                    (want, want)
                };
                let left = self
                    .eval_const_expr(owner, body, lhs, locals, left_hint)
                    .await;
                if left.is_none() && probe.is_none() {
                    return None;
                }
                let skip = matches!(
                    (op, &left),
                    (BinaryOp::And, Some(V::Bool(false))) | (BinaryOp::Or, Some(V::Bool(true)))
                ) || (op == BinaryOp::Coalesce
                    && left.as_ref().is_some_and(|v| *v != V::Null));
                if skip && !collecting {
                    return left;
                }
                let right = self
                    .eval_const_expr(owner, body, rhs, locals, right_hint)
                    .await;
                if skip {
                    return left;
                }
                match (op, &right) {
                    (BinaryOp::And, Some(V::Bool(false))) | (BinaryOp::Or, Some(V::Bool(true))) => {
                        right
                    }
                    _ => eval_binary_const(op, left?, right?),
                }
            }
            HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => {
                let hint = want
                    .or_else(|| probe?.infer(self, owner, body, then_expr))
                    .or_else(|| probe?.infer(self, owner, body, else_expr));
                let cond = self.eval_const_expr(owner, body, cond, locals, None).await;
                if !collecting && let Some(ConstValue::Bool(b)) = cond {
                    return self
                        .eval_const_expr(
                            owner,
                            body,
                            if b { then_expr } else { else_expr },
                            locals,
                            hint,
                        )
                        .await;
                }
                probe?;
                let yes = self
                    .eval_const_expr(owner, body, then_expr, locals, hint)
                    .await;
                let no = self
                    .eval_const_expr(owner, body, else_expr, locals, hint)
                    .await;
                match cond {
                    Some(ConstValue::Bool(true)) => yes,
                    Some(ConstValue::Bool(false)) => no,
                    _ if yes == no => yes,
                    _ => None,
                }
            }
            HirExpr::List(args) | HirExpr::Tuple(args) | HirExpr::Record(args) => {
                let args = args.get(body.args())?;
                let values = self.eval_args(owner, body, args, locals, None).await?;
                if matches!(expr, HirExpr::Tuple(_)) {
                    return Some(ConstValue::Tuple(values));
                }
                if matches!(expr, HirExpr::List(_)) {
                    let mut out = Vec::new();
                    for (arg, mut value) in args.iter().zip(values) {
                        match (arg, &mut value) {
                            (HirArg::Value(_), _) => out.push(value),
                            (HirArg::Spread(_), ConstValue::List(items)) => out.append(items),
                            _ => return None,
                        }
                    }
                    return Some(ConstValue::List(out));
                }
                let mut fields = BTreeMap::new();
                for (arg, mut value) in args.iter().zip(values) {
                    match (arg, &mut value) {
                        (HirArg::Named(key, _), _) => {
                            fields.insert(body.text(*key)?.to_owned(), value);
                        }
                        (HirArg::Spread(_), ConstValue::Record(r)) => fields.append(r),
                        _ => return None,
                    }
                }
                Some(ConstValue::Record(fields))
            }
            HirExpr::Index {
                base,
                index,
                optional,
            } => {
                let value = self.eval_const_expr(owner, body, base, locals, None).await;
                let null = optional && matches!(value, Some(ConstValue::Null));
                if !collecting && !matches!(value, Some(ConstValue::List(_))) {
                    return null.then_some(ConstValue::Null);
                }
                let index = self.eval_const_expr(owner, body, index, locals, None).await;
                if null {
                    return Some(ConstValue::Null);
                }
                let (ConstValue::List(items), ConstValue::Int(idx)) = (&value?, index?) else {
                    return None;
                };
                items.get(usize::try_from(idx).ok()?).cloned()
            }
            HirExpr::Field { base, field, .. } => {
                let target = self.eval_const_expr(owner, body, base, locals, None).await;
                let member = body.text(field)?;
                match &target? {
                    ConstValue::Record(fields) => fields.get(member).cloned(),
                    ConstValue::Tuple(items) => items.get(member.parse::<usize>().ok()?).cloned(),
                    _ => None,
                }
            }
            HirExpr::Block(block) => {
                let mut env = locals.clone();
                let mut tail = None;
                for stmt in body.block(block)? {
                    match *stmt {
                        HirStmt::Declare(Declaration::Let, let_block) => {
                            let stmts = body.block(let_block)?;
                            let pat = stmts.iter().find_map(|s| match *s {
                                HirStmt::Pattern(p) => Some(p),
                                _ => None,
                            });
                            let expr = stmts.iter().find_map(|s| match *s {
                                HirStmt::Expr(e) => Some(e),
                                _ => None,
                            });
                            if let (Some(p), Some(e)) = (pat, expr) {
                                let hint = stmts.iter().find_map(|s| match *s {
                                    HirStmt::Type(t) => self
                                        .resolve_hir_type(owner, body, t, &TypeSubst::new())
                                        .ok(),
                                    _ => None,
                                });
                                let v = self.eval_const_expr(owner, body, e, &env, hint).await;
                                let mut bindings = BTreeMap::new();
                                let matched = v.as_ref().and_then(|v| {
                                    match_const_pattern(body, p, v, None, &mut bindings)
                                });
                                if matched == Some(true) {
                                    for (name, value) in bindings {
                                        env.bind(name, Some(value));
                                    }
                                } else if collecting || (probe.is_some() && v.is_none()) {
                                    env.shadow_pattern(body, p)?;
                                } else {
                                    return None;
                                }
                            }
                        }
                        HirStmt::Expr(e) => tail = Some(e),
                        _ => {}
                    }
                }
                self.eval_const_expr(owner, body, tail?, &env, want).await
            }
            HirExpr::Match { input, arms } => {
                let hint = probe
                    .and_then(|p| p.infer(self, owner, body, input))
                    .filter(|&t| self.types.is_enum(t));
                let value = self.eval_const_expr(owner, body, input, locals, hint).await;
                let mut chosen = None;
                for stmt in body.block(arms)? {
                    let HirStmt::ValueArm(arm) = *stmt else {
                        continue;
                    };
                    let [HirStmt::Pattern(p), HirStmt::Expr(e)] = *body.block(arm)? else {
                        return None;
                    };
                    let mut bindings = BTreeMap::new();
                    let selected = if chosen.is_none()
                        && let Some(v) = &value
                    {
                        match match_const_pattern(
                            body,
                            p,
                            v,
                            hint.map(|ty| (&self.types, self.types.strip_option(ty))),
                            &mut bindings,
                        ) {
                            Some(matched) => matched,
                            None if collecting => {
                                chosen = Some(None);
                                false
                            }
                            None => return None,
                        }
                    } else {
                        false
                    };
                    if selected || collecting {
                        let mut scope = locals.clone();
                        if selected {
                            for (name, value) in bindings {
                                scope.bind(name, Some(value));
                            }
                        } else {
                            scope.shadow_pattern(body, p)?;
                        }
                        let result = self.eval_const_expr(owner, body, e, &scope, want).await;
                        if selected {
                            if !collecting {
                                return result;
                            }
                            chosen = Some(result);
                        }
                    }
                }
                chosen.flatten()
            }
            HirExpr::Call { callee, args } => {
                // Module/imported function calls never get shadowed by local parameters!
                let name = body_path_string(body, callee)?;
                let arg_slice = args.get(body.args()).unwrap_or_default();
                if let Some(sym) = self.universe.resolve(owner.file, &name)
                    && sym.kind == ItemKind::Fn
                {
                    let (_, _, callee) = self.universe.body(sym.owner)?;
                    let params = extract_fn_params(callee);
                    let bound =
                        super::arguments::BoundArguments::bind(body, arg_slice, callee, &params);
                    if !bound.valid(&params) {
                        return None;
                    }
                    let mut evaluated = Vec::with_capacity(arg_slice.len());
                    let mut scope = match probe {
                        Some(p) => ConstScope::Predicate(Rc::new(p.function_scope())),
                        None => ConstScope::Shared(Rc::new(BTreeMap::new())),
                    };
                    for (&arg, formal) in arg_slice.iter().zip(bound.actual_to_formal) {
                        let index = formal?;
                        let hint = params[index].ty.and_then(|t| {
                            self.resolve_hir_type(sym.owner, callee, t, &TypeSubst::new())
                                .ok()
                        });
                        if let Some(t) = hint
                            && let ConstScope::Predicate(p) = &mut scope
                        {
                            Rc::make_mut(p)
                                .param_types
                                .to_mut()
                                .insert(callee.text(params[index].name)?.to_owned(), t);
                        }
                        let e = super::arguments::actual(arg)?;
                        let value = self.eval_const_expr(owner, body, e, locals, hint).await;
                        if value.is_none() && !collecting {
                            return None;
                        }
                        evaluated.push(value);
                    }
                    return self
                        .eval_function(
                            (owner, expr_id),
                            sym.owner,
                            callee,
                            params.iter().zip(bound.supplied),
                            evaluated,
                            scope,
                        )
                        .await;
                }
                let variant = name.rsplit_once("::").and_then(|(ty, member)| {
                    let ty = self
                        .resolve_named_type(owner.file, ty, &[], &TypeSubst::new())
                        .ok()?;
                    let (tag, payload) = self.types.variant(ty, member)?;
                    Some((member, tag, payload?))
                });
                let evaluated = self
                    .eval_args(owner, body, arg_slice, locals, variant.map(|(_, _, ty)| ty))
                    .await?;
                if let Some((member, tag, _)) = variant {
                    return enum_payload(body, member, tag, arg_slice, evaluated);
                }
                self.eval_const_call(owner, expr_id, &name, &evaluated)
            }
            HirExpr::Group(inner) => self.eval_const_expr(owner, body, inner, locals, want).await,
            HirExpr::FmtString(args) => {
                let args = args.get(body.args())?;
                let mut values = self
                    .eval_args(owner, body, args, locals, None)
                    .await?
                    .into_iter();
                let mut out = String::new();
                for arg in args {
                    match *arg {
                        HirArg::Text(s) => out.push_str(body.text(s)?),
                        HirArg::Escape(s) => {
                            let raw = body.text(s)?;
                            match raw {
                                "{{" => out.push('{'),
                                "}}" => out.push('}'),
                                other => {
                                    out.push_str(&fret_syntax::decode_cooked_string_body(other)?);
                                }
                            }
                        }
                        HirArg::Interpolate(_, precision) => {
                            let v = values.next()?;
                            if let Some(p) = precision {
                                let digits = body
                                    .text(p)?
                                    .trim_start_matches([':', '.'])
                                    .parse::<usize>()
                                    .ok()
                                    .filter(|&digits| {
                                        digits <= usize::from(fret_loader::FMT_MAX_PRECISION)
                                    })?;
                                let ConstValue::FloatBits(bits) = v else {
                                    return None;
                                };
                                let n = f64::from_bits(bits);
                                if !n.is_finite() {
                                    return None;
                                }
                                out.push_str(&format!("{n:.digits$}"));
                                continue;
                            }
                            match v {
                                ConstValue::String(ref s) => out.push_str(s),
                                ConstValue::Int(i) => out.push_str(&i.to_string()),
                                ConstValue::U64(u) => out.push_str(&u.to_string()),
                                ConstValue::Bool(b) => out.push_str(&b.to_string()),
                                ConstValue::FloatBits(bits) => {
                                    out.push_str(&f64::from_bits(bits).to_string());
                                }
                                _ => return None,
                            }
                        }
                        _ => return None,
                    }
                }
                Some(ConstValue::String(out))
            }
            _ => None,
        }
    }

    async fn eval_named_value(&mut self, file: FileId, name: &str) -> Option<ConstValue> {
        if let Some(sym) = self.universe.resolve(file, name)
            && matches!(sym.kind, ItemKind::Const | ItemKind::PureAlias)
        {
            return self.eval_const_item(sym.owner).await;
        }
        if let Some((owner_name, variant_name)) = name.rsplit_once("::")
            && let Ok(ty) = self.resolve_named_type(file, owner_name, &[], &TypeSubst::new())
            && let Some((variant, None)) = self.types.variant(ty, variant_name)
        {
            return Some(ConstValue::Enum {
                variant,
                name: variant_name.to_owned(),
                payload: None,
            });
        }
        None
    }

    async fn eval_const_item(&mut self, owner: OwnerId) -> Option<ConstValue> {
        if self.token_overlay.is_none()
            && let Some(cached) = self.const_cache.get(&owner)
        {
            return cached.clone();
        }
        if self.active_consts.len() >= 128 || !self.active_consts.insert(owner) {
            self.error_owner(owner, "E216", "cyclic global value definition");
            return None;
        }
        let result = if let Some((_, _, body)) = self.universe.body(owner) {
            let stmts = body.block(body.root().fields).unwrap_or_default();
            let want = stmts
                .iter()
                .find_map(|s| match *s {
                    HirStmt::Type(t) => Some(t),
                    _ => None,
                })
                .and_then(|t| {
                    self.resolve_hir_type(owner, body, t, &TypeSubst::new())
                        .ok()
                });
            if let Some(e) = stmts.iter().find_map(|s| match *s {
                HirStmt::Expr(e) => Some(e),
                _ => None,
            }) {
                self.eval_const_expr(
                    owner,
                    body,
                    e,
                    &ConstScope::Borrowed(&EMPTY_CONST_LOCALS),
                    want,
                )
                .await
            } else {
                None
            }
        } else {
            None
        };
        self.active_consts.remove(&owner);
        if self.token_overlay.is_none() {
            self.const_cache.insert(owner, result.clone());
        }
        result
    }

    fn eval_const_call(
        &mut self,
        owner: OwnerId,
        site: ExprId,
        name: &str,
        args: &[ConstValue],
    ) -> Option<ConstValue> {
        if let Some(math) = self.universe.math_intrinsic(owner.file, name) {
            return crate::model::tokens::fold_math(math.mode(), args, ConstValue::as_f64)
                .map(ConstValue::float);
        }
        // Built-in pure math helpers.
        match (name, args) {
            ("abs", [ConstValue::Int(v)]) => return v.checked_abs().map(ConstValue::Int),
            ("abs", [ConstValue::FloatBits(b)]) => {
                return Some(ConstValue::float(f64::from_bits(*b).abs()));
            }
            ("min", [ConstValue::Int(a), ConstValue::Int(b)]) => {
                return Some(ConstValue::Int((*a).min(*b)));
            }
            ("max", [ConstValue::Int(a), ConstValue::Int(b)]) => {
                return Some(ConstValue::Int((*a).max(*b)));
            }
            ("clamp", [ConstValue::Int(lo), ConstValue::Int(v), ConstValue::Int(hi)]) => {
                if lo > hi {
                    self.error_at(owner, site, "E215", "clamp minimum exceeds maximum");
                    return None;
                }
                return Some(ConstValue::Int((*v).clamp(*lo, *hi)));
            }
            ("len", [ConstValue::List(items)]) => {
                return Some(ConstValue::Int(items.len() as i64));
            }
            ("ratio", [v]) => {
                return v
                    .as_f64()
                    .filter(|n| n.is_finite())
                    .map(|n| ConstValue::float(n.clamp(0.0, 1.0)));
            }
            ("linear_rgba" | "srgba", [r, g, b, a]) => {
                let (r, g, b, a) = (r.as_f64()?, g.as_f64()?, b.as_f64()?, a.as_f64()?);
                let alpha = a.clamp(0.0, 1.0) as f32;
                let srgb = |c: f32| {
                    if c <= 0.04045 {
                        c / 12.92
                    } else {
                        ((c + 0.055) / 1.055).powf(2.4)
                    }
                };
                let convert = |x: f64| {
                    let x = x as f32;
                    if name == "srgba" {
                        srgb(x.clamp(0.0, 1.0))
                    } else {
                        x.max(0.0)
                    }
                };
                let lanes = [
                    convert(r) * alpha,
                    convert(g) * alpha,
                    convert(b) * alpha,
                    alpha,
                ];
                return lanes
                    .into_iter()
                    .all(f32::is_finite)
                    .then(|| ConstValue::LinearColor(lanes.map(f32::to_bits)));
            }
            ("with_alpha", [color, a]) => {
                let [r, g, b, old_alpha] = color.as_linear_rgba()?;
                let alpha = a.as_f64()?.clamp(0.0, 1.0) as f32;
                let lanes = if old_alpha > 0.0 {
                    let unpremul = |c: f32| if old_alpha == 1.0 { c } else { c / old_alpha };
                    [
                        unpremul(r) * alpha,
                        unpremul(g) * alpha,
                        unpremul(b) * alpha,
                        alpha,
                    ]
                } else {
                    [0.0, 0.0, 0.0, alpha]
                };
                return lanes
                    .into_iter()
                    .all(f32::is_finite)
                    .then(|| ConstValue::LinearColor(lanes.map(f32::to_bits)));
            }
            ("mix_color", [a, b, t]) => {
                let t = t.as_f64()?.clamp(0.0, 1.0);
                let [ar, ag, ab, aa] = a.as_linear_rgba()?.map(f64::from);
                let [br, bg, bb, ba] = b.as_linear_rgba()?.map(f64::from);
                let mix = |a: f64, b: f64| (a + (b - a) * t) as f32;
                let lanes = [mix(ar, br), mix(ag, bg), mix(ab, bb), mix(aa, ba)];
                return lanes
                    .into_iter()
                    .all(f32::is_finite)
                    .then(|| ConstValue::LinearColor(lanes.map(f32::to_bits)));
            }
            ("oklch", [l, c, h]) => {
                let (l, c, h) = (l.as_f64()?, c.as_f64()?, h.as_f64()?);
                let (a, b) = (c * h.cos(), c * h.sin());
                let lms_l = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
                let lms_m = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
                let lms_s = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
                let lanes = [
                    (4.0767416621 * lms_l - 3.3077115913 * lms_m + 0.2309699292 * lms_s).max(0.0)
                        as f32,
                    (-1.2684380046 * lms_l + 2.6097574011 * lms_m - 0.3413193965 * lms_s).max(0.0)
                        as f32,
                    (-0.0041960863 * lms_l - 0.7034186147 * lms_m + 1.7076147010 * lms_s).max(0.0)
                        as f32,
                    1.0,
                ];
                return lanes
                    .into_iter()
                    .all(f32::is_finite)
                    .then(|| ConstValue::LinearColor(lanes.map(f32::to_bits)));
            }
            _ => {}
        }
        None
    }

    async fn eval_function<'p>(
        &mut self,
        (owner, site): (OwnerId, ExprId),
        target: OwnerId,
        body: &'d BodyHir,
        params: impl Iterator<Item = (&'p HirParam, Option<usize>)>,
        mut args: Vec<Option<ConstValue>>,
        mut locals: ConstScope<'d>,
    ) -> Option<ConstValue> {
        if self.active_functions.len() >= 32 || !self.active_functions.insert(target) {
            self.error_at(owner, site, "E216", "recursive constant function call");
            return None;
        }
        let result = async {
            let mut known = true;
            for (param, actual) in params {
                let name = body.text(param.name)?;
                let value = if let Some(index) = actual {
                    args[index].take()
                } else {
                    let hint = param.ty.and_then(|t| {
                        self.resolve_hir_type(target, body, t, &TypeSubst::new())
                            .ok()
                    });
                    if let Some(t) = hint
                        && let ConstScope::Predicate(p) = &mut locals
                    {
                        Rc::make_mut(p)
                            .param_types
                            .to_mut()
                            .insert(name.to_owned(), t);
                    }
                    self.eval_const_expr(target, body, param.default?, &locals, hint)
                        .await
                };
                if let Some(value) = value {
                    if let ConstScope::Predicate(p) = &mut locals {
                        Rc::make_mut(p).args.to_mut().insert(name.to_owned(), value);
                    } else {
                        locals.bind(name.to_owned(), Some(value));
                    }
                } else if locals.probe().is_some_and(Predicate::collecting) {
                    locals.bind(name.to_owned(), None);
                    known = false;
                } else {
                    return None;
                }
            }
            let body_expr = body
                .block(body.root().fields)
                .unwrap_or_default()
                .iter()
                .find_map(|s| match *s {
                    HirStmt::Expr(e) => Some(e),
                    _ => None,
                })?;
            let result = self
                .eval_const_expr(target, body, body_expr, &locals, None)
                .await;
            if known { result } else { None }
        }
        .await;
        self.active_functions.remove(&target);
        result
    }

    async fn eval_token_ref(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        expr_id: ExprId,
        segs: crate::hir::Slice<crate::hir::Symbol>,
        ns: u16,
    ) -> Option<ConstValue> {
        let names = segs.get(body.names())?;
        let head_len = usize::from(ns) + 1;
        let mut schema_name = String::new();
        for (i, &sym) in names.iter().take(head_len).enumerate() {
            if i > 0 {
                schema_name.push_str("::");
            }
            schema_name.push_str(body.text(sym)?);
        }
        if matches!(schema_name.as_str(), "view" | "env") {
            return None;
        }
        let mut key = String::new();
        for &sym in names.iter().skip(head_len) {
            key.push_str(&token_key_segment(body.text(sym)?));
        }
        let Some(sym) = self.universe.resolve(owner.file, &schema_name) else {
            self.error_at(
                owner,
                expr_id,
                "E413",
                format!("unknown token schema `{schema_name}`"),
            );
            return None;
        };
        if sym.kind != ItemKind::Tokens {
            self.error_at(
                owner,
                expr_id,
                "E413",
                format!("unknown token schema `{schema_name}`"),
            );
            return None;
        }
        self.eval_token_slot(sym.owner, &key, Some((owner, expr_id)))
            .await
    }

    async fn eval_token_slot(
        &mut self,
        schema_owner: OwnerId,
        key: &str,
        call_site: Option<(OwnerId, ExprId)>,
    ) -> Option<ConstValue> {
        if let Some(theme) = self.specialized
            && theme.schema_owner == Some(schema_owner)
        {
            return theme.values.get(key).cloned();
        }
        let cache_key = (schema_owner, key.to_owned());
        if self.token_overlay.is_none()
            && let Some(cached) = self.token_cache.get(&cache_key)
        {
            return cached.clone();
        }
        if self.active_tokens.len() >= 128 || !self.active_tokens.insert(cache_key.clone()) {
            if let Some((site_owner, site_expr)) = call_site {
                self.error_at(
                    site_owner,
                    site_expr,
                    "E409",
                    "cyclic token expression dependency",
                );
            } else {
                self.error_owner(schema_owner, "E409", "cyclic token expression dependency");
            }
            return None;
        }

        let overlay_expr = self
            .token_overlay
            .as_ref()
            .filter(|(s, _)| *s == schema_owner)
            .and_then(|(_, map)| map.get(key).copied());

        self.overlay_read |= overlay_expr.is_some();
        let slot_entry = self.find_token_slot_in_schema(schema_owner, key);
        let result = match (overlay_expr, slot_entry) {
            (overlay, Some((slot_ty, default))) => {
                let (owner, expr) = overlay.unwrap_or((schema_owner, default));
                self.eval_slot_value(schema_owner, slot_ty, owner, expr)
                    .await
            }
            _ => {
                if let Some((site_owner, site_expr)) = call_site {
                    self.error_at(
                        site_owner,
                        site_expr,
                        "E413",
                        format!("unknown token slot `{key}`"),
                    );
                }
                None
            }
        };

        self.active_tokens.remove(&cache_key);
        if self.token_overlay.is_none() {
            self.token_cache.insert(cache_key, result.clone());
        }
        result
    }

    async fn eval_slot_value(
        &mut self,
        schema: OwnerId,
        slot: Handle<HirType>,
        owner: OwnerId,
        expr: ExprId,
    ) -> Option<ConstValue> {
        use ConstValue as V;
        use PrimitiveType as P;
        let expected = self.resolve_slot_type_hint(schema, slot)?;
        let (_, _, body) = self.universe.body(owner)?;
        let value = self
            .eval_const_expr(
                owner,
                body,
                expr,
                &ConstScope::Borrowed(&EMPTY_CONST_LOCALS),
                Some(expected),
            )
            .await;
        let valid = match (self.types.get(expected), &value) {
            (TypeKind::Primitive(p), Some(v)) => {
                matches!(
                    (p, v),
                    (P::Bool, V::Bool(_))
                        | (P::Int, V::Int(_))
                        | (P::U64, V::U64(_))
                        | (P::Number, V::Int(_))
                        | (
                            P::Number | P::Ratio | P::RatioScale | P::Angle | P::Duration,
                            V::FloatBits(_)
                        )
                        | (P::Color, V::Color(_) | V::LinearColor(_))
                        | (
                            P::String
                                | P::AssetIcon
                                | P::AssetImage
                                | P::AssetCue
                                | P::AssetFont
                                | P::AssetCursor,
                            V::String(_)
                        )
                        | (P::Size, V::Length { .. } | V::Enum { .. })
                        | (P::Length | P::NonPercentLength, V::Length { .. })
                ) && (!matches!(p, P::Length | P::NonPercentLength) || !v.contains_percent_length())
            }
            (TypeKind::Nominal(def), Some(V::Enum { name, .. })) => {
                def.members.iter().any(|(n, _)| n == name)
            }
            (TypeKind::Nominal(def), Some(V::Record(_))) => def.name == "TextStyle",
            _ => false,
        };
        let well_typed = self.check_slot_expr(owner, expr, expected);
        if !valid && well_typed {
            let label = self.types.label(expected);
            self.error_at(
                owner,
                expr,
                "E413",
                format!("invalid token value for {label}"),
            );
            return None;
        }
        value.filter(|_| well_typed)
    }
}
impl<'a> HirResolver<'a> {
    fn check_slot_expr(&mut self, owner: OwnerId, expr: ExprId, expected: TypeId) -> bool {
        if let Some(valid) = self.slot_checks.get(&(owner, expr)) {
            return *valid;
        }
        let valid = super::expr::valid_token_expr(
            self.universe,
            owner,
            expr,
            &self.types,
            expected,
            &mut self.diagnostics,
        );
        if !valid {
            let label = self.types.label(expected);
            self.error_at(
                owner,
                expr,
                "E413",
                format!("invalid token value for {label}"),
            );
        }
        self.slot_checks.insert((owner, expr), valid);
        valid
    }

    fn resolve_slot_type_hint(
        &mut self,
        schema_owner: OwnerId,
        ty_handle: Handle<HirType>,
    ) -> Option<TypeId> {
        let (_, _, body) = self.universe.body(schema_owner)?;
        self.resolve_hir_type(schema_owner, body, ty_handle, &TypeSubst::new())
            .ok()
    }

    fn find_token_slot_in_schema(
        &self,
        schema_owner: OwnerId,
        target_key: &str,
    ) -> Option<(Handle<HirType>, ExprId)> {
        let (_, _, body) = self.universe.body(schema_owner)?;
        let mut fields = BTreeMap::new();
        collect_token_fields(body, body.root().fields, "", &mut fields);
        fields.get(target_key).copied()
    }

    /// Resolves all non-component item declarations in `file` into a [`ModuleItemTable`].
    pub fn build_module_item_table(&mut self, file: FileId, package: PackageId) -> ModuleItemTable {
        let mut table = ModuleItemTable {
            file,
            package,
            ..ModuleItemTable::default()
        };
        let Some(snapshot) = self.universe.snapshot(file) else {
            return table;
        };
        let items = snapshot.items();
        let hir = snapshot.hir();

        // Pass 1: tokens schemas first so themes and consts can query them.
        for (id, header) in items.items().iter() {
            let owner = OwnerId::new(file, header.key);
            if header.key.kind != ItemKind::Component
                && let Some(body) = hir.body(id)
            {
                self.check_declarations(owner, body);
            }
        }
        for (id, header) in items.items().iter() {
            let owner = OwnerId::new(file, header.key);
            if header.key.kind == ItemKind::Tokens
                && let Some(body) = hir.body(id)
            {
                let summary = self.resolve_tokens_schema(owner, header.visibility, items, id, body);
                table.tokens.insert(owner, summary);
            }
        }

        // Pass 2: themes, structs, enums, aliases, consts, fns, contexts, skins, bus/extern/action, etc.
        for (id, header) in items.items().iter() {
            let owner = OwnerId::new(file, header.key);
            let Some(body) = hir.body(id) else {
                continue;
            };
            let name = items.name(id).unwrap_or_default().to_owned();
            match header.key.kind {
                ItemKind::Struct => {
                    let s = self.resolve_struct_summary(owner, &name, header.visibility, body);
                    table.structs.insert(owner, s);
                }
                ItemKind::Enum => {
                    let e = self.resolve_enum_summary(owner, &name, header.visibility, body);
                    table.enums.insert(owner, e);
                }
                ItemKind::TypeAlias => {
                    let a = self.resolve_type_alias_summary(owner, &name, header.visibility, body);
                    table.type_aliases.insert(owner, a);
                }
                ItemKind::Const => {
                    let c = self.resolve_const_summary(owner, &name, header.visibility, body);
                    table.consts.insert(owner, c);
                }
                ItemKind::Fn => {
                    let f = self.resolve_fn_summary(owner, &name, header.visibility, body);
                    table.functions.insert(owner, f);
                }
                ItemKind::Context => {
                    let stmts = body.block(body.root().fields).unwrap_or_default();
                    let ty = stmts
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        })
                        .map(|t| self.resolve_hir_type_reported(owner, body, t, &TypeSubst::new()))
                        .unwrap_or_else(|| self.types.unknown());
                    let has_default = stmts.iter().any(|s| matches!(s, HirStmt::Expr(_)));
                    table.contexts.insert(
                        owner,
                        (
                            name,
                            self.types.label(ty),
                            self.types.taint(ty),
                            has_default,
                        ),
                    );
                }
                ItemKind::Theme => {
                    let t = self.resolve_theme_summary(owner, &name, header.visibility, body);
                    table.themes.insert(owner, t);
                }
                ItemKind::Skin => {
                    let s = self.resolve_skin_summary(owner, &name, header.visibility, body);
                    table.skins.insert(owner, s);
                }
                ItemKind::Keyframes => {
                    let mut caps = 0;
                    collect_keyframes_caps(body, body.root().fields, &mut caps);
                    table
                        .keyframe_caps
                        .insert(owner, (caps, body.fingerprint()));
                    table.keyframes.insert(owner, name);
                }
                ItemKind::State | ItemKind::Computed | ItemKind::PureAlias => {
                    let stmts = body.block(body.root().fields).unwrap_or_default();
                    let annotation = stmts.iter().find_map(|s| match *s {
                        HirStmt::Type(t) => Some(t),
                        _ => None,
                    });
                    let ty = if let Some(t) = annotation {
                        self.resolve_hir_type_reported(owner, body, t, &TypeSubst::new())
                    } else {
                        super::expr::infer_initializer(self.universe, owner, &mut self.types)
                    };
                    table.values.insert(
                        owner,
                        (
                            self.types.label(ty),
                            self.types.taint(ty),
                            body.fingerprint(),
                        ),
                    );
                }
                ItemKind::Keymap => {
                    table.keymaps.insert(owner, name);
                }
                ItemKind::ModOverride => {
                    let target = body
                        .block(body.root().fields)
                        .unwrap_or_default()
                        .iter()
                        .find_map(|s| match *s {
                            HirStmt::Expr(e) => body_path_string(body, e),
                            HirStmt::Binder(sym) => body.text(sym).map(str::to_owned),
                            _ => None,
                        })
                        .unwrap_or(name);
                    table.mod_overrides.insert(owner, target);
                }
                ItemKind::Extern => {
                    let (m, ty) =
                        self.resolve_extern_summary(owner, None, body, body.root().fields);
                    if header.visibility == Visibility::Public
                        && (!m.readonly
                            || !matches!(
                                self.types.get(self.types.strip_option(ty)),
                                TypeKind::KeyedTable(..)
                            ))
                    {
                        self.error_owner(
                            owner,
                            "E109",
                            "only read-only keyed tables may be exported publicly",
                        );
                    }
                    if header.visibility == Visibility::Public && m.taint != Taint::Public {
                        self.error_owner(
                            owner,
                            "E501",
                            "an exported table must contain public values",
                        );
                    }
                    table.externs.insert(owner, m);
                }
                ItemKind::Action => {
                    let m = self.resolve_action_summary(owner, None, body, body.root().fields);
                    table.actions.insert(owner, m);
                }
                ItemKind::Bus => {
                    if header.visibility == Visibility::Public {
                        self.error_owner(owner, "E109", "a bus may only be package-visible");
                    }
                    let bus_name = name;
                    for stmt in body.block(body.root().fields).unwrap_or_default() {
                        match *stmt {
                            HirStmt::Declare(Declaration::Extern, b) => {
                                let (m, _) =
                                    self.resolve_extern_summary(owner, Some(&bus_name), body, b);
                                if table
                                    .bus_members
                                    .insert((owner, m.name.clone()), m)
                                    .is_some()
                                {
                                    self.error_owner(owner, "E207", "duplicate bus member");
                                }
                            }
                            HirStmt::Declare(Declaration::Action, b) => {
                                let m =
                                    self.resolve_action_summary(owner, Some(&bus_name), body, b);
                                if table
                                    .bus_members
                                    .insert((owner, m.name.clone()), m)
                                    .is_some()
                                {
                                    self.error_owner(owner, "E207", "duplicate bus member");
                                }
                            }
                            _ => {}
                        }
                    }
                }
                ItemKind::Component
                | ItemKind::Tokens
                | ItemKind::Directive
                | ItemKind::Import
                | ItemKind::Reexport
                | ItemKind::Error => {}
            }
        }

        let mut wires = BTreeSet::new();
        for (owner, m) in table.host_members(snapshot) {
            if !m.reserve_wire(owner, &mut wires) {
                self.error_owner(
                    owner,
                    "E207",
                    format!("duplicate host key `{}`", m.host_key),
                );
            }
        }
        // Keep the declaration projection independent of private expression temporaries.
        let subst = TypeSubst::new();
        for ty in table.consts.values_mut().map(|c| &mut c.ty).chain(
            table
                .tokens
                .values_mut()
                .flat_map(|s| s.slots.values_mut().map(|slot| &mut slot.ty)),
        ) {
            *ty = table.types.import(&self.types, *ty, &subst);
        }
        table.diagnostics = std::mem::take(&mut self.diagnostics);
        table
    }

    pub(super) fn resolve_hir_type_reported(
        &mut self,
        owner: OwnerId,
        body: &BodyHir,
        ty_id: Handle<HirType>,
        subst: &TypeSubst,
    ) -> TypeId {
        match self.resolve_hir_type(owner, body, ty_id, subst) {
            Ok(ty) => ty,
            Err(err) => {
                self.error_at(owner, ty_id, err.code(), err.message());
                TypeId::ERROR
            }
        }
    }

    fn resolve_struct_summary(
        &mut self,
        owner: OwnerId,
        name: &str,
        visibility: Visibility,
        body: &BodyHir,
    ) -> StructSummary {
        let type_parameters = extract_type_params(body);
        let subst = schema_subst(&mut self.types, owner, &type_parameters);
        let mut fields = Vec::new();
        let mut overall_taint = Taint::Public;
        for stmt in body.block(body.root().fields).unwrap_or_default() {
            if let HirStmt::Declare(Declaration::Field, fblock) = *stmt {
                let fstmts = body.block(fblock).unwrap_or_default();
                let fname = fstmts
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Label(n) | HirStmt::Binder(n) => body.text(n).map(str::to_owned),
                        _ => None,
                    })
                    .unwrap_or_default();
                let ty_handle = fstmts.iter().find_map(|s| match *s {
                    HirStmt::Type(t) => Some(t),
                    _ => None,
                });
                let has_default = fstmts.iter().any(|s| matches!(s, HirStmt::Expr(_)));
                let (ty, non_percent) = match ty_handle {
                    Some(t) => (
                        self.resolve_hir_type_reported(owner, body, t, &subst),
                        self.is_non_percent_hir_type(owner.file, body, t),
                    ),
                    None => (self.types.unknown(), false),
                };
                let taint = self.types.taint(ty);
                if taint != Taint::Public {
                    overall_taint = Taint::ContainsSecret;
                }
                fields.push(StructFieldSummary {
                    name: fname,
                    ty_label: self.types.label(ty),
                    taint,
                    has_default,
                    non_percent,
                });
            }
        }
        StructSummary {
            owner: Some(owner),
            name: name.to_owned(),
            visibility: Some(visibility),
            type_parameters,
            fields,
            taint: overall_taint,
        }
    }

    fn resolve_enum_summary(
        &mut self,
        owner: OwnerId,
        name: &str,
        visibility: Visibility,
        body: &BodyHir,
    ) -> EnumSummary {
        let type_parameters = extract_type_params(body);
        let subst = schema_subst(&mut self.types, owner, &type_parameters);
        let mut variants = Vec::new();
        let mut overall_taint = Taint::Public;
        for stmt in body.block(body.root().fields).unwrap_or_default() {
            if let HirStmt::Declare(Declaration::EnumCase, cblock) = *stmt {
                let cstmts = body.block(cblock).unwrap_or_default();
                let cname = cstmts
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Binder(n) | HirStmt::Label(n) => body.text(n).map(str::to_owned),
                        _ => None,
                    })
                    .unwrap_or_default();
                let payload = self
                    .resolve_payload_type(owner, body, cstmts, &subst)
                    .map(|ty| {
                        if self.types.taint(ty) != Taint::Public {
                            overall_taint = Taint::ContainsSecret;
                        }
                        self.types.label(ty)
                    });
                variants.push((cname, payload));
            }
        }
        EnumSummary {
            owner: Some(owner),
            name: name.to_owned(),
            visibility: Some(visibility),
            type_parameters,
            variants,
            taint: overall_taint,
        }
    }

    fn resolve_type_alias_summary(
        &mut self,
        owner: OwnerId,
        name: &str,
        visibility: Visibility,
        body: &BodyHir,
    ) -> TypeAliasSummary {
        let type_parameters = extract_type_params(body);
        let subst = schema_subst(&mut self.types, owner, &type_parameters);
        let ty_handle = body
            .block(body.root().fields)
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            });
        let (ty, non_percent) = match ty_handle {
            Some(t) => (
                self.resolve_hir_type_reported(owner, body, t, &subst),
                self.is_non_percent_hir_type(owner.file, body, t),
            ),
            None => (self.types.unknown(), false),
        };
        TypeAliasSummary {
            owner: Some(owner),
            name: name.to_owned(),
            visibility: Some(visibility),
            type_parameters,
            target_label: self.types.label(ty),
            non_percent,
            taint: self.types.taint(ty),
        }
    }

    fn resolve_const_summary(
        &mut self,
        owner: OwnerId,
        name: &str,
        visibility: Visibility,
        body: &BodyHir,
    ) -> ConstSummary {
        let stmts = body.block(body.root().fields).unwrap_or_default();
        let ty_handle = stmts.iter().find_map(|s| match *s {
            HirStmt::Type(t) => Some(t),
            _ => None,
        });
        let ty = ty_handle
            .map(|t| self.resolve_hir_type_reported(owner, body, t, &TypeSubst::new()))
            .unwrap_or_else(|| self.types.unknown());
        let value = self.eval_const_item(owner);
        ConstSummary {
            ty,
            owner: Some(owner),
            name: name.to_owned(),
            visibility: Some(visibility),
            ty_label: self.types.label(ty),
            taint: self.types.taint(ty),
            value,
        }
    }

    fn resolve_fn_summary(
        &mut self,
        owner: OwnerId,
        name: &str,
        visibility: Visibility,
        body: &BodyHir,
    ) -> FnSummary {
        let type_parameters = extract_type_params(body);
        let subst = schema_subst(&mut self.types, owner, &type_parameters);
        let mut parameters = Vec::new();
        for param in extract_fn_params(body) {
            let pname = body.text(param.name).unwrap_or_default().to_owned();
            let ty = param
                .ty
                .map(|t| self.resolve_hir_type_reported(owner, body, t, &subst))
                .unwrap_or_else(|| self.types.unknown());
            parameters.push(FnParamSummary {
                name: pname,
                ty_label: self.types.label(ty),
                direction: ParameterDirection::In,
                has_default: param.default.is_some(),
                taint: self.types.taint(ty),
            });
        }
        let return_ty = body
            .block(body.root().fields)
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })
            .map(|t| self.resolve_hir_type_reported(owner, body, t, &subst))
            .unwrap_or_else(|| self.types.unknown());
        FnSummary {
            owner: Some(owner),
            name: name.to_owned(),
            visibility: Some(visibility),
            type_parameters,
            parameters,
            return_type_label: self.types.label(return_ty),
            return_taint: self.types.taint(return_ty),
        }
    }

    fn resolve_tokens_schema(
        &mut self,
        owner: OwnerId,
        visibility: Visibility,
        items: &ItemTree,
        item_id: ItemId,
        body: &BodyHir,
    ) -> TokenSchemaSummary {
        let binders = items.binders(item_id).unwrap_or_default();
        let name = binders
            .first()
            .and_then(|b| items.text(b.name))
            .unwrap_or_default()
            .to_owned();
        let alias = binders
            .get(1)
            .and_then(|b| items.text(b.name))
            .map(str::to_owned);
        if matches!(name.as_str(), "view" | "env")
            || matches!(alias.as_deref(), Some("view" | "env"))
        {
            self.error_owner(owner, "E409", "the view and env schemas are reserved");
        }
        let mut raw_fields = Vec::new();
        visit_group_fields(
            body,
            body.root().fields,
            "",
            Declaration::Token,
            |path, fields, expr| {
                if let Some(ty) = fields.iter().find_map(type_handle) {
                    raw_fields.push((path, (ty, expr)));
                }
            },
        );
        let mut slots = BTreeMap::new();
        for (path, (ty_handle, expr_id)) in raw_fields {
            let ty = self.resolve_hir_type_reported(owner, body, ty_handle, &TypeSubst::new());
            self.check_slot_expr(owner, expr_id, ty);
            if !self.is_allowed_token_type(ty) {
                self.error_at(
                    owner,
                    ty_handle,
                    "E413",
                    "token slot type is not in the frozen allowlist",
                );
                continue;
            }
            if !crate::sema::taint::TaintFirewall::check_sink(
                &self.types,
                ty,
                crate::sema::taint::TaintSink::TokenSlot,
                self.universe.path(owner.file),
                self.universe
                    .snapshot(owner.file)
                    .and_then(|snap| crate::sema::checked_span(snap, owner, expr_id)),
                &mut self.diagnostics,
            ) {
                continue;
            }
            // Only the first declaration is addressable by path. Evaluate
            // shadowed occurrences directly, without consulting the slot cache.
            if let std::collections::btree_map::Entry::Vacant(entry) = slots.entry(path.clone()) {
                let value = self.eval_token_slot(owner, &path, Some((owner, expr_id)));
                entry.insert(TokenSlotSummary {
                    ty,
                    path,
                    ty_label: self.types.label(ty),
                    value,
                });
            } else {
                self.eval_constant(ConstJob::Slot(owner, ty_handle, owner, expr_id));
            }
        }
        TokenSchemaSummary {
            owner: Some(owner),
            name,
            alias,
            visibility: Some(visibility),
            slots,
        }
    }

    fn is_allowed_token_type(&self, ty: TypeId) -> bool {
        if self.types.is_indeterminate(ty) {
            return true;
        }
        if self.types.is_option(ty) {
            return false;
        }
        match self.types.get(ty) {
            TypeKind::Primitive(
                PrimitiveType::Bool
                | PrimitiveType::Int
                | PrimitiveType::U64
                | PrimitiveType::Number
                | PrimitiveType::Ratio
                | PrimitiveType::RatioScale
                | PrimitiveType::Length
                | PrimitiveType::NonPercentLength
                | PrimitiveType::Angle
                | PrimitiveType::Duration
                | PrimitiveType::Color
                | PrimitiveType::String
                | PrimitiveType::Size
                | PrimitiveType::AssetIcon
                | PrimitiveType::AssetImage
                | PrimitiveType::AssetCue
                | PrimitiveType::AssetFont
                | PrimitiveType::AssetCursor,
            ) => true,
            TypeKind::Nominal(def) => {
                (def.kind == NominalKind::Struct && def.name == "TextStyle")
                    || (matches!(def.kind, NominalKind::Enum | NominalKind::PreludeEnum)
                        && def.members.iter().all(|(_, p)| p.is_none()))
            }
            _ => false,
        }
    }

    fn resolve_theme_summary(
        &mut self,
        owner: OwnerId,
        name: &str,
        visibility: Visibility,
        body: &BodyHir,
    ) -> ThemeSummary {
        let (schema_name, base_name, is_high_contrast) = extract_theme_header(body);
        let mut summary = ThemeSummary {
            owner: Some(owner),
            name: name.to_owned(),
            visibility: Some(visibility),
            schema_owner: None,
            schema_name: schema_name.clone(),
            base_theme: None,
            is_high_contrast,
            values: BTreeMap::new(),
            affected: BTreeSet::new(),
            explicit_overrides: BTreeSet::new(),
        };
        if matches!(schema_name.as_str(), "view" | "env") {
            self.error_owner(owner, "E409", "built-in host schemas cannot be themed");
            return summary;
        }
        let Some(schema_sym) = self
            .universe
            .resolve(owner.file, &schema_name)
            .filter(|s| s.kind == ItemKind::Tokens)
        else {
            self.error_owner(
                owner,
                "E413",
                format!("unknown token schema `{schema_name}`"),
            );
            return summary;
        };
        let schema_owner = schema_sym.owner;
        summary.schema_owner = Some(schema_owner);

        // Walk `extends` inheritance chain with cycle & same-schema verification.
        let mut chain = vec![owner];
        let mut seen = BTreeSet::from([owner]);
        let mut cur_base = base_name;
        let mut cur_file = owner.file;
        while let Some(base) = cur_base.take() {
            let Some(base_sym) = self
                .universe
                .resolve(cur_file, &base)
                .filter(|s| s.kind == ItemKind::Theme)
            else {
                self.error_owner(owner, "E409", format!("unknown base theme `{base}`"));
                return summary;
            };
            if summary.base_theme.is_none() {
                summary.base_theme = Some(base_sym.owner);
            }
            if !seen.insert(base_sym.owner) {
                self.error_owner(owner, "E409", "cyclic theme inheritance");
                return summary;
            }
            let Some((_, _, base_body)) = self.universe.body(base_sym.owner) else {
                break;
            };
            let (anc_schema, next_base, anc_hc) = extract_theme_header(base_body);
            summary.is_high_contrast |= anc_hc;
            let anc_schema_owner = self
                .universe
                .resolve(base_sym.owner.file, &anc_schema)
                .filter(|s| s.kind == ItemKind::Tokens)
                .map(|s| s.owner);
            if anc_schema_owner != Some(schema_owner) {
                self.error_owner(
                    base_sym.owner,
                    "E409",
                    "theme inheritance requires the same schema",
                );
                return summary;
            }
            chain.push(base_sym.owner);
            cur_file = base_sym.owner.file;
            cur_base = next_base;
        }

        let mut schema_keys = BTreeMap::new();
        if let Some((_, _, schema_body)) = self.universe.body(schema_owner) {
            collect_token_fields(schema_body, schema_body.root().fields, "", &mut schema_keys);
        }

        let mut overlay = BTreeMap::new();
        let mut duplicates = Vec::new();
        for theme_owner in chain.into_iter().rev() {
            if let Some((_, _, theme_body)) = self.universe.body(theme_owner) {
                let mut fields = Vec::new();
                visit_group_fields(
                    theme_body,
                    theme_body.root().fields,
                    "",
                    Declaration::Theme,
                    |path, _, expr| fields.push((path, expr)),
                );
                let mut layer = BTreeMap::new();
                for (key, expr_id) in fields {
                    if let Some(&(handle, _)) = schema_keys.get(&key) {
                        if theme_owner == owner
                            && let Some(ty) = self.resolve_slot_type_hint(schema_owner, handle)
                        {
                            self.check_slot_expr(owner, expr_id, ty);
                        }
                        summary.explicit_overrides.insert(key.clone());
                        if let std::collections::btree_map::Entry::Vacant(entry) = layer.entry(key)
                        {
                            entry.insert((theme_owner, expr_id));
                        } else if theme_owner == owner {
                            duplicates.push((handle, expr_id));
                        }
                    } else {
                        self.error_at(
                            theme_owner,
                            expr_id,
                            "E413",
                            format!("theme overrides unknown token `{key}`"),
                        );
                    }
                }
                overlay.extend(layer);
            }
        }

        let prev_overlay = self.token_overlay.replace((schema_owner, overlay));
        for (handle, expr) in duplicates {
            self.eval_constant(ConstJob::Slot(schema_owner, handle, owner, expr));
        }
        for key in schema_keys.keys() {
            self.overlay_read = false;
            if let Some(val) = self.eval_token_slot(schema_owner, key, None) {
                summary.values.insert(key.clone(), val);
                if self.overlay_read {
                    summary.affected.insert(key.clone());
                }
            }
        }
        self.token_overlay = prev_overlay;
        summary
    }

    fn resolve_skin_summary(
        &mut self,
        owner: OwnerId,
        name: &str,
        visibility: Visibility,
        body: &BodyHir,
    ) -> SkinSummary {
        let mut parameters = Vec::new();
        let mut root_caps = 0u8;
        let mut part_caps = BTreeMap::new();
        let mut spreads = Vec::new();

        for stmt in body.block(body.root().fields).unwrap_or_default() {
            match *stmt {
                HirStmt::Param(pid) => {
                    if let Some(p) = body.params().get(pid) {
                        let pname = body.text(p.name).unwrap_or_default().to_owned();
                        let ty =
                            p.ty.map(|t| {
                                self.resolve_hir_type_reported(owner, body, t, &TypeSubst::new())
                            })
                            .unwrap_or_else(|| self.types.unknown());
                        parameters.push(FnParamSummary {
                            name: pname,
                            ty_label: self.types.label(ty),
                            direction: ParameterDirection::In,
                            has_default: p.default.is_some(),
                            taint: self.types.taint(ty),
                        });
                    }
                }
                HirStmt::Skin(sid) => {
                    if let Some(skin) = body.skins().get(sid) {
                        collect_skin_caps(
                            self.universe,
                            owner.file,
                            body,
                            skin.effects,
                            &mut root_caps,
                            &mut part_caps,
                            &mut spreads,
                        );
                    }
                }
                _ => {}
            }
        }
        SkinSummary {
            owner: Some(owner),
            name: name.to_owned(),
            visibility: Some(visibility),
            parameters,
            root_caps,
            part_caps,
            spreads,
        }
    }

    fn resolve_extern_summary(
        &mut self,
        owner: OwnerId,
        bus_name: Option<&str>,
        body: &BodyHir,
        block: crate::hir::Block,
    ) -> (BusMemberSummary, TypeId) {
        let stmts = body.block(block).unwrap_or_default();
        let name = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Binder(sym) => body.text(sym).map(str::to_owned),
                _ => None,
            })
            .unwrap_or_default();
        let explicit_host = stmts.iter().find_map(|s| match *s {
            HirStmt::HostBinding(sym) => body.text(sym).and_then(decode_literal_string),
            _ => None,
        });
        let readonly = stmts
            .iter()
            .any(|s| matches!(*s, HirStmt::Modifier(sym) if body.text(sym) == Some("readonly")));
        let secret_mod = stmts
            .iter()
            .any(|s| matches!(*s, HirStmt::Modifier(sym) if body.text(sym) == Some("secret")));
        let ty = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })
            .map(|t| self.resolve_hir_type_reported(owner, body, t, &TypeSubst::new()))
            .unwrap_or_else(|| self.types.unknown());
        let ty = if secret_mod {
            match self.types.secret(ty) {
                Ok(t) => t,
                Err(err) => {
                    self.error_owner(owner, err.code(), err.message());
                    ty
                }
            }
        } else {
            ty
        };
        let host_key = explicit_host.unwrap_or_else(|| canonical_bus_wire_key(bus_name, &name));
        (
            BusMemberSummary {
                name,
                is_action: false,
                host_key,
                ty_label: Some(self.types.label(ty)),
                taint: self.types.taint(ty),
                readonly,
            },
            ty,
        )
    }

    fn resolve_action_summary(
        &mut self,
        owner: OwnerId,
        bus_name: Option<&str>,
        body: &BodyHir,
        block: crate::hir::Block,
    ) -> BusMemberSummary {
        let stmts = body.block(block).unwrap_or_default();
        let name = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Binder(sym) => body.text(sym).map(str::to_owned),
                _ => None,
            })
            .unwrap_or_default();
        let explicit_host = stmts.iter().find_map(|s| match *s {
            HirStmt::HostBinding(sym) => body.text(sym).and_then(decode_literal_string),
            _ => None,
        });
        let payload = self.resolve_payload_type(owner, body, stmts, &TypeSubst::new());
        let host_key = explicit_host.unwrap_or_else(|| canonical_bus_wire_key(bus_name, &name));
        BusMemberSummary {
            name,
            is_action: true,
            host_key,
            ty_label: payload.map(|t| self.types.label(t)),
            taint: payload.map_or(Taint::Public, |t| self.types.taint(t)),
            readonly: false,
        }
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

// Token declarations and theme overrides share the same group grammar. Restore
// the prefix on exit so siblings only pay for their own path segment.
fn visit_group_fields(
    body: &BodyHir,
    block: crate::hir::Block,
    prefix: &str,
    field: Declaration,
    mut visit: impl FnMut(String, &[HirStmt], ExprId),
) {
    let mut path = prefix.to_owned();
    let mut items = body.block(block).unwrap_or_default().iter();
    let mut parents = Vec::new();
    loop {
        let Some(&stmt) = items.next() else {
            let Some((rest, len)) = parents.pop() else {
                break;
            };
            items = rest;
            path.truncate(len);
            continue;
        };
        let HirStmt::Declare(kind, child) = stmt else {
            continue;
        };
        if kind != field && kind != Declaration::Group {
            continue;
        }
        let fields = body.block(child).unwrap_or_default();
        let Some(key) = fields.iter().find_map(|s| match *s {
            HirStmt::Label(sym) | HirStmt::Binder(sym) => body.text(sym).map(token_key_segment),
            _ => None,
        }) else {
            continue;
        };
        if kind == Declaration::Group {
            parents.push((items, path.len()));
            path.push_str(&key);
            items = fields.iter();
        } else if let Some(expr) = fields.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        }) {
            visit(format!("{path}{key}"), fields, expr);
        }
    }
}

/// Flattens nested token fields into paths with their types and values.
pub(crate) fn collect_token_fields(
    body: &BodyHir,
    block: crate::hir::Block,
    prefix: &str,
    out: &mut BTreeMap<String, (Handle<HirType>, ExprId)>,
) {
    visit_group_fields(
        body,
        block,
        prefix,
        Declaration::Token,
        |path, fields, expr| {
            if let Some(ty) = fields.iter().find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            }) {
                out.entry(path).or_insert((ty, expr));
            }
        },
    );
}

fn extract_theme_header(body: &BodyHir) -> (String, Option<String>, bool) {
    let mut names = Vec::new();
    let mut is_high_contrast = false;
    for stmt in body.block(body.root().fields).unwrap_or_default() {
        match *stmt {
            HirStmt::Label(sym) => {
                if body.text(sym) == Some("high_contrast") {
                    is_high_contrast = true;
                }
            }
            HirStmt::Binder(sym) => {
                if let Some(text) = body.text(sym) {
                    names.push(text.to_owned());
                }
            }
            HirStmt::Expr(e) => {
                if let Some(path) = body_path_string(body, e) {
                    names.push(path);
                }
            }
            _ => {}
        }
    }
    // names[0] = theme name, names[1] = schema name, names[2] = optional base theme
    let schema = names.get(1).cloned().unwrap_or_default();
    let base = names.get(2).cloned();
    (schema, base, is_high_contrast)
}

// Keep the remaining slices in reverse visit order. In particular, skin
// spreads must be discovered in source order across nested rule branches.
fn style_statements(
    body: &BodyHir,
    block: crate::hir::Block,
) -> impl Iterator<Item = HirStmt> + '_ {
    let mut items = body.block(block).unwrap_or_default();
    let mut pending = Vec::new();
    std::iter::from_fn(move || {
        loop {
            let Some((&stmt, rest)) = items.split_first() else {
                items = pending.pop()?;
                continue;
            };
            items = rest;
            match stmt {
                HirStmt::Rule(_) | HirStmt::SkinMatch(_) => {
                    for child in super::rule_blocks(body, stmt).into_iter().rev() {
                        pending.push(items);
                        items = body.block(child).unwrap_or_default();
                    }
                }
                HirStmt::Control(Control::Scope, child) => {
                    pending.push(items);
                    items = body.block(child).unwrap_or_default();
                }
                _ => return Some(stmt),
            }
        }
    })
}

fn collect_skin_caps(
    universe: &SemaUniverse<'_>,
    file: FileId,
    body: &BodyHir,
    block: crate::hir::Block,
    root_caps: &mut u8,
    part_caps: &mut BTreeMap<String, u8>,
    spreads: &mut Vec<OwnerId>,
) {
    for stmt in style_statements(body, block) {
        match stmt {
            HirStmt::Attr(aid) => {
                if let Some(HirAttr::Property(Some(key), expr)) = body.attrs().get(aid)
                    && let Some(prop) = body.text(*key)
                {
                    *root_caps |= property_caps_hir(body, prop, Some(*expr));
                }
            }
            HirStmt::Attach(aid) => {
                *root_caps |= attachment_caps(universe, file, body, aid);
            }
            HirStmt::Control(Control::Part, pblock) => {
                let pstmts = body.block(pblock).unwrap_or_default();
                let pname = pstmts.iter().find_map(|s| match *s {
                    HirStmt::Label(sym) | HirStmt::Binder(sym) => body.text(sym).map(str::to_owned),
                    _ => None,
                });
                if let Some(pname) = pname {
                    let mut pcaps = 0u8;
                    for ps in pstmts {
                        if let HirStmt::Control(Control::Scope, sblock) = *ps {
                            collect_style_block_caps(universe, file, body, sblock, &mut pcaps);
                        }
                    }
                    *part_caps.entry(pname).or_insert(0) |= pcaps;
                }
            }
            HirStmt::Control(Control::Spread(_), sblock) => {
                for ss in body.block(sblock).unwrap_or_default() {
                    if let HirStmt::Expr(e) = *ss
                        && let Some(name) = body_path_string(body, e)
                        && let Some(sym) = universe.resolve(file, &name)
                        && sym.kind == ItemKind::Skin
                    {
                        spreads.push(sym.owner);
                    }
                }
            }
            _ => {}
        }
    }
}

fn collect_keyframes_caps(body: &BodyHir, block: crate::hir::Block, mask: &mut u8) {
    let mut items = body.block(block).unwrap_or_default().iter();
    let mut parents = Vec::new();
    loop {
        let Some(stmt) = items.next() else {
            let Some(rest) = parents.pop() else { break };
            items = rest;
            continue;
        };
        match *stmt {
            HirStmt::Attr(aid) => {
                if let Some(HirAttr::Property(Some(key), expr)) = body.attrs().get(aid)
                    && let Some(prop) = body.text(*key)
                {
                    *mask |= property_caps_hir(body, prop, Some(*expr));
                }
            }
            HirStmt::Control(Control::Scope, sblock)
            | HirStmt::Motion(crate::hir::Motion::Frame, sblock) => {
                parents.push(items);
                items = body.block(sblock).unwrap_or_default().iter();
            }
            _ => {}
        }
    }
}

pub(super) fn attachment_caps(
    universe: &SemaUniverse<'_>,
    file: FileId,
    body: &BodyHir,
    aid: Handle<crate::hir::Attachment>,
) -> u8 {
    use crate::hir::AttachmentKind;
    use fret_syntax::BuiltinDirective as D;
    let Some(att) = body.attachments().get(aid) else {
        return 0;
    };
    let AttachmentKind::Directive(d) = att.kind else {
        return 0;
    };
    match d {
        D::Material => crate::sema::CAP_COMPOSITE,
        D::Transition => {
            let mut mask = crate::sema::CAP_MOTION;
            for &arg in att.args.get(body.args()).unwrap_or_default() {
                if let HirArg::Named(k, e) = arg
                    && body.text(k) == Some("prop")
                    && let Some(prop) = crate::sema::dot_member_name(body, e)
                {
                    mask |= property_caps_hir(body, prop, None);
                }
            }
            mask
        }
        D::Animation => {
            let mut mask = crate::sema::CAP_MOTION;
            for &arg in att.args.get(body.args()).unwrap_or_default() {
                if let HirArg::Named(k, e) = arg
                    && body.text(k) == Some("frames")
                    && let Some(name) = body_path_string(body, e)
                    && let Some(sym) = universe.resolve(file, &name)
                    && sym.kind == ItemKind::Keyframes
                    && let Some((_, _, kf_body)) = universe.body(sym.owner)
                {
                    collect_keyframes_caps(kf_body, kf_body.root().fields, &mut mask);
                }
            }
            mask
        }
        _ => 0,
    }
}

pub(crate) fn collect_style_block_caps(
    universe: &SemaUniverse<'_>,
    file: FileId,
    body: &BodyHir,
    block: crate::hir::Block,
    mask: &mut u8,
) {
    for stmt in style_statements(body, block) {
        match stmt {
            HirStmt::Attr(aid) => {
                if let Some(HirAttr::Property(Some(key), expr)) = body.attrs().get(aid)
                    && let Some(prop) = body.text(*key)
                {
                    *mask |= property_caps_hir(body, prop, Some(*expr));
                }
            }
            HirStmt::Attach(aid) => {
                *mask |= attachment_caps(universe, file, body, aid);
            }
            _ => {}
        }
    }
}

pub(crate) fn pattern_literal(body: &BodyHir, lit: Literal, negative: bool) -> Option<ConstValue> {
    Some(match (lit, negative) {
        (Literal::Bool(b), false) => ConstValue::Bool(b),
        (Literal::Null, false) => ConstValue::Null,
        (Literal::Int(k), negative) => {
            let raw = body.text(k)?.replace('_', "");
            let n = if negative {
                format!("-{raw}").parse().ok()?
            } else {
                raw.parse().ok()?
            };
            ConstValue::Int(n)
        }
        (Literal::U64(k), false) => {
            let (digits, _) = split_numeric(body.text(k)?)?;
            ConstValue::U64(digits.replace('_', "").parse().ok()?)
        }
        (Literal::Str(k) | Literal::RawStr(k), false) => {
            ConstValue::String(decode_literal_string(body.text(k)?)?)
        }
        _ => return None,
    })
}

pub(super) fn match_const_pattern(
    b: &BodyHir,
    pat: Handle<HirPattern>,
    value: &ConstValue,
    expected: Option<(&TypeArena, TypeId)>,
    bindings: &mut BTreeMap<String, ConstValue>,
) -> Option<bool> {
    use ConstValue as V;
    crate::hir::worklist::run(
        bindings,
        (pat, value, expected),
        async |mut frame, (pat, value, expected)| match *b.patterns().get(pat)? {
            HirPattern::Tuple(block) => {
                let V::Tuple(values) = value else {
                    return Some(false);
                };
                let Some(pairs) = super::tuple_patterns(b, block, values.len()) else {
                    return Some(false);
                };
                for (p_index, p) in pairs {
                    if !frame.child((p, values.get(p_index)?, None)).await? {
                        return Some(false);
                    }
                }
                Some(true)
            }
            HirPattern::Alternative(block) => {
                for &st in b.block(block).unwrap_or_default() {
                    if let HirStmt::Pattern(case) = st {
                        let saved = frame.clone();
                        if frame.child((case, value, expected)).await? {
                            return Some(true);
                        }
                        *frame = saved;
                    }
                }
                Some(false)
            }
            HirPattern::Rest => Some(true),
            HirPattern::Bind(k) => {
                let name = b.text(k)?;
                if name != "_" {
                    frame.insert(name.to_owned(), value.clone());
                }
                Some(true)
            }
            HirPattern::Literal(lit, negative) => {
                Some(*value == pattern_literal(b, lit, negative)?)
            }
            HirPattern::Variant(e, args, _) => {
                let V::Enum {
                    name: val_name,
                    payload,
                    ..
                } = value
                else {
                    return Some(false);
                };
                let pat_name = super::dot_member_name(b, e)
                    .map(str::to_owned)
                    .or_else(|| super::body_path_string(b, e))?;
                let variant_name = pat_name.rsplit("::").next()?;
                if let Some((types, enum_ty)) = expected
                    && types.variant(enum_ty, variant_name).is_none()
                {
                    return Some(false);
                }
                if val_name != variant_name {
                    return Some(false);
                }
                let mut positional = payload.as_deref();
                for stmt in b.block(args)? {
                    let HirStmt::Pattern(p) = *stmt else { continue };
                    let (p, field) = match *b.patterns().get(p)? {
                        HirPattern::Rest => continue,
                        HirPattern::Named(k, p) => {
                            let V::Record(fields) = payload.as_deref()? else {
                                return None;
                            };
                            (p, fields.get(b.text(k)?)?)
                        }
                        _ => (p, positional.take()?),
                    };
                    if !frame.child((p, field, None)).await? {
                        return Some(false);
                    }
                }
                Some(true)
            }
            _ => None,
        },
    )
}

fn enum_payload(
    body: &BodyHir,
    member: &str,
    variant: u16,
    args: &[HirArg],
    mut values: Vec<ConstValue>,
) -> Option<ConstValue> {
    let payload = match args {
        [] => return None,
        [HirArg::Value(_)] => values.pop()?,
        _ => {
            let mut fields = BTreeMap::new();
            for (arg, value) in args.iter().zip(values) {
                let HirArg::Named(k, _) = *arg else {
                    return None;
                };
                fields.insert(body.text(k)?.to_owned(), value);
            }
            ConstValue::Record(fields)
        }
    };
    Some(ConstValue::Enum {
        variant,
        name: member.to_owned(),
        payload: Some(Box::new(payload)),
    })
}

fn finite_length(unit_tag: u32, value: f32) -> Option<ConstValue> {
    value.is_finite().then(|| ConstValue::Length {
        unit_tag,
        value_bits: value.to_bits(),
    })
}

fn eval_binary_const(
    op: crate::hir::BinaryOp,
    lhs: ConstValue,
    rhs: ConstValue,
) -> Option<ConstValue> {
    use crate::hir::BinaryOp as Op;
    match op {
        Op::Coalesce => Some(if lhs == ConstValue::Null { rhs } else { lhs }),
        Op::Equal | Op::NotEqual => {
            let equal = match (&lhs, &rhs) {
                (
                    ConstValue::Length {
                        unit_tag: a,
                        value_bits: x,
                    },
                    ConstValue::Length {
                        unit_tag: b,
                        value_bits: y,
                    },
                ) => {
                    let (x, y) = (f32::from_bits(*x), f32::from_bits(*y));
                    if a != b
                        || matches!(*a, LEN_TAG_VW..=LEN_TAG_VMAX)
                        || !x.is_finite()
                        || !y.is_finite()
                    {
                        return None;
                    }
                    x == y
                }
                (
                    ConstValue::Enum {
                        name: x,
                        payload: a,
                        ..
                    },
                    ConstValue::Enum {
                        name: y,
                        payload: b,
                        ..
                    },
                ) => x == y && a == b,
                _ => lhs == rhs,
            };
            Some(ConstValue::Bool(equal == (op == Op::Equal)))
        }
        Op::And => match (lhs, rhs) {
            (ConstValue::Bool(a), ConstValue::Bool(b)) => Some(ConstValue::Bool(a && b)),
            _ => None,
        },
        Op::Or => match (lhs, rhs) {
            (ConstValue::Bool(a), ConstValue::Bool(b)) => Some(ConstValue::Bool(a || b)),
            _ => None,
        },
        Op::Add | Op::Subtract | Op::Multiply | Op::Divide | Op::Remainder => match (lhs, rhs) {
            (ConstValue::Int(a), ConstValue::Int(b)) => match op {
                Op::Add => Some(ConstValue::Int(a.checked_add(b)?)),
                Op::Subtract => Some(ConstValue::Int(a.checked_sub(b)?)),
                Op::Multiply => Some(ConstValue::Int(a.checked_mul(b)?)),
                Op::Divide if b != 0 => Some(ConstValue::float(a as f64 / b as f64)),
                Op::Remainder if b != 0 => Some(ConstValue::Int(a.checked_rem(b)?)),
                _ => None,
            },
            (ConstValue::U64(a), ConstValue::U64(b)) => match op {
                Op::Add => Some(ConstValue::U64(a.checked_add(b)?)),
                Op::Subtract => Some(ConstValue::U64(a.checked_sub(b)?)),
                Op::Multiply => Some(ConstValue::U64(a.checked_mul(b)?)),
                Op::Divide if b != 0 => Some(ConstValue::U64(a / b)),
                Op::Remainder if b != 0 => Some(ConstValue::U64(a % b)),
                _ => None,
            },
            (
                ConstValue::Length {
                    unit_tag: t1,
                    value_bits: b1,
                },
                ConstValue::Length {
                    unit_tag: t2,
                    value_bits: b2,
                },
            ) if t1 == t2 => {
                let a = f32::from_bits(b1);
                let b = f32::from_bits(b2);
                if !a.is_finite() || !b.is_finite() {
                    return None;
                }
                match op {
                    Op::Add => finite_length(t1, a + b),
                    Op::Subtract => finite_length(t1, a - b),
                    Op::Divide if b != 0.0 && !matches!(t1, LEN_TAG_VW..=LEN_TAG_VMAX) => {
                        Some(ConstValue::float(f64::from(a) / f64::from(b)))
                    }
                    _ => None,
                }
            }
            (
                ConstValue::Length {
                    unit_tag,
                    value_bits,
                },
                scalar,
            ) => {
                let s = scalar.as_f64()? as f32;
                let a = f32::from_bits(value_bits);
                if !s.is_finite() {
                    return None;
                }
                match op {
                    Op::Multiply => finite_length(unit_tag, a * s),
                    Op::Divide if s != 0.0 => finite_length(unit_tag, a / s),
                    _ => None,
                }
            }
            (
                scalar,
                ConstValue::Length {
                    unit_tag,
                    value_bits,
                },
            ) if op == Op::Multiply => {
                let s = scalar.as_f64()? as f32;
                let a = f32::from_bits(value_bits);
                finite_length(unit_tag, s * a)
            }
            (a, b) => {
                let x = a.as_f64()?;
                let y = b.as_f64()?;
                let res = match op {
                    Op::Add => x + y,
                    Op::Subtract => x - y,
                    Op::Multiply => x * y,
                    Op::Divide if y != 0.0 => x / y,
                    Op::Remainder if y != 0.0 => x % y,
                    _ => return None,
                };
                res.is_finite().then(|| ConstValue::float(res))
            }
        },
        Op::Less | Op::LessEqual | Op::Greater | Op::GreaterEqual => {
            if let (ConstValue::Int(a), ConstValue::Int(b)) = (&lhs, &rhs) {
                return Some(ConstValue::Bool(match op {
                    Op::Less => a < b,
                    Op::LessEqual => a <= b,
                    Op::Greater => a > b,
                    Op::GreaterEqual => a >= b,
                    _ => unreachable!(),
                }));
            }
            if let (ConstValue::U64(a), ConstValue::U64(b)) = (&lhs, &rhs) {
                return Some(ConstValue::Bool(match op {
                    Op::Less => a < b,
                    Op::LessEqual => a <= b,
                    Op::Greater => a > b,
                    Op::GreaterEqual => a >= b,
                    _ => unreachable!(),
                }));
            }
            let x = lhs.as_f64()?;
            let y = rhs.as_f64()?;
            Some(ConstValue::Bool(match op {
                Op::Less => x < y,
                Op::LessEqual => x <= y,
                Op::Greater => x > y,
                Op::GreaterEqual => x >= y,
                _ => unreachable!(),
            }))
        }
    }
}

#[test]
fn constant_lengths_require_finite_values_and_stable_units() {
    use crate::hir::BinaryOp as Op;
    let length = |unit_tag, v: f32| ConstValue::Length {
        unit_tag,
        value_bits: v.to_bits(),
    };
    for unit in LEN_TAG_VW..=LEN_TAG_VMAX {
        for op in [Op::Equal, Op::NotEqual, Op::Divide] {
            assert_eq!(
                eval_binary_const(op, length(unit, 1.), length(unit, 2.)),
                None
            );
        }
    }
    let max = length(LEN_TAG_DP, f32::MAX);
    assert_eq!(eval_binary_const(Op::Add, max.clone(), max.clone()), None);
    assert_eq!(
        eval_binary_const(Op::Multiply, max.clone(), ConstValue::Int(2)),
        None
    );
    assert_eq!(
        eval_binary_const(Op::Multiply, ConstValue::Int(2), max.clone()),
        None
    );
    assert_eq!(
        eval_binary_const(Op::Divide, max, ConstValue::float(0.5)),
        None
    );
}

fn canonical_bus_wire_key(bus_name: Option<&str>, member: &str) -> String {
    let Some(bus) = bus_name else {
        return member.to_owned();
    };
    let mut key = String::new();
    let mut previous = None;
    let mut letters = bus.bytes().peekable();
    while let Some(letter) = letters.next() {
        if letter.is_ascii_uppercase()
            && previous.is_some_and(|prev: u8| {
                !prev.is_ascii_uppercase() || letters.peek().is_some_and(u8::is_ascii_lowercase)
            })
        {
            key.push('_');
        }
        key.push(char::from(letter.to_ascii_lowercase()));
        previous = Some(letter);
    }
    key.push('.');
    key.push_str(member);
    key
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
