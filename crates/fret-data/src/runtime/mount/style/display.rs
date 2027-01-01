//! Local display bindings shared by keyed insertion and initial publication.
use super::super::{Property, dirty};
use super::*;
use fret_loader::{
    OP_BRANCH_FALSE, OP_CONST_COLOR, OP_PHI_MERGE, OP_PURE_ARITH, OP_SELECT,
    schema::{A11yModeKeyword, BuiltinProp},
};
use smol_str::SmolStr;
use std::sync::{Arc, OnceLock};

fn presentation(key: BuiltinProp) -> bool {
    use BuiltinProp::*;
    key.is_presentation_only()
        && key.mod_caps() != 0
        && !matches!(
            key,
            BgImage | Icon | Cursor | Mask | SplitScope | HudScale | Direction | TextStyle
        )
}

impl MountedBundle {
    // The pool number describes storage, not the property's effects. Unit-bearing
    // inline metrics are subscribed separately. Skins require static units below.
    fn display_pool(&self, binding: Binding) -> bool {
        match binding.pool {
            0 => true,
            1 | 2 => self.bundle.pools.binding_units(binding) == 0,
            3 => {
                let ink = fret_loader::InkSlotId(binding.handle);
                !ink.is_token() && !ink.is_dynamic() && !ink.is_gradient()
            }
            5 => typography::metric_tokens(&self.bundle.program, binding)
                .next()
                .is_none(),
            _ => false,
        }
    }

    // Preserve the cascade for skins. Only static layout and paint values and
    // local pseudo guards may bypass candidate resource and topology checks.
    fn display_skin(&self, dag: u32) -> bool {
        let Some(constant) = rom::literal(&self.bundle.program, dag) else {
            return false;
        };
        let crate::runtime::bundle::ConstantValue::Bits(id) = constant.value else {
            return false;
        };
        let Ok(id) = u32::try_from(id) else {
            return false;
        };
        let Some(skin) = self.bundle.rom.skins.get(&id) else {
            return false;
        };
        let owner = &self.bundle.rom.owners[&skin.owner];
        skin.parameters.is_empty()
            && owner.records.iter().all(|record| match record.tag {
                rom::SKIN | rom::SKIN_BODY => true,
                rom::WHEN => {
                    let conditions = owner.payload(record);
                    !conditions.is_empty()
                        && conditions.iter().all(|&dag| {
                            !self.bundle.pools.contrast_guards.contains(&dag)
                                && self.bundle.program.dag(dag).is_some_and(|d| {
                                    d.sources().len() == 0
                                        && d.ops.as_chunks::<8>().0.iter().all(|op| match op[0] {
                                            OP_LOAD_PSEUDO_STATE => {
                                                let mask = u32::from_le_bytes([
                                                    op[2], op[3], op[4], op[5],
                                                ]);
                                                mask != 0
                                                    && op[6..8] == [0, 0]
                                                    && fret_loader::PseudoStateMask::from_raw(mask)
                                                        .is_ok()
                                                    && (self.bundle.program.wide_pseudo()
                                                        || mask & (1 << 6) == 0)
                                            }
                                            OP_CONST_SCALAR | OP_PURE_ARITH | OP_BRANCH_FALSE
                                            | OP_PHI_MERGE | OP_SELECT => true,
                                            _ => false,
                                        })
                                })
                        })
                }
                rom::PROPERTY => owner.refs(record).all(|b| {
                    b.key.builtin().is_some_and(presentation)
                        && self.display_pool(b)
                        && self
                            .bundle
                            .rom
                            .attachments
                            .radius(b.owner_id, b.binding_index)
                            .is_none_or(|radius| {
                                matches!(radius, fret_loader::RomCornerRadiusSpec::Explicit(_))
                            })
                        && self.bundle.pools.binding_units(b) == 0
                        && self
                            .bundle
                            .rom
                            .split_lets(&self.bundle.program, b.dag)
                            .is_empty()
                        && self.bundle.program.dag(b.dag).is_some_and(|d| {
                            d.sources().len() == 0
                                && d.ops.as_chunks::<8>().0.iter().zip(d.reg_types).all(
                                    |(op, &ty)| {
                                        dirty::unit_mask(
                                            &self.bundle.program,
                                            d.const_base,
                                            op,
                                            ty,
                                            matches!(
                                                b.key.builtin(),
                                                Some(BuiltinProp::W | BuiltinProp::H)
                                            ),
                                        ) == 0
                                            && matches!(
                                                op[0],
                                                OP_CONST_COLOR
                                                    | OP_CONST_SCALAR
                                                    | fret_loader::OP_CONSTRUCT_SIZE
                                                    | fret_loader::OP_MAKE_COMPOSITE
                                                    | OP_PURE_ARITH
                                                    | fret_loader::OP_PURE_CLAMP
                                                    | fret_loader::OP_PURE_COLOR_OP
                                            )
                                    },
                                )
                        })
                }),
                _ => false,
            })
    }

    // Admission excludes
    // properties that require extra staging, resources or external links.
    pub(in crate::runtime::mount) fn display_prop_admissible(&self, prop: &Property) -> bool {
        use BuiltinProp::*;
        let b = prop.binding;
        if prop.directive.is_some() || !prop.guards.is_empty() || !self.display_pool(b) {
            return false;
        }
        match b.key.builtin() {
            Some(Skin) => return self.display_skin(b.dag),
            Some(Text | Content | Hit | A11y | Selectable) => {}
            Some(key) if presentation(key) => {}
            _ => return false,
        }
        // Plain unit constants (including dp, rem and viewport units) are
        // subscribed by link_nodes. Pooled expressions and tokens stay staged.
        self.bundle
            .rom
            .split_lets(&self.bundle.program, b.dag)
            .is_empty()
            && self.bundle.program.dag(b.dag).is_some_and(|d| {
                d.ops.as_chunks::<8>().0.iter().all(|op| {
                    matches!(
                        op[0],
                        OP_CONST_SCALAR
                            | OP_CONST_COLOR
                            | OP_PURE_ARITH
                            | OP_BRANCH_FALSE
                            | OP_PHI_MERGE
                            | OP_SELECT
                            | OP_LOAD_PARAM
                            | fret_loader::OP_LOAD_EXTERN
                            | fret_loader::OP_LOAD_STATE
                            | fret_loader::OP_LOAD_CONTEXT
                            | fret_loader::OP_CONSTRUCT_SIZE
                            | fret_loader::OP_FIELD_OR_TUPLE_GET
                            | fret_loader::OP_EQ_NE_CMP
                            | fret_loader::OP_FORMAT
                            | fret_loader::OP_PURE_COLOR_OP
                            | fret_loader::OP_PURE_CLAMP
                            | fret_loader::OP_MAKE_COMPOSITE
                    )
                })
            })
    }
}

/// The resting tier is a fixed sequence of skin declarations followed by inline
/// declarations. The response table remains authoritative for non-resting states.
#[derive(Debug)]
pub(in crate::runtime::mount) struct InitialPlan {
    pub(super) skin: Option<(u32, u32)>,
    pub(super) declarations: Vec<Declaration>,
    pub(super) inline_start: usize,
    pub(super) deferrable: bool,
    pub(super) decorative: bool,
    winners: Vec<usize>,
}

#[derive(Debug)]
pub(super) struct Declaration {
    pub(super) binding: Binding,
    pub(super) capture: Capture,
    pub(super) key: SmolStr,
    pub(super) name: SmolStr,
    pub(super) slot: usize,
    pub(super) constant: Option<Constant>,
}

#[derive(Debug, Default)]
pub(super) struct Constant {
    pub(super) literal: OnceLock<Option<vm::Literal>>,
    pub(super) captured: OnceLock<Option<UiValue>>,
}

impl InitialPlan {
    pub(in crate::runtime::mount) fn names(&self) -> impl Iterator<Item = &str> {
        self.winners
            .iter()
            .map(|&i| self.declarations[i].key.as_str())
    }

    pub(in crate::runtime::mount) fn link(
        mount: &MountedBundle,
        tag: &str,
        props: &[Property],
    ) -> Option<Arc<Self>> {
        let bundle = &mount.bundle.program;
        let mut declarations = Vec::with_capacity(props.len());
        let mut skin = None;
        let link = |binding: Binding, capture| {
            let name = bundle.string(binding.name)?;
            let dag = bundle.dag(binding.dag)?;
            let key = binding.key.builtin()?;
            if !key.accepts_binding(tag, None, dag.result_ty, dag.ops) {
                return None;
            }
            Some(Declaration {
                binding,
                capture,
                key: property_key(tag, name),
                name: name.into(),
                slot: 0,
                constant: bundle.constant_dag(binding.dag).then(Constant::default),
            })
        };
        for prop in props {
            if !mount.display_prop_admissible(prop) {
                return None;
            }
            if prop.binding.key == PropKey::Builtin(BuiltinProp::Skin) {
                let dag = prop.binding.dag;
                let crate::runtime::bundle::ConstantValue::Bits(raw) =
                    rom::literal(bundle, dag)?.value
                else {
                    return None;
                };
                let id = u32::try_from(raw).ok()?;
                if skin.replace((id, dag)).is_some() {
                    return None;
                }
                let rom = &mount.bundle.rom;
                let owner = &rom.owners[&rom.skins[&id].owner];
                for (body, _) in owner.children(0).filter(|(_, r)| r.tag == rom::SKIN_BODY) {
                    for (_, record) in owner.children(body).filter(|(_, r)| r.tag == rom::PROPERTY)
                    {
                        for binding in owner.refs(record) {
                            declarations
                                .push(link(binding, Capture::link(None, tag, bundle, binding))?);
                        }
                    }
                }
            }
        }
        let inline_start = declarations.len();
        for prop in props {
            if prop.binding.key != PropKey::Builtin(BuiltinProp::Skin) {
                declarations.push(link(prop.binding, prop.capture)?);
            }
        }
        let mut deferrable = true;
        let mut decorative = false;
        let mut winners = Vec::new();
        let mut slots = rustc_hash::FxHashMap::default();
        for (index, declaration) in declarations.iter_mut().enumerate() {
            let slot = *slots.entry(declaration.key.clone()).or_insert_with(|| {
                winners.push(index);
                winners.len() - 1
            });
            // Preflight reads availability and resolves scroll heights through
            // layout ancestors. Only a literal decorative flag can be replayed
            // without projecting the node.
            match declaration.binding.key.builtin()? {
                BuiltinProp::Visible
                | BuiltinProp::Overflow
                | BuiltinProp::OverflowX
                | BuiltinProp::OverflowY => deferrable = false,
                BuiltinProp::A11y => {
                    // The cascade rotates repeated accessibility declarations to
                    // preserve their ordering with aria-hidden.
                    if winners[slot] != index {
                        return None;
                    }
                    decorative = matches!(
                        rom::literal(bundle, declaration.binding.dag).map(|c| c.value),
                        Some(crate::runtime::bundle::ConstantValue::Bits(hash))
                            if A11yModeKeyword::from_hash(hash) == Some(A11yModeKeyword::Decorative)
                    );
                    deferrable &= decorative;
                }
                _ => {}
            }
            winners[slot] = index;
            declaration.slot = slot;
        }
        Some(Arc::new(Self {
            winners,
            skin,
            declarations,
            inline_start,
            deferrable,
            decorative,
        }))
    }
}

impl MountedBundle {
    pub(in crate::runtime::mount) fn deferred_display(&self, node: NodeId) -> Option<&InitialPlan> {
        let retained = &self.bundle.nodes[self.node_index(node)?];
        (self.host.inputs.capture_properties
            && retained.visible
            && retained.authored_display.is_none())
        .then_some(retained.initial.as_deref())
        .flatten()
    }

    // Do not elide layout ancestors of controls, scroll viewports, editors,
    // named selector targets or other staged readers. Candidates are preorder.
    pub(super) fn deferred_subtrees(&self, tree: &UiTree) -> Vec<bool> {
        let mut defer = vec![true; self.bundle.nodes.len()];
        for (i, node) in self.bundle.nodes.indexed().rev() {
            if !defer[i]
                || !(node.structural_branch || node.keyed_row)
                || !node.positional
                || !self
                    .initial_plan(i, tree)
                    .is_some_and(|plan| plan.deferrable)
            {
                defer[i] = false;
                if let Some(parent) = node.parent {
                    defer[parent] = false;
                }
            }
        }
        defer
    }

    pub(super) fn initial_plan(&self, index: usize, tree: &UiTree) -> Option<&InitialPlan> {
        let node = &self.bundle.nodes[index];
        let plan = node.initial.as_deref()?;
        let tables = &self.bundle.lifecycle.tables;
        if !node.plain_display()
            || self.bundle.sandbox.is_some()
            || !self.host.mods.is_empty()
            || self.bundle.lifecycle.attachments.sites.contains_key(&index)
            || self
                .bundle
                .lifecycle
                .structure
                .caller_styles
                .contains_key(&index)
            || self.bundle.lifecycle.queries.has_subscribers()
            || !self.bundle.virtual_windows.is_empty()
            || tables.pseudo_previews.contains_key(&node.node)
            || tables.transition_values.contains_key(&node.node)
            || tree.text_edit(node.node).is_some()
            || tree.animation_running(node.node)
        {
            return None;
        }
        if let Some((id, _)) = plan.skin {
            let skin = self.bundle.rom.skins.get(&id)?;
            let local =
                resolve_authored_pseudo(tree, node, PseudoState::empty(), PseudoState::empty());
            let pseudo =
                projected_pseudo_from(self, tree, node, false, local, LayoutDirection::Inherit);
            // A response or residual guard needs the ordinary tier evaluator.
            if !skin.row(&[], pseudo)?.is_empty() {
                return None;
            }
        }
        Some(plan)
    }
}
