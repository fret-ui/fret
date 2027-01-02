//! Local display bindings shared by keyed insertion and initial publication.
use super::super::{
    Property, dirty,
    inspection::{PublishedReads, SampleSlot},
};
use super::*;
use fret_core::NodeKind;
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
    // Lists and conditional calls require the ordinary ordered cascade.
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

impl Retained {
    // Ancestors can affect control targets through disabled or display. Captured
    // samples are accounted for by the caller, independently of the current plan.
    pub(in crate::runtime::mount) fn needs_control_readers(&self) -> bool {
        self.captures_control_properties()
            || self.initial.as_ref().is_none_or(|plan| plan.control_inputs)
    }

    // A linked display owns no per-instance descriptors. Only unguarded local
    // bindings enter a plan, so their lexical frame is always the current node's.
    pub(in crate::runtime::mount) fn props(&self) -> &[Property] {
        self.initial
            .as_ref()
            .map_or(&self.props, |plan| &plan.props)
    }

    pub(in crate::runtime::mount) fn prop_instance(&self, prop: &Property) -> usize {
        if self.initial.is_some() {
            self.instance
        } else {
            prop.instance
        }
    }

    // A caller can augment an already linked root. Presentation reload also
    // invalidates the old image's constant proofs. Detach just this occupant.
    pub(in crate::runtime::mount) fn detach_properties(&mut self) {
        if let Some(plan) = self.initial.take() {
            self.props = plan.props.to_vec();
            for prop in &mut self.props {
                prop.instance = self.instance;
            }
        }
    }
}

/// The resting tier is a fixed sequence of skin declarations followed by inline
/// declarations. The response table remains authoritative for non-resting states.
#[derive(Debug)]
pub(in crate::runtime::mount) struct InitialPlan {
    props: Box<[Property]>,
    pub(in crate::runtime::mount) dependencies: Box<[dirty::DisplayDependency]>,
    // A hint only. Another mount or a rebuilt index may number sites differently.
    pub(in crate::runtime::mount) reader_group: std::sync::atomic::AtomicU32,
    resting: OnceLock<Option<Box<Resting>>>,
    pub(super) skin: Option<(u32, u32)>,
    pub(super) declarations: Box<[Declaration]>,
    pub(super) inline_start: usize,
    pub(in crate::runtime::mount) deferrable: bool,
    pub(super) decorative: bool,
    control_inputs: bool,
    winners: Box<[usize]>,
}

const _: () = assert!(size_of::<InitialPlan>() <= 112);

#[derive(Debug)]
pub(super) struct Declaration {
    pub(super) local: Option<LocalLoad>,
    pub(super) binding: Binding,
    pub(super) capture: Capture,
    pub(super) key: SmolStr,
    pub(super) name: SmolStr,
    pub(super) slot: usize,
    pub(super) constant: Option<Constant>,
}

/// Exact register contract for a component parameter and optional field.
/// Relinking rebuilds this proof against the new image's type table.
#[derive(Debug, Clone, Copy)]
pub(super) struct LocalLoad {
    pub(super) source: vm::Source,
    pub(super) field: Option<(u16, u16)>,
    pub(super) result: u16,
}

impl LocalLoad {
    fn link(bundle: &FretBundle, id: u32) -> Option<Self> {
        use fret_loader::{DagOwnerKind, OP_FIELD_OR_TUPLE_GET, builtin_coarse_ty};
        let dag = bundle.dag(id)?;
        let &[OP_LOAD_PARAM, flags, lo, hi, 0, 0, 0, 0, ref tail @ ..] = dag.ops else {
            return None;
        };
        let slot = u16::from_le_bytes([lo, hi]);
        let ty = *dag.reg_types.first()?;
        let result = dag.result_ty;
        if dag.kind != DagOwnerKind::AppComponent
            || (ty | result) & NULLABLE_TYPE_BIT != 0
            || dag.source_type(OP_LOAD_PARAM, slot, 0)? != ty
        {
            return None;
        }
        let output = builtin_coarse_ty(result)? << 3;
        let field = match (tail, dag.reg_types) {
            ([], [_]) if ty == result && flags == output => None,
            ([OP_FIELD_OR_TUPLE_GET, mode, 0, 0, lo, hi, 0, 0], [_, out])
                if flags == 14 << 3
                    && *mode == output | 1
                    && *out == result
                    && bundle.nominal_kind(ty) == Some(NominalTypeKind::Struct) =>
            {
                let ordinal = u16::from_le_bytes([*lo, *hi]);
                let count = bundle.child_count(ty)?;
                if ordinal >= count || bundle.child_type(ty, ordinal)? != result {
                    return None;
                }
                Some((ordinal, count))
            }
            _ => return None,
        };
        Some(Self {
            source: vm::Source {
                dag_id: id,
                kind: dag.kind,
                owner: dag.owner,
                opcode: OP_LOAD_PARAM,
                a: slot,
                b: 0,
                ty,
            },
            field,
            result,
        })
    }
}

#[derive(Debug, Default)]
pub(super) struct Constant {
    pub(super) literal: OnceLock<Option<vm::Literal>>,
    pub(super) captured: OnceLock<Option<UiValue>>,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum InitialProjection {
    Static,
    DynamicSlots {
        text: Option<usize>,
        implicit_bg_hit: bool,
    },
    Cascade,
}

pub(super) struct Resting {
    pub(super) projection: InitialProjection,
    pub(super) style: NodeStyle,
    pub(super) text: Option<(NodeKind, u64)>,
    pub(super) metrics: fret_core::runtime::TextMetrics,
    pub(super) overrides: fret_core::runtime::LayoutNodeFlags,
    pub(super) hit: Option<fret_core::PointerFilter>,
    pub(super) selectable: bool,
    pub(super) hidden: Option<Option<bool>>,
    pub(super) dynamic: Vec<usize>,
    pub(super) slots: Option<Arc<[SampleSlot]>>,
}

impl std::fmt::Debug for Resting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resting")
            .field("dynamic", &self.dynamic)
            .finish_non_exhaustive()
    }
}

impl Declaration {
    // Track potential px producers once per linked plan. A mixed conditional
    // can still use the patch on its px arm. Unknown inputs need a runtime check.
    fn may_yield_px(&self, bundle: &FretBundle) -> bool {
        use crate::runtime::bundle::ConstantValue::Bits;
        use fret_loader::{
            LEN_TAG_PX, MAX_DAG_LEN, OP_CONSTRUCT_SIZE, OP_PURE_CLAMP, SIZE_FROM_LENGTH,
            TY_LENGTH_ID, TY_SIZE_SPEC_ID,
        };

        let Some(dag) = bundle.dag(self.binding.dag) else {
            return false;
        };
        let ops = dag.ops.as_chunks::<8>().0;
        let mut px = [false; MAX_DAG_LEN];
        for (i, (&[code, flags, al, ah, bl, bh, cl, ch], &ty)) in
            ops.iter().zip(dag.reg_types).enumerate()
        {
            if !matches!(ty, TY_LENGTH_ID | TY_SIZE_SPEC_ID) {
                continue;
            }
            let a = u16::from_le_bytes([al, ah]);
            let b = u16::from_le_bytes([bl, bh]);
            let c = u16::from_le_bytes([cl, ch]);
            px[i] = match code {
                OP_CONST_SCALAR => {
                    matches!(bundle.constant(dag.const_base + u32::from(a)).map(|v| v.value), Some(Bits(bits)) if bits >> 32 == u64::from(LEN_TAG_PX))
                }
                OP_CONSTRUCT_SIZE => flags & 7 == 1 && c == SIZE_FROM_LENGTH && px[a as usize],
                OP_PHI_MERGE | OP_SELECT => px[a as usize] || px[b as usize],
                OP_PURE_CLAMP if ty == TY_SIZE_SPEC_ID && flags & 7 == 7 => false,
                OP_PURE_ARITH | OP_PURE_CLAMP => [a, b, c]
                    .into_iter()
                    .enumerate()
                    .any(|(bit, reg)| flags & (1 << bit) != 0 && px[reg as usize]),
                _ => true,
            };
        }
        px[ops.len() - 1]
    }

    fn invariant(&self, mount: &MountedBundle) -> bool {
        let b = self.binding;
        if mount.bundle.pools.binding_units(b) != 0 {
            return false;
        }
        if self.constant.is_some() {
            return true;
        }
        // Percent and fr are retained sizing specifications. Never bake the
        // result of resolving them (or any environment-relative unit) to px.
        let bundle = &mount.bundle.program;
        matches!(b.key.builtin(), Some(BuiltinProp::W | BuiltinProp::H))
            && bundle.dag(b.dag).is_some_and(|d| {
                d.sources().len() == 0
                    && d.ops
                        .as_chunks::<8>()
                        .0
                        .iter()
                        .zip(d.reg_types)
                        .all(|(op, &ty)| {
                            matches!(op[0], OP_CONST_SCALAR | fret_loader::OP_CONSTRUCT_SIZE)
                                && dirty::unit_mask(bundle, d.const_base, op, ty, true) == 0
                        })
            })
    }
}

impl InitialPlan {
    pub(in crate::runtime::mount) fn props(&self) -> &[Property] {
        &self.props
    }

    pub(super) fn resting(&self) -> Option<&Resting> {
        self.resting.get()?.as_deref()
    }

    #[cfg(all(test, feature = "source"))]
    pub(in crate::runtime::mount) fn uses_dynamic_slots(&self) -> bool {
        matches!(
            self.resting().map(|base| base.projection),
            Some(InitialProjection::DynamicSlots { .. })
        )
    }

    pub(in crate::runtime::mount) fn spawn_values<'a>(
        &'a self,
        kind: &'a NodeKind,
    ) -> Option<(&'a NodeKind, &'a NodeStyle)> {
        #[cfg(all(test, feature = "source"))]
        if super::FORCE_CASCADE.get() {
            return None;
        }
        let base = self.resting()?;
        Some((
            base.text.as_ref().map_or(kind, |(text, _)| text),
            &base.style,
        ))
    }

    pub(in crate::runtime::mount) fn is_prepared(&self) -> bool {
        self.resting.get().is_some()
    }

    pub(in crate::runtime::mount) fn prepare(
        &self,
        mount: &MountedBundle,
        index: usize,
        tree: &UiTree,
        store: &DataStore,
    ) {
        let node = &mount.bundle.nodes[index];
        if node.plain_display() && mount.host.mods.is_empty() {
            self.resting
                .get_or_init(|| self.resolve(mount, node, tree, store).map(Box::new));
        }
    }

    fn resolve(
        &self,
        mount: &MountedBundle,
        node: &Retained,
        tree: &UiTree,
        store: &DataStore,
    ) -> Option<Resting> {
        use BuiltinProp::*;
        let mut dynamic = Vec::new();
        let mut text = None;
        for (i, d) in self.declarations.iter().enumerate() {
            let key = d.binding.key.builtin()?;
            // Only independent inline winners may move past the static pass.
            // Overlapping shorthands, logical borders, motion and other effects
            // keep the original declaration order through the linked evaluator.
            let independent = matches!(
                key,
                Text | Content | W | H | Bg | Color | Opacity | Hit | Selectable | A11y
            );
            if !independent
                && !matches!(
                    key,
                    Radius
                        | Pad
                        | PadX
                        | PadY
                        | PadStart
                        | PadEnd
                        | PadTop
                        | PadBottom
                        | Gap
                        | AlignX
                        | AlignY
                        | Align
                        | Wrap
                        | FontSize
                        | FontWeight
                        | TextAlign
                        | LineHeight
                        | Border
                        | BorderBottom
                        | BorderTop
                        | BoxShadow
                )
            {
                return None;
            }
            if matches!(key, Text | Content)
                && (text.replace(i).is_some() || !matches!(node.defaults.kind, NodeKind::Text(_)))
            {
                return None;
            }
            if !d.invariant(mount) {
                if !independent || i < self.inline_start || self.winners[d.slot] != i {
                    return None;
                }
                dynamic.push(i);
            }
        }
        if dynamic.len() == self.declarations.len() && !node.keyed_row {
            return None;
        }
        let capture = mount.host.inputs.capture_properties;
        let mut reads = ReadScratch::default();
        let mut projection = Projection::new(
            node,
            mount,
            tree,
            capture.then(Vec::new),
            None,
            &mut reads,
            pass::Mode::Project(None),
        );
        projection.staged_text = Some(None);
        let mut bytes = fret_core::runtime::FrameScratchBytes::default();
        let mut scratch = vm::Scratch::Detached(tree, &mut bytes);
        let mut input = Inputs::base(mount, store, Some(node.instance), None, None);
        input.cascade = Cascade::Resting;
        let mut slots = capture.then(|| (0..self.winners.len()).map(|_| None).collect::<Vec<_>>());
        let mut next = 0;
        for (i, d) in self.declarations.iter().enumerate() {
            if dynamic.get(next) == Some(&i) {
                if let Some(slots) = &mut slots {
                    slots[d.slot] = Some(SampleSlot::Dynamic(next));
                }
                next += 1;
                continue;
            }
            projection.property_origin = if i < self.inline_start {
                StyleOrigin::Skin
            } else {
                StyleOrigin::Inline
            };
            projection
                .bind(
                    &mount.bundle.program,
                    (d.binding, d.capture, Some(d)),
                    &input,
                    node,
                    &mut scratch,
                )
                .ok()?;
            if let Some(slots) = &mut slots {
                let mut sample = projection.properties.as_mut()?.pop()?;
                sample.published.reads = PublishedReads::Local(if i < self.inline_start {
                    self.skin?.1
                } else {
                    d.binding.dag
                });
                slots[d.slot] = Some(SampleSlot::Static(sample));
            }
        }
        // A rejected speculative projection must leave diagnostics, deferred
        // lengths and tree-local typography to ordinary publication.
        if projection.typography.overrides.intersects(
            fret_core::runtime::LayoutNodeFlags::OVERRIDE_FONT_FAMILY
                | fret_core::runtime::LayoutNodeFlags::OVERRIDE_LANG,
        ) || projection.faults.count != 0
            || !projection.computed.is_empty()
            || !projection.typography.names_published()
        {
            return None;
        }
        let dynamic_text = text.and_then(|slot| dynamic.iter().position(|&i| i == slot));
        let text = match projection.staged_text.take()? {
            Some(StagedEditorText::Public(value)) => {
                let hash = blake3_64(value.as_bytes());
                Some((NodeKind::Text(value), hash))
            }
            None if text.is_none() || dynamic_text.is_some() => None,
            _ => return None,
        };
        // Complete hit and focus policy before spawning only when no dynamic
        // declaration can change it. Dynamic bg with implicit hit keeps the fast
        // path whenever the resting base remains transparent (so both fast patch
        // and fallback cascade start from IgnoreSelf).
        let implicit_bg_hit = projection.hit.is_none()
            && projection.style.pointer_filter == fret_core::PointerFilter::IgnoreSelf
            && !projection.selectable
            && dynamic
                .iter()
                .any(|&i| self.declarations[i].binding.key.builtin() == Some(Bg));
        let projection_kind = if projection.style.w
            == Some(fret_core::layout::AxisSizing::SplitLead)
            || projection.style.display_mode == fret_core::layout::DisplayMode::None
            || projection
                .style
                .decoration
                .as_ref()
                .is_some_and(|d| d.gradient.is_some())
            || (implicit_bg_hit && projection.style.background.a > 0.0)
            || dynamic.iter().any(|&i| {
                let d = &self.declarations[i];
                d.capture != Capture::Plain
                    || match d.binding.key.builtin() {
                        Some(W | H) => !d.may_yield_px(&mount.bundle.program),
                        Some(Text | Content | Opacity | Color | Bg) => false,
                        _ => true,
                    }
            }) {
            InitialProjection::Cascade
        } else {
            projection.complete_style(matches!(node.defaults.kind, NodeKind::Text(_)));
            if dynamic.is_empty() {
                InitialProjection::Static
            } else {
                InitialProjection::DynamicSlots {
                    text: dynamic_text,
                    implicit_bg_hit,
                }
            }
        };
        Some(Resting {
            projection: projection_kind,
            style: projection.style,
            text,
            metrics: projection.typography.metrics,
            overrides: projection.typography.overrides,
            hit: projection.hit,
            selectable: projection.selectable,
            hidden: projection.semantics.hidden,
            dynamic,
            slots: match slots {
                Some(slots) => Some(slots.into_iter().collect::<Option<Arc<[_]>>>()?),
                None => None,
            },
        })
    }

    pub(in crate::runtime::mount) fn names(&self) -> impl Iterator<Item = &str> {
        self.winners
            .iter()
            .map(|&i| self.declarations[i].key.as_str())
    }

    // Presentation edits retain binding sites, but can relocate ink handles
    // and change constant proofs. Rebuild both from the newly published image.
    pub(in crate::runtime::mount) fn relink(
        &self,
        mount: &MountedBundle,
        tag: &str,
    ) -> Option<Arc<Self>> {
        let mut props = self.props.to_vec();
        for prop in &mut props {
            prop.binding = prop.binding.relinked(mount)?;
        }
        Self::link(mount, tag, &mut props)
    }

    pub(in crate::runtime::mount) fn link(
        mount: &MountedBundle,
        tag: &str,
        props: &mut Vec<Property>,
    ) -> Option<Arc<Self>> {
        // Sandbox admission inspects the owned declarations directly.
        if mount.bundle.sandbox.is_some()
            || !matches!(tag, "row" | "col" | "frame" | "stack" | "text")
        {
            return None;
        }
        let bundle = &mount.bundle.program;
        let mut declarations = Vec::with_capacity(props.len());
        let mut skin = None;
        let link = |binding: Binding, capture| {
            let name = binding.property_name(bundle)?;
            let dag = bundle.dag(binding.dag)?;
            let key = binding.key.builtin()?;
            if !key.accepts_binding(tag, None, dag.result_ty, dag.ops) {
                return None;
            }
            Some(Declaration {
                local: LocalLoad::link(bundle, binding.dag),
                binding,
                capture,
                key: property_key(tag, name),
                name: name.into(),
                slot: 0,
                constant: bundle.constant_dag(binding.dag).then(Constant::default),
            })
        };
        let mut dependencies = Vec::new();
        let mut units = 0;
        for (index, prop) in props.iter().enumerate() {
            if !mount.display_prop_admissible(prop) {
                return None;
            }
            // Admission already excludes guards, split lets and pooled tokens.
            // Even constant skins and properties with implicit effects still link.
            use BuiltinProp::*;
            let b = prop.binding;
            if !matches!(
                b.key.builtin(),
                Some(
                    Text | Content
                        | W
                        | H
                        | Bg
                        | Color
                        | Opacity
                        | Hit
                        | Selectable
                        | A11y
                        | Radius
                        | Pad
                        | PadX
                        | PadY
                        | PadStart
                        | PadEnd
                        | PadTop
                        | PadBottom
                        | Gap
                        | AlignX
                        | AlignY
                        | Align
                        | Wrap
                        | FontSize
                        | FontWeight
                        | TextAlign
                        | LineHeight
                        | Border
                        | BorderBottom
                        | BorderTop
                        | BoxShadow
                )
            ) {
                // Implicit effects (including skins) still use the full linker.
                dependencies.push(dirty::DisplayDependency::Property(
                    u16::try_from(index).ok()?,
                ));
            } else {
                units |= mount.bundle.pools.binding_units(b);
                if !bundle.constant_dag(b.dag) {
                    let dag = bundle.dag(b.dag)?;
                    for (op, &ty) in dag.ops.as_chunks::<8>().0.iter().zip(dag.reg_types) {
                        units |= dirty::unit_mask(bundle, dag.const_base, op, ty, false);
                    }
                    for source in dag.sources() {
                        if !matches!(
                            source.opcode,
                            OP_LOAD_PARAM
                                | fret_loader::OP_LOAD_EXTERN
                                | fret_loader::OP_LOAD_CONTEXT
                                | fret_loader::OP_LOAD_STATE
                        ) {
                            return None;
                        }
                        let input = dirty::DisplayDependency::Input(source.opcode, source.a);
                        if !dependencies.contains(&input) {
                            dependencies.push(input);
                        }
                    }
                }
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
        for prop in props.iter() {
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
        // All plan properties are local to the instantiating frame.
        for prop in props.iter_mut() {
            prop.instance = 0;
        }
        Some(Arc::new(Self {
            reader_group: std::sync::atomic::AtomicU32::new(u32::MAX),
            resting: OnceLock::new(),
            control_inputs: props.iter().any(|p| {
                matches!(
                    p.binding.property_name(bundle),
                    Some("disabled" | "display")
                )
            }),
            props: std::mem::take(props).into_boxed_slice(),
            dependencies: {
                if units != 0 {
                    dependencies.push(dirty::DisplayDependency::Units(units));
                }
                dependencies.into_boxed_slice()
            },
            winners: winners.into_boxed_slice(),
            skin,
            declarations: declarations.into_boxed_slice(),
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
            || (!self.bundle.lifecycle.attachments.sites.is_empty()
                && self.bundle.lifecycle.attachments.sites.contains_key(&index))
            || (!self.bundle.lifecycle.structure.caller_styles.is_empty()
                && self
                    .bundle
                    .lifecycle
                    .structure
                    .caller_styles
                    .contains_key(&index))
            || self.bundle.lifecycle.queries.has_subscribers()
            || !self.bundle.virtual_windows.is_empty()
            || (!tables.pseudo_previews.is_empty()
                && tables.pseudo_previews.contains_key(&node.node))
            || (!tables.transition_values.is_empty()
                && tables.transition_values.contains_key(&node.node))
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

#[cfg(all(test, feature = "source"))]
#[test]
fn local_field_matches_vm_faults_and_borrows_valid_values_without_allocating() {
    use crate::runtime::mount::BundleMountOptions;
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
struct Entry { id: Int, title: String }
extern readonly items: List<Entry>
component Label(entry: Entry) { text(entry.title) }
export component Main() { col { for n in items key n.id { Label(entry: n) } } }
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("items");
    let valid = UiValue::from(vec![UiValue::I64(1), "ok".into()]);
    assert!(store.set(path, UiValue::from(vec![valid])));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[path]),
        )
        .unwrap();
    let (index, node) = mount
        .bundle
        .nodes
        .indexed()
        .find(|(_, n)| n.tag == "text")
        .unwrap();
    let frame = node.instance;
    let plan = node.initial.as_ref().unwrap();
    assert!(plan.uses_dynamic_slots());
    let load = plan.declarations[0].local.unwrap();
    let dag = load.source.dag_id;
    let input = Inputs::base(&mount, &store, Some(frame), Some(index), Some(&tree));
    let measured = allocation_counter::measure(|| {
        for _ in 0..64 {
            assert_eq!(
                input.local_value(
                    load,
                    |v| matches!(v.as_text(), Some(vm::Text::Shared(t)) if t.as_ref() == "ok")
                ),
                Some(true)
            );
        }
    });
    assert_eq!(measured.count_total, 0);
    for invalid in [
        UiValue::Null,
        UiValue::from(vec![UiValue::I64(1)]),
        UiValue::from(vec![UiValue::I64(1), UiValue::Null]),
        UiValue::from(vec![UiValue::I64(1), UiValue::Bool(true)]),
        UiValue::from(vec![UiValue::I64(1), "ok".into(), UiValue::Null]),
    ] {
        mount.bundle.instances[frame]
            .parameters
            .insert(load.source.a, invalid);
        let input = Inputs::base(&mount, &store, Some(frame), Some(index), Some(&tree));
        assert!(input.local_value(load, |_| ()).is_none());
        let expected = vm::evaluate_with(&bundle, dag, &input, &mut tree, |_, _| ());
        assert!(expected.is_err());
        assert_eq!(
            input.evaluate_display(dag, Some(load), &mut tree, |_, _| ()),
            expected
        );
    }
}

#[cfg(all(test, feature = "source"))]
#[test]
fn dynamic_bg_with_implicit_hit_uses_initial_patch_and_toggles_pointer_filter() {
    use crate::runtime::mount::BundleMountOptions;
    use fret_core::PointerFilter;
    use fret_render::Color;

    let transparent = Color::from_srgb8(0, 0, 0, 0);
    let opaque = Color::from_srgb8(40, 120, 220, 255);

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
struct Badge { id: Int, tint: Color }
extern readonly items: List<Badge>
component Avatar(badge: Badge) {
    text("A", w: 24px, h: 24px, bg: badge.tint)
}
export component Main() {
    col &list {
        for badge in items key badge.id {
            Avatar(badge: badge)
        }
    }
}
"#,
    )
    .unwrap();

    let encode = |rows: &[(i64, Color)]| {
        UiValue::from(
            rows.iter()
                .map(|&(id, color)| UiValue::from(vec![UiValue::I64(id), UiValue::Color(color)]))
                .collect::<Vec<_>>(),
        )
    };

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let items = store.path("items");
    assert!(store.set(items, encode(&[(1, transparent), (2, opaque)])));
    let externs = [items];
    let options = BundleMountOptions::default()
        .with_extern_paths(&externs)
        .with(|o| o.capture_properties = true);
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();

    let list = mount.named_node("list").unwrap();
    let children = tree.children(list).to_vec();
    assert_eq!(children.len(), 2);

    let first_plan = mount.bundle.nodes[mount.node_index(children[0]).unwrap()]
        .initial
        .as_ref()
        .unwrap();
    assert!(
        first_plan.uses_dynamic_slots(),
        "dynamic bg with implicit hit should stay on DynamicSlots InitialPatch",
    );
    assert_eq!(
        tree.style(children[0]).unwrap().pointer_filter,
        PointerFilter::IgnoreSelf,
    );
    assert_eq!(
        tree.style(children[1]).unwrap().pointer_filter,
        PointerFilter::Pass,
    );

    // Verify exact parity with forced cascade on cold mount.
    let mut cascade_tree = UiTree::new();
    super::FORCE_CASCADE.set(true);
    let cascade = bundle
        .mount("Main", &mut cascade_tree, &mut store, options)
        .unwrap();
    super::FORCE_CASCADE.set(false);
    let cascade_children = cascade_tree.children(cascade.named_node("list").unwrap());
    assert_eq!(
        tree.style(children[0]),
        cascade_tree.style(cascade_children[0])
    );
    assert_eq!(
        tree.style(children[1]),
        cascade_tree.style(cascade_children[1])
    );

    // Incremental toggle between transparent and opaque must flip pointer_filter both ways.
    assert!(store.set(items, encode(&[(1, opaque), (2, transparent)])));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.style(children[0]).unwrap().pointer_filter,
        PointerFilter::Pass,
    );
    assert_eq!(
        tree.style(children[1]).unwrap().pointer_filter,
        PointerFilter::IgnoreSelf,
    );

    // Newly inserted keyed rows must also compute implicit hit cleanly via InitialPatch.
    assert!(store.set(
        items,
        encode(&[(1, opaque), (2, transparent), (3, opaque), (4, transparent)])
    ));
    mount.flush(&mut tree, &mut store).unwrap();
    let updated = tree.children(list);
    assert_eq!(updated.len(), 4);
    assert_eq!(
        tree.style(updated[2]).unwrap().pointer_filter,
        PointerFilter::Pass,
    );
    assert_eq!(
        tree.style(updated[3]).unwrap().pointer_filter,
        PointerFilter::IgnoreSelf,
    );

    // Negative safety check: a skin with static opaque bg overridden by inline dynamic bg
    // must safely fall back to Cascade and still yield IgnoreSelf when inline bg is transparent.
    let skinned = FretBundle::compile_single_module(
        r#"@fret(1)
skin OpaqueBase { bg: #334455 }
extern readonly tint: Color
export component Main() {
    text &badge("A", skin: OpaqueBase, w: 24px, h: 24px, bg: tint)
}
"#,
    )
    .unwrap();
    let (mut skin_tree, mut skin_store) = (UiTree::new(), DataStore::new());
    let tint = skin_store.path("tint");
    assert!(skin_store.set(tint, UiValue::Color(transparent)));
    let skin_mount = skinned
        .mount(
            "Main",
            &mut skin_tree,
            &mut skin_store,
            BundleMountOptions::default().with_extern_paths(&[tint]),
        )
        .unwrap();
    let badge = skin_mount.named_node("badge").unwrap();
    let badge_plan = skin_mount.bundle.nodes[skin_mount.node_index(badge).unwrap()]
        .initial
        .as_ref()
        .unwrap();
    assert!(!badge_plan.uses_dynamic_slots());
    assert_eq!(
        skin_tree.style(badge).unwrap().pointer_filter,
        PointerFilter::IgnoreSelf,
    );
}
