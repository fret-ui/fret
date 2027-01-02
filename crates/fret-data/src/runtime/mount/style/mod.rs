//! Projection of verified expression results into the retained presentation.

mod computed;
mod direct;
mod display;
pub(in crate::runtime::mount) use display::InitialPlan;
mod media;
pub(in crate::runtime::mount) use direct::{Capture, DirectPlan};
mod pass;
mod props;
pub(in crate::runtime::mount) use props::PropKey;
mod semantics;
mod text_reveal;
mod theme_selection;

use fret_core::{
    Direction, ModFrameUsage, NodeId, NodeStyle, PseudoState, Transform2d, UiTree,
    layout::LayoutDirection, text::TextEditConfig,
};
use fret_loader::{
    NULLABLE_TYPE_BIT, NominalTypeKind, OP_CONST_SCALAR, OP_HAS_SLOT, OP_IS_PROVIDED,
    OP_LOAD_CONTAINER, OP_LOAD_CONTEXT, OP_LOAD_EXTERN, OP_LOAD_I18N, OP_LOAD_PARAM,
    OP_LOAD_PSEUDO_STATE, OP_LOAD_SCROLL_CAN_SCROLL, OP_LOAD_SCROLL_PROGRESS, OP_LOAD_STATE,
    OP_LOAD_TOKEN, TY_NULL_LITERAL, TY_U64_ID, blake3_64,
};

use crate::{PathPrivacy, UiValue};

use self::{computed::ComputedLengths, media::MediaProjection, text_reveal::TextReveal};
use super::{
    Binding, BundleError, DataStore, FretBundle, ModLayer, MountedBundle, Retained,
    inspection::{
        ControlProperty, PropertyReads, PropertySample, ReadPool, ReadScratch, StyleOrigin,
    },
    material, motion, pools, rom,
    scroll_queries::ScrollSample,
    typography, vm,
};

pub(super) use computed::{ComputedStyle, PixelUnits, with_relative_program};
pub(super) use pass::{PreparedNode, SkinCascade};
pub(super) use props::{
    container_layout, enum_value, is_query_layout, node_key, number, primitive, property_key,
    property_matches, spacer_parent_horizontal, text_editor_config, validate_override, variant,
};

/// A recoverable failure while projecting an authored style binding.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LowerFault {
    node: NodeId,
    property: smol_str::SmolStr,
    kind: LowerFaultKind,
}

impl LowerFault {
    /// Node targeted at publication time. It may since have been removed.
    pub fn node(&self) -> NodeId {
        self.node
    }
    /// Authored property name. Values are never captured.
    pub fn property(&self) -> &str {
        &self.property
    }
    /// Reason the runtime used a fallback.
    pub fn kind(&self) -> LowerFaultKind {
        self.kind
    }
}

/// Reason a style binding could not be lowered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LowerFaultKind {
    /// The expression failed before producing a value.
    Vm(crate::expr::EvalFault),
    /// A non-null value could not be projected to an axis size.
    InvalidSize,
    /// A non-null length could not be represented by the node's style.
    InvalidLength,
}

pub(super) struct LowerFaults {
    samples: Vec<LowerFault>,
    count: u64,
    limit: usize,
}

impl Default for LowerFaults {
    fn default() -> Self {
        Self {
            samples: Vec::new(),
            count: 0,
            limit: Self::LIMIT,
        }
    }
}

impl LowerFaults {
    const LIMIT: usize = 64;

    fn pending(&self, inspect_only: bool) -> Self {
        Self {
            limit: if inspect_only {
                0
            } else {
                self.limit - self.samples.len()
            },
            ..Self::default()
        }
    }

    #[cold]
    fn record(&mut self, node: NodeId, property: &str, kind: LowerFaultKind) {
        self.count = self.count.saturating_add(1);
        if self.samples.len() < self.limit {
            self.samples.push(LowerFault {
                node,
                property: property.into(),
                kind,
            });
        }
    }

    pub(super) fn guard(&mut self, node: NodeId, fault: vm::VmFault) {
        self.record(node, "when", LowerFaultKind::Vm(fault.into()));
    }

    fn vm<T>(&mut self, node: NodeId, name: &str, result: vm::VmResult<T>) -> Option<T> {
        result
            .inspect_err(|fault| self.record(node, name, LowerFaultKind::Vm((*fault).into())))
            .ok()
    }

    // Only committed projections contribute diagnostics. Inspections and
    // abandoned reload preparations leave the live mount untouched.
    fn append(&mut self, pending: Self) {
        if pending.count != 0 {
            self.count = self.count.saturating_add(pending.count);
            self.samples.extend(
                pending
                    .samples
                    .into_iter()
                    .take(self.limit - self.samples.len()),
            );
        }
    }
}

impl MountedBundle {
    /// The first 64 style lowering failures since the last clear.
    pub fn lower_faults(&self) -> &[LowerFault] {
        &self.host.lower_faults.samples
    }

    /// Total failures since the last clear, including those beyond the sample limit.
    pub fn lower_fault_count(&self) -> u64 {
        self.host.lower_faults.count
    }

    /// Discards all samples and resets the total failure count.
    pub fn clear_lower_faults(&mut self) {
        self.host.lower_faults.samples.clear();
        self.host.lower_faults.count = 0;
    }

    // Stored factors are relative to the surface. This keeps the display density
    // live even for nodes with no direct environment dependencies.
    pub(super) fn hud_factor(&self, index: Option<usize>) -> f32 {
        hud_factor_in(&self.bundle.nodes, self.bundle.root_style.scale, index)
    }

    pub(super) fn hud_density(
        &self,
        index: Option<usize>,
        env: Option<crate::SurfaceEnvironment>,
    ) -> vm::UnitScale {
        vm::UnitScale::new(env, self.hud_factor(index))
    }

    pub(super) fn scale_provider(&self, start: Option<usize>) -> Option<usize> {
        scale_provider_in(&self.bundle.nodes, start)
    }

    pub(super) fn nearest_theme_index(&self, start: Option<usize>) -> Option<usize> {
        std::iter::successors(start, |&index| self.bundle.nodes[index].theme_parent)
            .find(|&index| self.bundle.nodes[index].has_lexical_style())
    }
}

#[derive(Clone, Copy)]
pub(super) struct Image<'a> {
    pub(super) bundle: &'a FretBundle,
    pub(super) rom: &'a rom::Templates,
    pub(super) pools: &'a pools::Pools,
}

#[derive(Clone, Copy)]
pub(super) struct Inputs<'a> {
    pub(super) mount: &'a MountedBundle,
    image: Image<'a>,
    store: &'a DataStore,
    instance: Option<usize>,
    node: Option<usize>,
    hud_factor: f32,
    pub(super) layer: Option<&'a ModLayer>,
    /// Scoped to a single metric evaluation, including only executed VM arms.
    pub(super) mod_token_read: Option<&'a std::cell::Cell<bool>>,
    pseudo: PseudoBits,
    rtl: bool,
    environment: Option<crate::SurfaceEnvironment>,
    reduced_motion: bool,
    probe: Option<&'a super::ports::ProbeValues>,
    propagate_computed_faults: bool,
    skin_params: Option<&'a [(u16, UiValue)]>,
    skin: Option<&'a rom::Skin>,
    skin_part: Option<u32>,
    pseudo_subject: Option<usize>,
    watch_owner: Option<super::attachments::WatchOwner>,
    cascade: Cascade,
    inherited_tier: u16,
    container: [Option<f32>; 2],
    scroll: ScrollSample,
    scroll_values: Option<(&'a super::scroll_queries::Values, u64)>,
    reuse_scroll_values: bool,
    default_root_font_size: bool,
    viewport_override: Option<fret_core::layout::ViewportMetrics>,
    override_guards: Option<&'a std::collections::BTreeMap<u32, rom::OverrideGuard>>,
    pub(super) allow_secret: bool,
}

const LAYERS: [Cascade; 4] = [
    Cascade::Resting,
    Cascade::Response(1),
    Cascade::Response(2),
    Cascade::Response(3),
];
impl Cascade {
    fn includes(self, tier: u16) -> bool {
        self == Self::All
            || self
                == if tier == 0 {
                    Self::Resting
                } else {
                    Self::Response(tier)
                }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cascade {
    All,
    Resting,
    Response(u16),
}

pub(super) fn layout_direction(tree: &UiTree, node: NodeId) -> Direction {
    tree.resolved_layout_direction(node)
}

impl<'a> Inputs<'a> {
    pub(super) fn app(
        mount: &'a MountedBundle,
        store: &'a DataStore,
        instance: Option<usize>,
        node: Option<usize>,
        tree: Option<&UiTree>,
    ) -> Self {
        let mut input = Self::base(mount, store, instance, node, tree);
        if let Some((tree, retained)) =
            tree.zip(node.and_then(|index| mount.bundle.nodes.get(index)))
        {
            input.pseudo = projected_pseudo(mount, tree, retained, false);
        }
        input
    }

    fn base(
        mount: &'a MountedBundle,
        store: &'a DataStore,
        instance: Option<usize>,
        node: Option<usize>,
        tree: Option<&UiTree>,
    ) -> Self {
        let retained = node.and_then(|index| mount.bundle.nodes.get(index));
        let rtl = tree.is_some_and(|tree| {
            layout_direction(tree, retained.map_or(mount.bundle.root, |node| node.node)).is_rtl()
        });
        let reduced_motion = tree.is_some_and(UiTree::reduced_motion);
        Self {
            mount,
            image: mount.style_image(),
            store,
            instance,
            node,
            hud_factor: mount.hud_factor(node),
            layer: None,
            mod_token_read: None,
            pseudo: PseudoBits::default(),
            rtl,
            environment: mount.host.environment,
            reduced_motion,
            probe: None,
            propagate_computed_faults: false,
            skin_params: None,
            skin: None,
            skin_part: None,
            pseudo_subject: None,
            watch_owner: None,
            cascade: Cascade::All,
            inherited_tier: 0,
            default_root_font_size: false,
            viewport_override: None,
            override_guards: None,
            allow_secret: false,
            scroll: ScrollSample::default(),
            scroll_values: None,
            reuse_scroll_values: false,
            container: node
                .filter(|_| retained.is_some())
                .zip(tree)
                .map_or([None; 2], |(index, tree)| mount.query_extents(index, tree)),
        }
    }

    pub(super) fn with_loop_params(mut self, params: &'a [(u16, UiValue)]) -> Self {
        self.skin_params = Some(params);
        self
    }

    pub(super) fn with_structure_inputs(
        mut self,
        environment: Option<crate::SurfaceEnvironment>,
        probe: Option<&'a super::ports::ProbeValues>,
    ) -> Self {
        self.environment = environment;
        self.probe = probe;
        self
    }

    pub(super) fn with_default_root_font_size(mut self) -> Self {
        self.default_root_font_size = true;
        self
    }

    pub(super) fn with_viewport(mut self, viewport: fret_core::layout::ViewportMetrics) -> Self {
        self.viewport_override = Some(viewport);
        self
    }

    fn with_mod(mut self, layer: &'a ModLayer) -> Self {
        self.layer = Some(layer);
        self
    }

    pub(super) fn image(&self) -> (&'a FretBundle, &'a rom::Templates) {
        self.layer
            .map_or((self.image.bundle, self.image.rom), |layer| {
                (&layer.bundle, &layer.rom)
            })
    }

    pub(super) fn store(&self) -> &'a DataStore {
        self.store
    }

    fn evaluate_display<R>(
        &self,
        dag: u32,
        local: Option<display::LocalLoad>,
        tree: &mut UiTree,
        mut apply: impl FnMut(vm::ValueRef<'_>, &mut UiTree) -> R,
    ) -> vm::VmResult<R> {
        if let Some(load) = local
            && load.source.dag_id == dag
            && let Some(result) = self.local_value(load, |value| apply(value, tree))
        {
            return Ok(result);
        }
        vm::evaluate_with(self.image.bundle, dag, self, tree, |view, tree| {
            apply(view.value(), tree)
        })
    }

    // Keep lexical lookup, backing channels and privacy in the VM adapter.
    // Object fields use host decoding even in a stored parameter.
    fn local_value<R>(
        &self,
        load: display::LocalLoad,
        apply: impl FnOnce(vm::ValueRef<'_>) -> R,
    ) -> Option<R> {
        use vm::VmInputs;
        if self.sandbox_limits().is_some()
            || !self.mount.host.mods.is_empty()
            || self.layer.is_some()
            || self.allow_secret
            || self.scroll_values.is_some()
        {
            return None;
        }
        let input = self.load(load.source)?;
        if input.ty != load.source.ty {
            return None;
        }
        let (mut stored, mut value) = match input.value {
            vm::Input::Stored(value) => (true, value),
            vm::Input::Ui(value) => (false, value),
            _ => return None,
        };
        if let Some((ordinal, count)) = load.field {
            let index = usize::from(ordinal);
            value = match value {
                UiValue::List(items) if items.len() == usize::from(count) => items.get(index)?,
                UiValue::Object(_) => {
                    stored = false;
                    self.record_field(input.ty, value, index)?
                }
                _ => return None,
            };
        }
        if matches!(value, UiValue::Null) {
            return None;
        }
        #[cfg(all(test, feature = "source"))]
        let apply = |value: vm::ValueRef<'_>| {
            LOCAL_LOADS.update(|mut counts| {
                counts[usize::from(load.field.is_some())] += 1;
                counts
            });
            apply(value)
        };
        if stored {
            vm::with_stored_value(self.image.bundle, self, load.result, value, apply).ok()
        } else {
            vm::with_ui_value(self.image.bundle, self, load.result, value, apply)
        }
    }

    /// Replays previously evaluated public values in scroll-only publication.
    pub(super) fn evaluate_style<R>(
        &self,
        bundle: &FretBundle,
        id: u32,
        tree: &mut vm::Scratch<'_>,
        apply: impl FnOnce(vm::ValueRef<'_>, &mut vm::Scratch<'_>) -> R,
    ) -> vm::VmResult<R> {
        self.evaluate_projected(bundle, id, tree, apply)
    }
    fn evaluate_projected<R>(
        &self,
        bundle: &FretBundle,
        id: u32,
        tree: &mut vm::Scratch<'_>,
        apply: impl FnOnce(vm::ValueRef<'_>, &mut vm::Scratch<'_>) -> R,
    ) -> vm::VmResult<R> {
        let cached = self
            .scroll_values
            .zip(bundle.dag(id))
            .filter(|_| self.layer.is_none() && self.skin.is_none() && !self.allow_secret);
        let Some(((values, generation), dag)) = cached else {
            return vm::evaluate_in_with(bundle, id, self, tree, |view, tree| {
                apply(view.value(), tree)
            });
        };
        let site = super::scroll_queries::Site {
            instance: self.instance,
            node: self.node,
            dag: id,
            pseudo: self.pseudo,
            rtl: self.rtl,
        };
        if self.reuse_scroll_values
            && let Some(sample) = values.sampled(site, generation, dag.scroll_fields(), self.scroll)
        {
            return vm::with_stored_value(bundle, self, dag.result_ty, &sample, |value| {
                apply(value, tree)
            });
        }
        let result = vm::evaluate_in_with(bundle, id, self, tree, |view, tree| {
            let value = view.value();
            values.record(site, generation, self.scroll, value, tree);
            apply(value, tree)
        });
        if result.is_err() {
            values.invalidate(site);
        }
        result
    }

    fn handle(&self, value: vm::ValueRef<'_>) -> Option<NodeId> {
        self.mount.scoped_handle(self.instance?, value.as_u64()?)
    }

    fn handles(&self, value: vm::ValueRef<'_>) -> smallvec::SmallVec<[NodeId; 2]> {
        if let Some(node) = self.handle(value) {
            return smallvec::smallvec![node];
        }
        let mut out = smallvec::SmallVec::new();
        if value.is_list_or_tuple()
            && let Some(len) = value.len()
        {
            for index in 0..len {
                if let Some(item) = value.field(index)
                    && let Some(node) = self.handle(item)
                {
                    out.push(node);
                }
            }
        }
        out
    }

    pub(super) fn record_field_names(&self, ty: u16) -> Option<&[smol_str::SmolStr]> {
        let local = ty & !fret_loader::NULLABLE_TYPE_BIT;
        let host = match self.layer {
            Some(layer) => *layer.mod_to_host_types.get(&local)?,
            None => local,
        };
        self.mount
            .bundle
            .record_fields
            .get(&host)
            .map(Vec::as_slice)
    }

    pub(super) fn motion_units(&self) -> (vm::UnitScale, f32) {
        let positive = |value: f32, default| {
            if value.is_finite() && value > 0.0 {
                value
            } else {
                default
            }
        };
        (
            vm::UnitScale::new(self.environment, self.hud_factor),
            self.environment
                .map_or(16., |env| positive(env.viewport.root_font_size(), 16.)),
        )
    }

    pub(super) fn token(
        &self,
        schema: u16,
        slot: u16,
    ) -> Option<(pools::ResolvedToken<'a>, &'a FretBundle, &'a pools::Pools)> {
        let (schema, slot) = if let Some(layer) = self.layer {
            if schema != 2 {
                return Some((
                    pools::TokenValue::Packed(layer.pools.value(schema, slot, None)?),
                    &layer.bundle,
                    &layer.pools,
                ));
            }
            *layer.imports.get(&slot)?
        } else {
            (schema, slot)
        };
        self.mount
            .cascaded_token(self.image, self.node, &mut (schema, slot))
    }
}

impl MountedBundle {
    pub(super) fn cascaded_token<'a>(
        &'a self,
        image: Image<'a>,
        mut index: Option<usize>,
        address: &mut pools::Address,
    ) -> Option<(pools::ResolvedToken<'a>, &'a FretBundle, &'a pools::Pools)> {
        while let Some(node) = index.and_then(|index| self.bundle.nodes.get(index)) {
            for &name in node.themes.iter().rev() {
                for layer in self.host.mods.iter().rev().filter(|layer| layer.active) {
                    if let Some(theme) = layer.pools.themes.get(&name)
                        && let Some(value) = theme.values.iter().find_map(|(local, token)| {
                            (theme.schema == 2 && layer.imports.get(local) == Some(address))
                                .then_some(*token)
                        })
                    {
                        return Some((
                            pools::TokenValue::Packed(value),
                            &layer.bundle,
                            &layer.pools,
                        ));
                    }
                }
                if let Some(value) = image.pools.theme_layer(name, address) {
                    return Some((pools::TokenValue::Packed(value), image.bundle, image.pools));
                }
            }
            index = node.theme_parent;
        }
        let token = image.pools.resolve_root_token(
            &self.bundle.inherited_row_themes,
            self.root_style(),
            address,
        )?;
        Some((token, image.bundle, image.pools))
    }
}

impl Inputs<'_> {
    pub(in crate::runtime::mount) fn environment_reduces_motion(&self) -> bool {
        self.environment
            .is_some_and(|env| env.reduced_motion == Some(true))
    }

    pub(super) fn flip_namespace(&self, node: &Retained) -> Option<u64> {
        let own_scope = self.mount.bundle.instances.get(self.instance?)?.state_scope;
        let own_id = self
            .mount
            .bundle
            .instances
            .get(own_scope)?
            .identity
            .streaming;
        // A component that wraps its own controller always owns its FLIP namespace.
        if node.wrapped_symbol.is_some() {
            return Some(own_id);
        }
        let mut has_own_part = node.part_name.is_some();
        let mut cursor = node.parent;
        while let Some(parent_idx) = cursor {
            let parent = self.mount.bundle.nodes.get(parent_idx)?;
            let parent_scope = self
                .mount
                .bundle
                .instances
                .get(parent.instance)?
                .state_scope;
            if parent_scope == own_scope {
                if parent.wrapped_symbol.is_some() {
                    return Some(own_id);
                }
                has_own_part |= parent.part_name.is_some();
                cursor = parent.parent;
            } else {
                break;
            }
        }
        if !has_own_part {
            return Some(own_id);
        }
        let mut boundary = None;
        while let Some(parent_idx) = cursor {
            let parent = self.mount.bundle.nodes.get(parent_idx)?;
            if let Some(spec) = parent
                .tag_spec(self.mount)
                .filter(|spec| spec.is_part_boundary())
            {
                boundary = Some((parent, spec));
                break;
            }
            // Arbitrary content mounted inside a controller's panel/content/body slot is
            // never a sibling trigger/item of that controller.
            if matches!(
                parent.part_name.as_deref(),
                Some("content" | "panel" | "body")
            ) {
                return Some(own_id);
            }
            cursor = parent.parent;
        }
        if let Some((parent, spec)) = boundary {
            // Share the nearest enclosing controller's FLIP namespace only when this
            // part component implements a repeatable controller-owned item/tab part
            // (never generic visual skin parts like `surface` or container parts).
            let is_owned_repeatable = |name: &str| {
                !matches!(name, "content" | "panel" | "body" | "section" | "group")
                    && spec
                        .parts()
                        .iter()
                        .any(|part| part.name() == name && part.max_count() != Some(1))
            };
            let mut matched = node.part_name.as_deref().is_some_and(is_owned_repeatable);
            let mut scan = node.parent;
            while !matched {
                let Some(parent_idx) = scan else { break };
                let ancestor = self.mount.bundle.nodes.get(parent_idx)?;
                let ancestor_scope = self
                    .mount
                    .bundle
                    .instances
                    .get(ancestor.instance)?
                    .state_scope;
                if ancestor_scope != own_scope {
                    break;
                }
                matched = ancestor
                    .part_name
                    .as_deref()
                    .is_some_and(is_owned_repeatable);
                scan = ancestor.parent;
            }
            if matched {
                let ctrl_scope = self
                    .mount
                    .bundle
                    .instances
                    .get(parent.instance)?
                    .state_scope;
                return Some(
                    self.mount
                        .bundle
                        .instances
                        .get(ctrl_scope)?
                        .identity
                        .streaming,
                );
            }
        }
        Some(own_id)
    }
}

impl<'a> Inputs<'a> {
    fn resolve_secret_input(
        &self,
        opcode: u8,
        a: u16,
        ty: u16,
    ) -> Option<Option<vm::InputValue<'_>>> {
        enum SecretSource {
            Host(crate::PathId),
            Local(crate::PathId),
            Cold(super::WriteTarget),
        }

        let source = match opcode {
            OP_LOAD_EXTERN => {
                let external = self.mount.bundle.bus.externs.get(&a)?;
                (self.store.privacy(external.path) == Some(PathPrivacy::Secret))
                    .then_some(SecretSource::Host(external.path))?
            }
            OP_LOAD_STATE => {
                if let Some(path) = self.mount.diagnostic_input_path(self.instance, opcode, a) {
                    (self.store.privacy(path) == Some(PathPrivacy::Secret))
                        .then_some(SecretSource::Local(path))?
                } else {
                    let target = self.mount.state_target(self.instance, a);
                    self.mount
                        .bundle
                        .secret_targets
                        .contains_key(&target)
                        .then_some(SecretSource::Cold(target))?
                }
            }
            OP_LOAD_PARAM | OP_LOAD_CONTEXT if self.skin_params.is_none() => {
                if opcode == OP_LOAD_PARAM
                    && let Some(path) = self.mount.diagnostic_input_path(self.instance, opcode, a)
                {
                    if self.store.privacy(path) == Some(PathPrivacy::Secret) {
                        SecretSource::Local(path)
                    } else {
                        return None;
                    }
                } else if let Some(target) = self
                    .instance
                    .and_then(|index| self.mount.channel_target(index, a))
                {
                    match target {
                        super::WriteTarget::Extern(path) => (self.store.privacy(path)
                            == Some(PathPrivacy::Secret))
                        .then_some(SecretSource::Host(path))?,
                        other => {
                            if let Some(path) = self.mount.diagnostic_target_path(other) {
                                (self.store.privacy(path) == Some(PathPrivacy::Secret))
                                    .then_some(SecretSource::Local(path))?
                            } else {
                                self.mount
                                    .bundle
                                    .secret_targets
                                    .contains_key(&other)
                                    .then_some(SecretSource::Cold(other))?
                            }
                        }
                    }
                } else if opcode == OP_LOAD_PARAM
                    && let Some(scope) = self
                        .instance
                        .and_then(|index| self.mount.bundle.instances.get(index))
                        .map(|frame| frame.state_scope)
                {
                    let target = super::WriteTarget::Backing {
                        instance: scope,
                        slot: a,
                    };
                    self.mount
                        .bundle
                        .secret_targets
                        .contains_key(&target)
                        .then_some(SecretSource::Cold(target))?
                } else {
                    return None;
                }
            }
            _ => return None,
        };

        if !self.allow_secret || self.layer.is_some() {
            return Some(None);
        }
        let Some(value) = (match source {
            SecretSource::Host(path) => self
                .mount
                .bundle
                .sandbox
                .is_none()
                .then(|| self.store.secret_str(path).map(vm::Input::Text))
                .flatten(),
            SecretSource::Local(path) => (!(self.store.is_host_source(path)
                && self.mount.bundle.sandbox.is_some()))
            .then(|| self.store.secret_str(path).map(vm::Input::Text))
            .flatten(),
            SecretSource::Cold(target) => {
                self.mount
                    .bundle
                    .cold_secrets
                    .get(&target)
                    .and_then(|cold| match cold {
                        super::ColdSecret::Surviving(path) => (!(self.store.is_host_source(*path)
                            && self.mount.bundle.sandbox.is_some()))
                        .then(|| self.store.secret_str(*path).map(vm::Input::Text))
                        .flatten(),
                        super::ColdSecret::Initial(text) => Some(vm::Input::Text(text.as_str())),
                        super::ColdSecret::InitialValue(value) => Some(vm::Input::Stored(value)),
                    })
            }
        }) else {
            return Some(None);
        };
        Some(Some(vm::InputValue { ty, value }))
    }
}

impl vm::VmInputs for Inputs<'_> {
    fn keyed_entry(
        &self,
        table: crate::KeyedTableId,
        key: crate::store::keyed::KeyRef<'_>,
    ) -> Option<&UiValue> {
        self.store.keyed_entry(table, key, |revision, bucket| {
            super::dirty::KeyedCapture::record(self.mount, table, revision, bucket)
        })
    }

    fn source_fault(&self, source: vm::Source) -> Option<vm::VmFault> {
        if self.propagate_computed_faults && source.opcode == OP_LOAD_STATE {
            return self.mount.scratch.computed_faults.get(&source.a).copied();
        }
        None
    }

    fn watched_pseudo(&self, slot: u16, mask: u32, tree: &UiTree) -> Option<bool> {
        let owner = self.watch_owner.or_else(|| {
            self.node
                .map(|node| super::attachments::WatchOwner { node, base: 0 })
        })?;
        self.mount.watched_pseudo(owner, slot, mask, tree)
    }
    fn load(&self, source: vm::Source) -> Option<vm::InputValue<'_>> {
        let vm::Source {
            opcode, a, b, ty, ..
        } = source;
        if let Some(secret) = self.resolve_secret_input(opcode, a, ty) {
            return secret;
        }
        let slot = self.mount.value_slot(self.instance, opcode, a);
        if let Some(value) = self.probe.and_then(|probe| probe.get(&slot)) {
            return Some(vm::InputValue {
                ty,
                value: vm::Input::Stored(value),
            });
        }
        let value = match opcode {
            OP_LOAD_EXTERN => {
                if let Some(adapter) = self.mount.bundle.virtual_sources.get(&a) {
                    let value = if self
                        .mount
                        .host
                        .virtual_adapters
                        .get(&adapter.name)
                        .is_none()
                        && ty & fret_loader::NULLABLE_TYPE_BIT != 0
                    {
                        &UiValue::Null
                    } else {
                        &adapter.handle
                    };
                    return Some(vm::InputValue {
                        ty,
                        value: vm::Input::Stored(value),
                    });
                }
                let Some(external) = self.mount.bundle.bus.externs.get(&a) else {
                    return (ty & fret_loader::NULLABLE_TYPE_BIT != 0).then_some(vm::InputValue {
                        ty,
                        value: vm::Input::Ui(&UiValue::Null),
                    });
                };
                let privacy = self.store.privacy(external.path)?;
                if privacy == PathPrivacy::Secret {
                    return None;
                }
                match self.store.public_value(external.path) {
                    Some(value) => vm::Input::Ui(value),
                    None if ty & fret_loader::NULLABLE_TYPE_BIT != 0 => {
                        vm::Input::Ui(&UiValue::Null)
                    }
                    None => return None,
                }
            }
            OP_LOAD_PARAM => {
                if let Some(params) = self.skin_params {
                    let value = params
                        .iter()
                        .find(|(slot, _)| *slot == a)
                        .map(|(_, value)| value)?;
                    vm::Input::Stored(value)
                } else {
                    let instance = &self.mount.bundle.instances[slot.0.or(self.instance)?];
                    let value = self
                        .instance
                        .and_then(|index| self.mount.backing_value(self.store, index, a))
                        .or_else(|| instance.parameters.get(&a))
                        .or_else(|| self.mount.absent_output(self.instance?, a))?;
                    if instance.host_parameters.contains(&a) {
                        vm::Input::Ui(value)
                    } else if let UiValue::U64(address) = *value
                        && self.image.bundle.nominal_kind(ty)
                            == Some(fret_loader::NominalTypeKind::Struct)
                        && self.image.bundle.child_count(ty).is_some_and(|count| {
                            fret_loader::schema::BuiltinProp::TextStyle
                                .accepts_record_layout(count, |i| {
                                    self.image.bundle.child_type(ty, i)
                                })
                        })
                    {
                        let (token, bundle, pools) =
                            self.token(u16::try_from(address >> 16).ok()?, address as u16)?;
                        let token = token.packed()?;
                        (token.tag == 12).then_some(())?;
                        vm::Input::TextStyle(
                            pools.text_styles.get(token.words[0] as usize)?,
                            bundle,
                            address,
                        )
                    } else {
                        vm::Input::Stored(value)
                    }
                }
            }
            OP_LOAD_STATE => vm::Input::Stored(
                self.instance
                    .and_then(|index| {
                        self.mount.event_state(
                            self.store,
                            self.mount.bundle.instances[index].state_scope,
                            a,
                        )
                    })
                    .or_else(|| {
                        slot.0
                            .and_then(|frame| self.mount.bundle.instances[frame].values.get(&a))
                            .or_else(|| self.mount.global_value(self.store, a))
                    })?,
            ),
            OP_LOAD_CONTEXT => {
                vm::Input::Stored(self.mount.bundle.instances[slot.0?].contexts.get(&a)?)
            }
            OP_IS_PROVIDED => vm::Input::Bits(u64::from(
                self.instance
                    .is_some_and(|instance| self.mount.provided(instance, a)),
            )),
            OP_HAS_SLOT => {
                let symbol = u32::from(a) | (u32::from(b) << 16);
                vm::Input::Bits(u64::from(
                    self.instance
                        .is_some_and(|instance| self.mount.has_slot(instance, symbol)),
                ))
            }
            OP_LOAD_TOKEN if a < 2 => crate::runtime::builtin_token_input(
                self.environment,
                self.density(),
                a,
                b,
                self.rtl,
                self.reduced_motion,
            )?,
            OP_LOAD_TOKEN
                if a == 2
                    && self
                        .layer
                        .is_some_and(|layer| layer.table_imports.contains_key(&b)) =>
            {
                let layer = self.layer?;
                let external = self
                    .mount
                    .bundle
                    .bus
                    .externs
                    .get(layer.table_imports.get(&b)?)?;
                if layer.pools.imports.get(&b)?.local_type_id != ty
                    || self.store.privacy(external.path) != Some(PathPrivacy::Public)
                {
                    return None;
                }
                vm::Input::Ui(self.store.get(external.path)?)
            }
            OP_LOAD_TOKEN => {
                let (token, bundle, pools) = self.token(a, b)?;
                if let Some(read) = self.mod_token_read
                    && bundle.header().role == fret_loader::BundleRole::Mod
                {
                    read.set(true);
                }
                let token = match token {
                    pools::TokenValue::Packed(value) => value,
                    pools::TokenValue::Text(text) => {
                        return Some(vm::InputValue {
                            ty,
                            value: vm::Input::Text(text),
                        });
                    }
                };
                match token.tag {
                    pools::INK_SENTINEL => {
                        match fret_loader::InkSlotId(token.words[0]).as_sentinel()? {
                            fret_loader::RomInkSentinel::Inherit => vm::Input::InheritInk,
                            fret_loader::RomInkSentinel::Transparent => {
                                vm::Input::PremultipliedColor([0.; 4])
                            }
                        }
                    }
                    0 => vm::Input::PremultipliedColor(token.words.map(f32::from_bits)),
                    9 => vm::Input::Text(bundle.string(token.words[0])?),
                    12 if ty == fret_loader::TY_U64_ID => {
                        vm::Input::Bits((u64::from(a) << 16) | u64::from(b))
                    }
                    12 => vm::Input::TextStyle(
                        pools.text_styles.get(token.words[0] as usize)?,
                        bundle,
                        (u64::from(a) << 16) | u64::from(b),
                    ),
                    _ => vm::Input::Bits(token.bits()),
                }
            }
            OP_LOAD_PSEUDO_STATE => vm::Input::Bits(u64::from(self.pseudo.test(
                a,
                b,
                self.image().0.wide_pseudo(),
            ))),
            OP_LOAD_CONTAINER => super::queries::extent_input(self.container, a)?,
            OP_LOAD_SCROLL_PROGRESS => {
                vm::Input::Bits(f64::from(*self.scroll.progress.get(usize::from(a))?).to_bits())
            }
            OP_LOAD_SCROLL_CAN_SCROLL => {
                vm::Input::Bits(u64::from(*self.scroll.can_scroll.get(usize::from(a))?))
            }
            OP_LOAD_I18N => return None,
            _ => return None,
        };
        Some(vm::InputValue { ty, value })
    }

    fn record_field<'v>(&self, ty: u16, value: &'v UiValue, ordinal: usize) -> Option<&'v UiValue> {
        let local = ty & !fret_loader::NULLABLE_TYPE_BIT;
        let host = match self.layer {
            Some(layer) => *layer.mod_to_host_types.get(&local)?,
            None => local,
        };
        let key = self.mount.bundle.record_fields.get(&host)?.get(ordinal)?;
        let UiValue::Object(record) = value else {
            return None;
        };
        record.get(key)
    }

    fn viewport(&self) -> Option<fret_core::layout::ViewportMetrics> {
        self.viewport_override
            .or_else(|| self.environment.map(|env| env.viewport))
    }

    fn root_font_size(&self) -> Option<f32> {
        self.viewport_override
            .map(|viewport| viewport.root_font_size())
            .or_else(|| {
                super::queries::extent_root_font_size(
                    self.environment,
                    self.container,
                    self.default_root_font_size,
                )
            })
    }

    fn localize(
        &self,
        request: vm::LocaleRequest<'_>,
        writer: &mut vm::TextScratch<'_, '_>,
    ) -> Option<vm::Localized> {
        super::localize::format(
            self.image.bundle,
            self.store,
            &self.mount.host.inputs.input_roles,
            self.mount.host.inputs.presentation_seat,
            request,
            writer,
        )
    }

    fn density(&self) -> vm::UnitScale {
        vm::UnitScale::new(self.environment, self.hud_factor)
    }

    fn sandbox_limits(&self) -> Option<&crate::SandboxLimits> {
        self.mount
            .bundle
            .sandbox
            .as_ref()
            .map(|sandbox| &sandbox.policy.limits)
    }

    fn allow_mod_hdr_headroom(&self) -> bool {
        self.mount.host.inputs.profile.allow_mod_hdr_headroom
    }
}

pub(super) fn pseudo_bits_for_node(tree: &UiTree, id: NodeId, forced: PseudoState) -> u16 {
    pseudo_bits(tree, id, tree.pseudo_state(id) | forced)
}

pub(super) fn canonical_pseudo_for_node(
    tree: &UiTree,
    id: NodeId,
    forced: PseudoState,
) -> PseudoState {
    let local = tree.pseudo_state(id) | forced;
    let packed = pseudo_bits(tree, id, local);
    local | canonical_from_packed(packed & !(1 << 6))
}

fn pseudo_bits(tree: &UiTree, id: NodeId, state: PseudoState) -> u16 {
    let mut mask = (u16::from(layout_direction(tree, id).is_rtl()) << 6) | pseudo_mask(state);
    if tree.state_attr(id, "data-disabled") == Some("true") {
        mask |= 1 << 4;
    }
    if tree.state_attr(id, "data-tree-focused") == Some("true") {
        mask |= 1 << 2;
    }
    if tree.state_attr(id, "data-autoplay") == Some("paused") {
        mask |= 1 << 8;
    }
    if matches!(tree.state_attr(id, "data-state"), Some("visible" | "peek")) {
        mask |= 1 << 10;
    }
    if tree.state_attr(id, "data-active") == Some("true")
        || tree.state_attr(id, "data-state") == Some("pending")
    {
        mask |= 1 << 11;
    }
    if tree.state_attr(id, "data-dragging") == Some("true")
        || tree.state_attr(id, "data-scrubbing") == Some("true")
        || tree.state_attr(id, "data-swiping") == Some("true")
    {
        mask |= 1 << 12;
    }
    if tree.state_attr(id, "data-drop-target") == Some("true") {
        mask |= 1 << 13;
    }
    if tree.state_attr(id, "data-invalid") == Some("true") {
        mask |= 1 << 14;
    }
    mask
}

const EDITOR_STATES: u16 = (1 << 4) | (1 << 5) | (1 << 14);

fn visual_source_bits(tree: &UiTree, id: NodeId, state: PseudoState) -> u16 {
    let mut mask = pseudo_bits(tree, id, state);
    if state.contains(PseudoState::FOCUS_WITHIN) {
        mask |= 1 << 2;
    }
    if state.contains(PseudoState::FOCUS_VISIBLE_WITHIN) {
        mask |= 1 << 3;
    }
    mask
}

fn visual_state_bits(mask: u16) -> PseudoState {
    const MAP: [(u16, PseudoState); 14] = [
        (1 << 0, PseudoState::HOVERED),
        (1 << 1, PseudoState::ACTIVE),
        (1 << 2, PseudoState::FOCUS_WITHIN),
        (1 << 3, PseudoState::FOCUS_VISIBLE_WITHIN),
        (1 << 4, PseudoState::DISABLED),
        (1 << 5, PseudoState::READ_ONLY),
        (1 << 7, PseudoState::SELECTED),
        (1 << 8, PseudoState::CHECKED),
        (1 << 9, PseudoState::INDETERMINATE),
        (1 << 10, PseudoState::OPEN),
        (1 << 11, PseudoState::ENGAGED),
        (1 << 12, PseudoState::DRAGGING),
        (1 << 13, PseudoState::DRAG_OVER),
        (1 << 14, PseudoState::INVALID),
    ];
    let mut states = PseudoState::empty();
    for (bit, flag) in MAP {
        if mask & bit != 0 {
            states |= flag;
        }
    }
    states
}

fn canonical_from_packed(mask: u16) -> PseudoState {
    const MAP: [(u16, PseudoState); 14] = [
        (1 << 0, PseudoState::HOVERED),
        (1 << 1, PseudoState::ACTIVE),
        (1 << 2, PseudoState::FOCUSED),
        (1 << 3, PseudoState::FOCUS_VISIBLE),
        (1 << 4, PseudoState::DISABLED),
        (1 << 5, PseudoState::READ_ONLY),
        (1 << 7, PseudoState::SELECTED),
        (1 << 8, PseudoState::CHECKED),
        (1 << 9, PseudoState::INDETERMINATE),
        (1 << 10, PseudoState::OPEN),
        (1 << 11, PseudoState::ENGAGED),
        (1 << 12, PseudoState::DRAGGING),
        (1 << 13, PseudoState::DRAG_OVER),
        (1 << 14, PseudoState::INVALID),
    ];
    let mut states = PseudoState::empty();
    for (bit, flag) in MAP {
        if mask & bit != 0 {
            states |= flag;
        }
    }
    states
}

/// ROM selector ordinals differ from the canonical core flags.
/// Keep both views at the evaluation site, never on retained tree nodes.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(in crate::runtime::mount) struct PseudoBits {
    pub(super) packed: u16,
    pub(super) state: PseudoState,
}
impl PseudoBits {
    pub(super) fn bits(self, wide: bool) -> u32 {
        if wide {
            self.state.bits()
        } else {
            u32::from(self.packed)
        }
    }
    pub(super) fn test(self, a: u16, b: u16, wide: bool) -> bool {
        let mask = u32::from(a) | (u32::from(b) << 16);
        self.bits(wide || mask >= 1 << 15) & mask == mask
    }
}

fn projected_pseudo(
    mount: &MountedBundle,
    tree: &UiTree,
    node: &Retained,
    preview: bool,
) -> PseudoBits {
    projected_pseudo_from(
        mount,
        tree,
        node,
        preview,
        tree.pseudo_state(node.node),
        LayoutDirection::Inherit,
    )
}

fn projected_pseudo_from(
    mount: &MountedBundle,
    tree: &UiTree,
    node: &Retained,
    preview: bool,
    local: PseudoState,
    direction_override: LayoutDirection,
) -> PseudoBits {
    let force = |id| {
        if preview {
            mount.preview_pseudo(tree, id)
        } else {
            PseudoState::empty()
        }
    };
    let mut pseudo = if tree.kind(node.node).is_some() {
        pseudo_bits(tree, node.node, local | force(node.node))
    } else {
        0
    };
    match direction_override {
        LayoutDirection::Rtl => pseudo |= 1 << 6,
        LayoutDirection::Ltr => pseudo &= !(1 << 6),
        LayoutDirection::Inherit => {}
    }
    let mut canonical = local | force(node.node) | canonical_from_packed(pseudo & !(1 << 6));
    for source in &node.visual_sources {
        if let Some(target) = mount
            .scoped_handle(source.instance, source.target)
            .filter(|&id| tree.kind(id).is_some())
        {
            let state = if target == node.node {
                local
            } else {
                tree.pseudo_state(target)
            };
            let mut bits = visual_source_bits(tree, target, state | force(target));
            if let Some(editor) = source.editor {
                bits |= pseudo_bits_for_node(tree, editor, force(editor)) & EDITOR_STATES;
            }
            if target == node.node {
                match direction_override {
                    LayoutDirection::Rtl => bits |= 1 << 6,
                    LayoutDirection::Ltr => bits &= !(1 << 6),
                    LayoutDirection::Inherit => {}
                }
            }
            canonical = (canonical - canonical_from_packed(source.mask))
                | canonical_from_packed(bits & source.mask);
            pseudo = (pseudo & !source.mask) | (bits & source.mask);
        }
    }
    if preview {
        pseudo |= pseudo_mask(mount.preview_pseudo(tree, node.node));
    }
    PseudoBits {
        packed: pseudo,
        state: canonical,
    }
}

fn resolve_authored_pseudo(
    tree: &UiTree,
    node: &Retained,
    authored_mask: PseudoState,
    authored_bits: PseudoState,
) -> PseudoState {
    let mask = node.authored_pseudo_mask | authored_mask;
    tree.resolve_pseudo_with_authored(node.node, mask, authored_bits & authored_mask)
}

fn pseudo_mask(state: PseudoState) -> u16 {
    use PseudoState as P;
    let order = [
        P::HOVERED,
        P::ACTIVE,
        P::FOCUSED,
        P::FOCUS_VISIBLE,
        P::DISABLED,
        P::READ_ONLY,
        P::empty(),
        P::SELECTED,
        P::CHECKED,
        P::INDETERMINATE,
        P::OPEN,
        P::ENGAGED,
        P::DRAGGING,
        P::DRAG_OVER,
        P::INVALID,
    ];
    let mut mask = 0;
    for (index, bit) in order.into_iter().enumerate() {
        if !bit.is_empty() && state.contains(bit) {
            mask |= 1 << index;
        }
    }
    mask
}

#[derive(Debug)]
pub(super) struct VisualSource {
    pub(super) instance: usize,
    pub(super) target: u64,
    pub(super) editor: Option<NodeId>,
    pub(super) mask: u16,
}

impl VisualSource {
    pub(super) fn borrows_editor(&self) -> bool {
        self.mask & EDITOR_STATES == EDITOR_STATES
    }
}

pub(super) fn visual_sources(bundle: &FretBundle, props: &[super::Property]) -> Vec<VisualSource> {
    const STATES: [&str; 15] = [
        "hover",
        "pressed",
        "focused",
        "focus_visible",
        "disabled",
        "readonly",
        "rtl",
        "selected",
        "checked",
        "indeterminate",
        "open",
        "active",
        "dragging",
        "drop_target",
        "invalid",
    ];
    let mut sources: Vec<VisualSource> = Vec::new();
    let constant = |id| {
        let dag = bundle.dag(id)?;
        let &[OP_CONST_SCALAR, _, lo, hi, ..] = dag.ops else {
            return None;
        };
        if dag.ops.len() != 8 {
            return None;
        }
        let slot = u32::from(u16::from_le_bytes([lo, hi]));
        match bundle.constant(dag.const_base.checked_add(slot)?)?.value {
            super::super::bundle::ConstantValue::Bits(bits) => Some(bits),
            _ => None,
        }
    };
    let mut directive = None;
    for prop in props {
        if bundle.string(prop.binding.name) != Some("@visual_from:") {
            continue;
        }
        let Some(value) = constant(prop.binding.dag) else {
            continue;
        };
        if prop.directive != directive || sources.is_empty() {
            sources.push(VisualSource {
                instance: prop.instance,
                target: value,
                editor: None,
                mask: 0,
            });
            directive = prop.directive;
        } else if let Some(index) = STATES
            .iter()
            .position(|state| blake3_64(state.as_bytes()) == value)
            && let Some(source) = sources.last_mut()
        {
            source.mask |= 1 << index;
        }
    }
    sources
}

// Only a single, unconverted parameter load can keep the caller's storage.
// Let the VM check the source (including privacy and lexical lookup) and
// traverse lazy record fields under its normal type, depth and value limits.
pub(super) fn argument(
    target: usize,
    actual: super::ParameterBinding,
    inputs: &Inputs<'_>,
    tree: &mut UiTree,
) -> Option<UiValue> {
    let binding = actual.binding;
    let mount = inputs.mount;
    let bundle = &mount.bundle.program;
    let dag = bundle.dag(binding.dag)?;
    if actual.read_only
        && dag.ops.len() == 8
        && dag.ops[0] == OP_LOAD_PARAM
        && bundle.nominal_kind(dag.result_ty) == Some(NominalTypeKind::Struct)
        && mount.bundle.sandbox.is_none()
        && mount.host.mods.is_empty()
        && let Some(src) = dag.sources().next()
        && src.ty == dag.result_ty
        && let Some(source) = mount.value_slot(inputs.instance, OP_LOAD_PARAM, src.a).0
        && !mount.bundle.instances[source].channels.contains_key(&src.a)
        && let Some(record @ (UiValue::List(_) | UiValue::Object(_))) =
            mount.bundle.instances[source].parameters.get(&src.a)
        && !mount.bundle.instances[target]
            .channels
            .contains_key(&actual.slot)
        && mount.bundle.rom.split_lets(bundle, binding.dag).is_empty()
    {
        return vm::evaluate_with(bundle, binding.dag, inputs, tree, |view, tree| {
            let value = view.value();
            if value.ty() == src.ty && value.matches_stored(tree, record) {
                Some(record.clone())
            } else {
                value.to_owned_value(tree).ok()
            }
        })
        .ok()?;
    }
    owned(bundle, binding, inputs, tree)
}

pub(super) fn owned(
    bundle: &FretBundle,
    binding: Binding,
    inputs: &Inputs<'_>,
    tree: &mut UiTree,
) -> Option<UiValue> {
    owned_dag(bundle, binding.dag, inputs, tree)
}

impl MountedBundle {
    pub(super) fn global_sample(
        &mut self,
        slot: u16,
        dag: u32,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> bool {
        let input = Inputs {
            propagate_computed_faults: true,
            ..Inputs::app(self, store, None, None, Some(tree)).with_default_root_font_size()
        };
        match owned_result(
            &self.bundle.program,
            dag,
            &input,
            &mut vm::Scratch::Live(tree),
        ) {
            Ok(value) => {
                // Fault recovery is observable even when the last good value is unchanged.
                let recovered = self.scratch.computed_faults.remove(&slot).is_some();
                super::ports::replace_sample(&mut self.bundle.globals, slot, value) || recovered
            }
            Err(fault) => {
                self.bundle.globals.entry(slot).or_insert(UiValue::Null);
                self.scratch.computed_faults.insert(slot, fault) != Some(fault)
            }
        }
    }
}

type SkinCall = (u32, std::ops::Range<usize>);

fn collect_skins(
    value: vm::ValueRef<'_>,
    input: &Inputs<'_>,
    tree: &mut vm::Scratch<'_>,
    out: &mut Vec<SkinCall>,
    params: &mut Vec<(usize, UiValue)>,
) -> vm::VmResult<Result<(), BundleError>> {
    if value.is_null().ok() == Some(true) {
        return Ok(Ok(()));
    }
    let ty = value.ty() & !NULLABLE_TYPE_BIT;
    if input.image.bundle.nominal_kind(ty) == Some(NominalTypeKind::Tuple) {
        let Some(len) = value.len() else {
            return Ok(Err(rom::INVALID.into()));
        };
        for i in 0..len {
            let field = value.field_result(i)?;
            if let Err(error) = collect_skins(field, input, tree, out, params)? {
                return Ok(Err(error));
            }
        }
        return Ok(Ok(()));
    }
    let index = |value: vm::ValueRef<'_>| -> Option<u32> {
        (value.ty() & !NULLABLE_TYPE_BIT == TY_U64_ID)
            .then(|| u32::try_from(value.as_u64()?).ok())?
    };
    if ty == TY_U64_ID {
        let Some(id) = index(value) else {
            return Ok(Err(rom::INVALID.into()));
        };
        out.push((id, params.len()..params.len()));
        return Ok(Ok(()));
    }
    if input.image.bundle.nominal_kind(ty) != Some(NominalTypeKind::Struct) {
        return Ok(Err(rom::INVALID.into()));
    }
    let Some(count) = value
        .len()
        .filter(|&count| (3..=129).contains(&count) && count % 2 == 1)
    else {
        return Ok(Err(rom::INVALID.into()));
    };
    let Some(id) = index(value.field_result(0)?) else {
        return Ok(Err(rom::INVALID.into()));
    };
    let Some(skin) = input.image.rom.skins.get(&id) else {
        return Ok(Err(rom::INVALID.into()));
    };
    let start = params.len();
    for i in (1..count).step_by(2) {
        let Some(slot) = index(value.field_result(i)?).map(|slot| slot as usize) else {
            return Ok(Err(rom::INVALID.into()));
        };
        let Some(parameter) = skin.parameters.get(slot) else {
            return Ok(Err(rom::INVALID.into()));
        };
        let argument = value.field_result(i + 1)?;
        let expected = parameter.ty;
        let actual = argument.ty();
        if (actual != expected
            && !(expected & NULLABLE_TYPE_BIT != 0
                && (actual == TY_NULL_LITERAL || actual == expected & !NULLABLE_TYPE_BIT)))
            || params.len() > start && params.last().is_some_and(|&(previous, _)| previous >= slot)
        {
            return Ok(Err(rom::INVALID.into()));
        }
        let argument = argument.to_owned_value(tree)?;
        params.push((slot, argument));
    }
    out.push((id, start..params.len()));
    Ok(Ok(()))
}

// Read direct lists through the same privacy boundary as expression inputs.
pub(super) fn loop_items(
    bundle: &FretBundle,
    id: u32,
    mut input: Inputs<'_>,
    tree: &mut UiTree,
    check_count: impl Fn(usize) -> Result<(), BundleError>,
) -> Result<Option<std::sync::Arc<[UiValue]>>, BundleError> {
    if let Some(dag) = bundle.dag(id)
        && dag.ops.len() == 8
        && dag.ops[0] == OP_LOAD_EXTERN
        && let Some(src) = dag.sources().next()
        && let Some(ty) = bundle.child_type(src.ty, 0)
        && let Some(vm::Input::Ui(value)) = vm::VmInputs::load(
            &input,
            vm::Source {
                dag_id: id,
                kind: dag.kind,
                owner: dag.owner,
                opcode: src.opcode,
                a: src.a,
                b: src.b,
                ty: src.ty,
            },
        )
        .map(|loaded| loaded.value)
    {
        // An unseeded host path can contain Null even for a required extern.
        let items = match value {
            UiValue::Null => return Ok(None),
            UiValue::List(items) => items,
            _ => return Err(super::mount_error("E205", "expected a list loop source")),
        };
        // Externs already own their storage. Validate each row against the host
        // schema without spending the expression encoder's budget on the list.
        check_count(items.len())?;
        if items
            .iter()
            .all(|item| vm::accepts_ui(bundle, &input, ty, item))
        {
            return Ok(Some(items.clone()));
        }
        return Err(super::mount_error(
            "E205",
            "loop item does not match the declared list type",
        ));
    }
    input.propagate_computed_faults = true;
    let items = match owned_result(bundle, id, &input, &mut vm::Scratch::Live(tree)) {
        Ok(UiValue::List(items)) => items,
        Ok(UiValue::Null) | Err(vm::VmFault::MissingInput) => return Ok(None),
        Ok(_) => return Err(super::mount_error("E205", "expected a list loop source")),
        Err(fault) => {
            return Err(BundleError::Runtime {
                code: "E205",
                message: fault.message(),
            });
        }
    };
    check_count(items.len())?;
    Ok(Some(items))
}

pub(super) fn owned_dag(
    bundle: &FretBundle,
    dag: u32,
    inputs: &Inputs<'_>,
    tree: &mut UiTree,
) -> Option<UiValue> {
    owned_in(bundle, dag, inputs, &mut vm::Scratch::Live(tree))
}

pub(super) fn owned_in(
    bundle: &FretBundle,
    dag: u32,
    inputs: &Inputs<'_>,
    tree: &mut vm::Scratch<'_>,
) -> Option<UiValue> {
    owned_result(bundle, dag, inputs, tree).ok()
}

pub(super) fn owned_result(
    bundle: &FretBundle,
    dag: u32,
    inputs: &Inputs<'_>,
    tree: &mut vm::Scratch<'_>,
) -> vm::VmResult<UiValue> {
    let split = inputs.image.rom.split_lets(bundle, dag);
    if !split.is_empty() {
        return vm::evaluate_split(bundle, dag, inputs, tree, split);
    }
    vm::evaluate_in_with(bundle, dag, inputs, tree, |result, tree| {
        result.value().to_owned_value(tree)
    })?
}

pub(super) fn container_condition(bundle: &FretBundle, dag: u32) -> bool {
    bundle.dag(dag).is_some_and(|dag| {
        dag.ops
            .as_chunks::<8>()
            .0
            .iter()
            .any(|instruction| instruction[0] == OP_LOAD_CONTAINER)
    })
}

pub(super) fn scale_provider_in(
    nodes: &super::Slots<super::Retained>,
    start: Option<usize>,
) -> Option<usize> {
    std::iter::successors(start, |&i| nodes[i].theme_parent).find(|&i| nodes[i].has_hud_scale())
}

pub(in crate::runtime::mount) fn hud_factor_in(
    nodes: &super::Slots<super::Retained>,
    root_scale: Option<f32>,
    index: Option<usize>,
) -> f32 {
    scale_provider_in(nodes, index)
        .map(|i| nodes[i].effective_hud_scale)
        .or(root_scale)
        .unwrap_or(1.0)
}

pub(super) fn gates_pass(
    mount: &MountedBundle,
    gates: &[super::Guard],
    store: &DataStore,
    tree: &mut UiTree,
    node: usize,
) -> bool {
    if gates.is_empty() {
        return true;
    }
    let inputs = Inputs::app(mount, store, None, Some(node), Some(tree));
    gates_pass_in(gates, inputs, &mut vm::Scratch::Live(tree))
}

pub(super) fn gates_pass_in(
    gates: &[super::Guard],
    inputs: Inputs<'_>,
    tree: &mut vm::Scratch<'_>,
) -> bool {
    query_gates_pass(gates, inputs, tree, None).unwrap_or(false)
}

fn query_gates_pass(
    gates: &[super::Guard],
    inputs: Inputs<'_>,
    tree: &mut vm::Scratch<'_>,
    matched: Option<bool>,
) -> vm::VmResult<bool> {
    for gate in gates {
        let mut guard = inputs;
        if container_condition(inputs.image.bundle, gate.dag) {
            if let Some(matched) = matched {
                if !matched {
                    return Ok(false);
                }
                continue;
            }
            guard = guard.with_default_root_font_size();
        }
        guard.instance = Some(gate.instance);
        let selected = guard.evaluate_style(inputs.image.bundle, gate.dag, tree, |value, _| {
            value.as_bool()
        });
        // Before the first layout a container query can legitimately have no
        // settled extent. Only defer missing inputs for the axes it reads.
        if matches!(selected, Err(vm::VmFault::MissingInput)) {
            let axes = super::queries::container_axes(inputs.image.bundle, gate.dag);
            if guard
                .container
                .iter()
                .enumerate()
                .any(|(axis, extent)| axes & (1 << axis) != 0 && extent.is_none())
            {
                return Ok(false);
            }
        }
        if selected? != Some(gate.sense) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn plain_gates_pass(
    mount: &MountedBundle,
    gates: &[super::Guard],
    store: &DataStore,
    tree: &mut UiTree,
    index: usize,
) -> vm::VmResult<bool> {
    let inputs = Inputs::app(mount, store, None, Some(index), Some(tree));
    // Native breakpoints handle the container conditions at layout time.
    query_gates_pass(gates, inputs, &mut vm::Scratch::Live(tree), Some(true))
}

#[derive(Clone, Copy)]
struct ProjectedBinding<'a> {
    linked: Option<&'a display::Declaration>,
    capture: Capture,
    binding: Binding,
    name: &'a str,
    text: bool,
}

pub(in crate::runtime::mount) enum StagedEditorText {
    Public(smol_str::SmolStr),
    Secret(fret_core::runtime::SecretScratch),
}

impl Default for StagedEditorText {
    fn default() -> Self {
        Self::Public(smol_str::SmolStr::default())
    }
}

struct Projection<'a> {
    motion_declared: bool,
    faults: LowerFaults,
    style: NodeStyle,
    computed: ComputedLengths,
    key: Option<Option<smol_str::SmolStr>>,
    typography: typography::Typography,
    app_foreground: Option<(fret_core::TextColorSpec, bool)>,
    staged_text: Option<Option<StagedEditorText>>,
    typography_reset: bool,
    units: PixelUnits,
    hidden: bool,
    parent_rtl: bool,
    border_width_order: [usize; 4],
    border_color_order: [usize; 4],
    ensure_visible: Option<smol_str::SmolStr>,
    cursor_asset: Option<[u8; 16]>,
    reduced_transparency: bool,
    split: Option<fret_core::runtime::SplitScopeConfig>,
    scroll_bounce: Option<fret_core::behaviors::ScrollBounceConfig>,
    editor: Option<TextEditConfig>,
    max_lines: Option<std::num::NonZeroU16>,
    truncate: fret_core::text::TextOverflow,
    projected_text_hash: Option<u64>,
    staged_text_hash: Option<u64>,
    text_reveal: TextReveal,
    selectable: bool,
    hit: Option<fret_core::PointerFilter>,
    media: MediaProjection,
    material: Option<material::Projection>,
    transform: Option<Transform2d>,
    semantics: semantics::Projection,
    seeded_pseudo_mask: PseudoState,
    seeded_pseudo_bits: PseudoState,
    preview_pseudo: bool,
    local_pseudo_mask: PseudoState,
    local_pseudo_bits: PseudoState,
    drag_properties: smallvec::SmallVec<[(smol_str::SmolStr, UiValue); 4]>,
    drag_preview: Option<NodeId>,
    properties: Option<Vec<PropertySample>>,
    sparse_samples: bool,
    control_properties: Option<&'a mut Vec<ControlProperty>>,
    inspect_only: bool,
    property_origin: StyleOrigin,
    property_reads: &'a mut PropertyReads,
    read_pool: &'a mut ReadPool,
    probe: Option<&'a super::ports::ProbeValues>,
    motion: motion::Projection,
    mod_usage: ModFrameUsage,
    origin: (fret_core::ChangeSource, fret_core::SeatId),
}

#[cfg(test)]
mod fault_tests {
    use super::*;

    #[test]
    fn capped_projection_faults_count_without_allocating_samples() {
        let mut history = LowerFaults::default();
        let mut project = || {
            let mut pending = history.pending(false);
            pending.record(
                NodeId::default(),
                "opacity",
                LowerFaultKind::Vm(crate::expr::EvalFault::ZeroDivisor),
            );
            history.append(pending);
        };
        for _ in 0..LowerFaults::LIMIT {
            project();
        }
        let measured = allocation_counter::measure(|| {
            for _ in 0..256 {
                project();
            }
        });
        assert_eq!(measured.count_total, 0, "{measured:?}");
        assert_eq!(history.count, 320);
        assert_eq!(history.samples.len(), 64);
    }
}

#[cfg(all(test, feature = "source"))]
thread_local! {
    pub(in crate::runtime::mount) static LOCAL_LOADS: std::cell::Cell<[usize; 2]> = const { std::cell::Cell::new([0; 2]) };
    pub(in crate::runtime::mount) static FORCE_CASCADE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(in crate::runtime::mount) static FUSED_PUBLICATIONS: std::cell::Cell<[usize; 2]> = const { std::cell::Cell::new([0; 2]) };
    pub(in crate::runtime::mount) static TRACE_PROJECTIONS: std::cell::RefCell<Option<Vec<(u64,bool)>>> = const { std::cell::RefCell::new(None) };
}
