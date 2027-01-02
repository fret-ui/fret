//! Admission for edits that retain the linked mount program and its occupants.

#[cfg(all(test, feature = "source"))]
pub(super) mod tests;

use std::{ops::Range, sync::Arc};

use fret_core::{
    NodeKind, UiTree,
    runtime::{FrameScratchBytes, InkSlotId},
};
use fret_loader::{
    BG_IMAGE_TEMPLATE_LEN, GRADIENT_TEMPLATE_LEN, OP_LOAD_TOKEN, SafeBytes, SectionKind,
    schema::BuiltinProp,
};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use crate::runtime::bundle::BundleImage;

use super::{
    BundleMountOptions, DataStore, FretBundle, MountedBundle, pools, rom, rom::ReadRecord, style,
};

pub(crate) struct PresentationReload {
    bundle: FretBundle,
    host_schema_pin: Option<[u8; 16]>,
    rom: Option<Arc<rom::Templates>>,
    ink_edits: InkEdits,
    reverse_dags: Option<SmallVec<[u32; 4]>>,
    pools: Option<Arc<pools::Pools>>,
    nodes: Vec<style::PreparedNode>,
    relink: bool,
    pub(super) preserve_entrances: bool,
}

// The expansion cap leaves these ordinals available for non-node readers.
const BLOCKED: u32 = u32::MAX;
const UNUSED: u32 = u32::MAX - 1;
const SHARED: u32 = u32::MAX - 2;
const SKIN: u32 = u32::MAX - 3;
const KEYFRAME: u32 = u32::MAX - 4;

type DagReaders = SmallVec<[u32; 2]>;

struct ReverseInkEdit {
    previous: BundleImage,
    edits: InkEdits,
    dags: SmallVec<[u32; 4]>,
}

#[derive(Clone, Default)]
struct InkEdits {
    patches: SmallVec<[InkHandlePatch; 2]>,
    bases: Option<[u32; 2]>,
}

#[derive(Clone)]
struct InkHandlePatch {
    owner: u16,
    old_handle: u32,
    new_handle: u32,
    bindings: Range<u32>,
}

impl InkEdits {
    fn reverse(mut self) -> Self {
        for patch in &mut self.patches {
            std::mem::swap(&mut patch.old_handle, &mut patch.new_handle);
        }
        self.bases = self.bases.map(|[old, new]| [new, old]);
        self
    }
}

// A linked, local primitive has one immutable binding list per ROM site.
// Index the list once and keep its live occupants dense. A presentation edit
// can detach the plan, so retirement uses the original membership ticket.
struct TemplateSite {
    key: (u16, u32),
    pending: u32,
    count: usize,
}

#[derive(Default)]
struct TemplateReaders {
    sites: FxHashMap<(u16, u32), u32>,
    by_dag: FxHashMap<u32, DagReaders>,
    skins: Vec<u32>,
    groups: Vec<Vec<u32>>,
    group_sites: Vec<TemplateSite>,
    positions: Vec<(u32, u32)>,
}

impl TemplateReaders {
    fn group(
        &mut self,
        site: (u16, u32),
        slots: &[u32],
        skin: bool,
        plan: &style::InitialPlan,
    ) -> u32 {
        use std::sync::atomic::Ordering::Relaxed;
        let hint = plan.reader_group.load(Relaxed);
        if self
            .group_sites
            .get(hint as usize)
            .is_some_and(|s| s.key == site)
        {
            return hint;
        }
        let group = *self.sites.entry(site).or_insert_with(|| {
            let group = self.groups.len() as u32;
            self.groups.push(Vec::new());
            self.group_sites.push(TemplateSite {
                key: site,
                pending: UNUSED,
                count: 0,
            });
            if skin {
                self.skins.push(group);
            }
            // Constant ink, literal text and px can all change across images.
            // Only the ROM classification can exclude a reader, not constness.
            for prop in plan.props() {
                let dag = prop.binding.dag;
                if !matches!(slots[dag as usize], BLOCKED | SKIN | KEYFRAME) {
                    let groups = self.by_dag.entry(dag).or_default();
                    if groups.last() != Some(&group) {
                        groups.push(group);
                    }
                }
            }
            group
        });
        plan.reader_group.store(group, Relaxed);
        group
    }

    fn detach(&mut self, index: usize) -> bool {
        let Some(ticket) = self.positions.get_mut(index) else {
            return false;
        };
        let (group, position) = std::mem::replace(ticket, (UNUSED, 0));
        if group == UNUSED {
            return false;
        }
        let members = &mut self.groups[group as usize];
        let removed = members.swap_remove(position as usize);
        debug_assert_eq!(removed as usize, index);
        if let Some(&moved) = members.get(position as usize) {
            self.positions[moved as usize].1 = position;
        }
        true
    }
}

#[derive(Default)]
pub(super) struct Sites {
    templates: TemplateReaders,
    enabled: bool,
    slots: Vec<u32>,
    shared: FxHashMap<u32, FxHashSet<u32>>,
    tokens: FxHashMap<(u16, u16), DagReaders>,
    reverse_ink_edit: Option<ReverseInkEdit>,
    template_inks: Option<FxHashSet<u32>>,
    metrics: FxHashMap<u32, DagReaders>,
    skins: FxHashSet<u32>,
    motion: FxHashSet<u32>,
}

impl Sites {
    pub(super) fn build(mount: &MountedBundle) -> Self {
        if mount.bundle.sandbox.is_some() {
            return Self::default();
        }
        let bundle = &mount.bundle.program;
        let mut sites = Self {
            enabled: true,
            slots: vec![BLOCKED; bundle.dag_count()],
            template_inks: template_inks(bundle),
            ..Self::default()
        };
        for owner in mount.bundle.rom.owners.values() {
            for binding in &owner.bindings {
                if binding.slot.is_none()
                    && bundle
                        .string(binding.name)
                        .is_some_and(presentation_property)
                {
                    sites.slots[binding.dag as usize] = match owner.records[0].tag {
                        rom::SKIN => SKIN,
                        rom::KEYFRAMES => KEYFRAME,
                        _ => UNUSED,
                    };
                }
                if binding.pool == 5 {
                    sites
                        .metrics
                        .entry(binding.handle)
                        .or_default()
                        .push(binding.dag);
                    for address in super::typography::metric_tokens(bundle, *binding) {
                        sites.tokens.entry(address).or_default().push(binding.dag);
                    }
                }
            }
        }
        for owner in mount.bundle.rom.owners.values() {
            let skin = owner.records[0].tag == rom::SKIN;
            for binding in &owner.bindings {
                if binding.slot.is_some()
                    || !bundle
                        .string(binding.name)
                        .is_some_and(presentation_property)
                {
                    sites.slots[binding.dag as usize] = BLOCKED;
                }
            }
            for record in &owner.records {
                let payload = owner.payload(record);
                let dags = match record.tag {
                    rom::WHEN if skin => {
                        if let Some(&dag) = payload.first()
                            && let Some(slot) = sites.slots.get_mut(dag as usize)
                        {
                            *slot = SKIN;
                        }
                        &[]
                    }
                    rom::IF
                    | rom::MATCH
                    | rom::ARM
                    | rom::WHEN
                    | rom::IF_HANDLER
                    | rom::MATCH_HANDLER
                    | rom::HANDLER_ARM
                    | rom::CHOREO
                    | rom::HANDOFF => payload.get(..1).unwrap_or_default(),
                    rom::FOR | rom::SET => payload.get(..2).unwrap_or_default(),
                    rom::EMIT | rom::MOTION_CUE => payload,
                    _ => &[],
                };
                for &dag in dags {
                    if let Some(slot) = sites.slots.get_mut(dag as usize) {
                        *slot = BLOCKED;
                    }
                }
            }
        }
        sites.add_nodes(mount, mount.bundle.nodes.indexed().map(|(index, _)| index));
        for id in 0..bundle.dag_count() as u32 {
            if let Some(dag) = bundle.dag(id) {
                for source in dag
                    .sources()
                    .filter(|source| source.opcode == OP_LOAD_TOKEN && source.a >= 2)
                {
                    sites
                        .tokens
                        .entry((source.a, source.b))
                        .or_default()
                        .push(id);
                }
            }
        }
        sites
    }

    pub(super) fn add_nodes(
        &mut self,
        mount: &MountedBundle,
        indices: impl Iterator<Item = usize>,
    ) {
        if self.slots.is_empty() {
            return;
        }
        let bundle = &mount.bundle.program;
        // Vacant position tickets double as links until each touched group is
        // sized. No per-row staging buffer or scan of unrelated groups.
        let mut touched = SmallVec::<[u32; 16]>::new();
        for ordinal in indices {
            let node = &mount.bundle.nodes[ordinal];
            let index = ordinal as u32;
            use super::dirty::Features;
            if node.keyed_row
                && let Some(plan) = &node.initial
                && !node.features.has(Features::MOTION)
                && node.motion.is_none()
                && !mount
                    .bundle
                    .lifecycle
                    .structure
                    .caller_styles
                    .contains_key(&ordinal)
            {
                if !plan.props().is_empty() {
                    let site = (mount.bundle.instances[node.instance].owner, node.record);
                    let group = self.templates.group(
                        site,
                        &self.slots,
                        node.features.has(Features::SKIN),
                        plan,
                    );
                    let templates = &mut self.templates;
                    let site = &mut templates.group_sites[group as usize];
                    if site.count == 0 {
                        touched.push(group);
                    }
                    if templates.positions.len() <= ordinal {
                        templates.positions.resize(ordinal + 1, (UNUSED, 0));
                    }
                    debug_assert_eq!(templates.positions[ordinal].0, UNUSED);
                    templates.positions[ordinal] = (group, site.pending);
                    site.pending = index;
                    site.count += 1;
                }
                continue;
            }
            if node.features.has(Features::SKIN) {
                self.skins.insert(index);
            }
            if node.features.has(Features::MOTION) || node.motion.is_some() {
                self.motion.insert(index);
            }
            for prop in node.props() {
                if prop
                    .guards
                    .iter()
                    .any(|guard| style::container_condition(bundle, guard.dag))
                {
                    self.slots[prop.binding.dag as usize] = BLOCKED;
                } else {
                    self.add(prop.binding.dag, index);
                }
            }
            Self::caller_bindings(mount, ordinal, |dag| self.add(dag, index));
        }
        let templates = &mut self.templates;
        for group in touched {
            let site = &mut templates.group_sites[group as usize];
            let members = &mut templates.groups[group as usize];
            let first = members.len();
            let count = std::mem::take(&mut site.count);
            if members.is_empty() {
                members.reserve_exact(count);
            } else {
                members.reserve(count);
            }
            members.resize(first + count, UNUSED);
            for position in (first..members.len()).rev() {
                let index = site.pending;
                members[position] = index;
                site.pending =
                    std::mem::replace(&mut templates.positions[index as usize].1, position as u32);
            }
            debug_assert_eq!(site.pending, UNUSED);
        }
    }

    #[cfg(all(test, feature = "source"))]
    pub(super) fn template_group_capacity(&self) -> usize {
        self.templates.groups.iter().map(Vec::capacity).sum()
    }

    fn caller_bindings(mount: &MountedBundle, ordinal: usize, mut visit: impl FnMut(u32)) {
        for caller in mount
            .bundle
            .lifecycle
            .structure
            .caller_styles
            .get(&ordinal)
            .into_iter()
            .flatten()
        {
            let owner = &mount.bundle.rom.owners[&mount.bundle.instances[caller.instance].owner];
            for record in &owner.records[caller.record..owner.records[caller.record].end] {
                for binding in owner.refs(record) {
                    visit(binding.dag);
                }
            }
        }
    }

    pub(super) fn remove_node(&mut self, mount: &MountedBundle, i: usize) {
        if self.slots.is_empty() || self.templates.detach(i) {
            return;
        }
        let index = i as u32;
        self.skins.remove(&index);
        self.motion.remove(&index);
        let mut remove = |dag: u32| {
            let slot = &mut self.slots[dag as usize];
            if *slot == index {
                *slot = UNUSED;
            } else if *slot == SHARED
                && let Some(readers) = self.shared.get_mut(&dag)
            {
                readers.remove(&index);
            }
        };
        for prop in mount.bundle.nodes[i].props() {
            remove(prop.binding.dag);
        }
        Self::caller_bindings(mount, i, remove);
    }

    fn add(&mut self, dag: u32, index: u32) {
        let slot = &mut self.slots[dag as usize];
        match *slot {
            BLOCKED | SKIN | KEYFRAME => {}
            UNUSED => *slot = index,
            SHARED => {
                let Some(readers) = self.shared.get_mut(&dag) else {
                    *slot = BLOCKED;
                    return;
                };
                readers.insert(index);
            }
            first if first != index => {
                self.shared
                    .insert(dag, [first, index].into_iter().collect());
                *slot = SHARED;
            }
            _ => {}
        }
    }

    fn check_ink_templates(&self, before: SolidInks<'_>, after: SolidInks<'_>) -> Option<()> {
        let template_inks = self.template_inks.as_ref()?;
        (before.templates == after.templates
            && template_inks
                .iter()
                .all(|&slot| before.rgba.get(slot as usize) == after.rgba.get(slot as usize)))
        .then_some(())
    }

    fn extend_ink_changes(
        rom: &rom::Templates,
        before: SolidInks<'_>,
        after: SolidInks<'_>,
        changed: &mut SmallVec<[u32; 4]>,
    ) -> Option<()> {
        for owner in rom.owners.values() {
            for binding in &owner.bindings {
                if binding.pool == 3
                    && InkSlotId(binding.handle).is_static()
                    && !fret_loader::InkSlotId(binding.handle).is_sentinel_range()
                {
                    let slot = binding.handle as usize;
                    let prior = before.rgba.get(slot)?;
                    let next = after.rgba.get(slot)?;
                    if prior != next {
                        changed.push(binding.dag);
                    }
                }
            }
        }
        Some(())
    }

    fn affected(
        &self,
        dags: &[u32],
        styles_changed: bool,
        has_choreography: bool,
    ) -> Option<SmallVec<[u32; 8]>> {
        if !self.enabled {
            return None;
        }
        let mut nodes = SmallVec::new();
        let mut groups = SmallVec::<[u32; 4]>::new();
        let mut skins = styles_changed;
        let mut motion = styles_changed;
        for &dag in dags {
            if let Some(readers) = self.templates.by_dag.get(&dag) {
                groups.extend_from_slice(readers);
            }
            match *self.slots.get(dag as usize)? {
                BLOCKED => return None,
                UNUSED => {}
                SKIN => skins = true,
                KEYFRAME => motion = true,
                SHARED => nodes.extend(self.shared.get(&dag)?.iter().copied()),
                index => nodes.push(index),
            }
        }
        if skins {
            nodes.extend(self.skins.iter().copied());
            groups.extend_from_slice(&self.templates.skins);
        }
        groups.sort_unstable();
        groups.dedup();
        for group in groups {
            nodes.extend_from_slice(&self.templates.groups[group as usize]);
        }
        if motion {
            if has_choreography {
                return None;
            }
            nodes.extend(self.motion.iter().copied());
        }
        nodes.sort_unstable();
        nodes.dedup();
        Some(nodes)
    }
}

fn template_inks(bundle: &FretBundle) -> Option<FxHashSet<u32>> {
    let mut inks = FxHashSet::default();
    let InkTemplates { gradients, images } =
        parse_solid_inks(bundle.section(SectionKind::InkAndGradient))?.templates;

    let mut record_ink = |raw| {
        if InkSlotId(raw).is_static() {
            inks.insert(raw);
        }
    };
    // FretBundle has verified the descriptor records. Use only the occupied stops.
    for gradient in gradients {
        let gradient = SafeBytes::new(gradient);
        for stop in 0..usize::from(gradient.u8_at(1)?) {
            record_ink(gradient.u32_le(16 + 4 * stop)?);
        }
    }
    for image in images {
        record_ink(SafeBytes::new(image).u32_le(4)?);
    }
    Some(inks)
}

impl MountedBundle {
    pub(super) fn prepare_presentation_reload(
        &self,
        bundle: &FretBundle,
        entry: &str,
        tree: &UiTree,
        store: &DataStore,
        options: BundleMountOptions<'_>,
    ) -> Option<PresentationReload> {
        let dirty = self.bundle.lifecycle.invalidation.as_ref()?;
        if self.host.mods.iter().any(|layer| {
            layer.active
                && tree.mod_runtime_state(layer.id) == Some(super::ModRuntimeState::RolledBack)
        }) || entry != self.host.inputs.entry.name
            || !self.same_mount_options(options)
            || !self.same_linkage(bundle)
            || !self.same_global_provenance(bundle)
            || dirty.keyed_pending(store)
            || dirty.paths_changed(self, store)
            || self.bundle.has_structure && dirty.structure_inputs_changed(self, tree)
            || !self.bundle.lifecycle.tables.pseudo_previews.is_empty()
            || self.bundle.bus.externs.values().any(|external| {
                (self.bundle.sandbox.is_some()
                    && store.privacy(external.path) == Some(crate::PathPrivacy::Secret))
                    || !store.can_bind_bundle_extern(external.path, &external.contract, true)
            })
        {
            return None;
        }
        let old = &self.bundle.program;
        let exclusive_rom =
            Arc::strong_count(&self.bundle.rom) == 1 && Arc::weak_count(&self.bundle.rom) == 0;
        let (expressions_changed, styles_changed, mut changed, ink_edits) = if let Some(reverse) =
            &self.bundle.lifecycle.presentation_sites.reverse_ink_edit
            && reverse.previous.matches(bundle)
        {
            if reverse.edits.bases.is_some() && !self.host.mods.is_empty() {
                return None;
            }
            (false, false, reverse.dags.clone(), reverse.edits.clone())
        } else {
            let expressions_changed = !old.same_expression_layout(bundle)
                || old.section(SectionKind::FlatExprDag)
                    != bundle.section(SectionKind::FlatExprDag);
            let styles_changed = old.section(SectionKind::SkinAndKeyframe)
                != bundle.section(SectionKind::SkinAndKeyframe);
            let mut changed = changed_dags(old, bundle, expressions_changed)?;
            let ink_edits = self.prepare_ink_changes(bundle, &mut changed)?;
            (expressions_changed, styles_changed, changed, ink_edits)
        };
        let rom = if styles_changed {
            if !self.bundle.choreography.is_empty() {
                return None;
            }
            let contrast_guards = pools::collect_contrast_guards(bundle);
            if contrast_guards != self.bundle.pools.contrast_guards {
                return None;
            }
            let rom = rom::Templates::read(bundle).ok()?;
            if pools::collect_contrast_bodies(&rom, &contrast_guards)
                != self.bundle.pools.contrast_bodies
            {
                return None;
            }
            if !self.bundle.rom.same_style_sites(&rom) {
                return None;
            }
            Some(Arc::new(rom))
        } else if !ink_edits.patches.is_empty() && !exclusive_rom {
            // Event snapshots can share the parsed ROM. Replace the mount's ROM
            // without mutating shared snapshots so presentation reload stays local.
            Some(Arc::new(rom::Templates::read(bundle).ok()?))
        } else {
            None
        };
        let rom_view = rom.as_deref().unwrap_or(&self.bundle.rom);
        let pools = if old.section(SectionKind::RawTokenTables)
            != bundle.section(SectionKind::RawTokenTables)
        {
            // Active Mods keep their existing pool relocation and import admission.
            if !self.host.mods.is_empty() {
                return None;
            }
            let pools = pools::Pools::read(bundle, rom_view, options.schema_names, true).ok()?;
            for address in self.bundle.pools.changed_tokens(&pools)? {
                if let Some(readers) = self
                    .bundle
                    .lifecycle
                    .presentation_sites
                    .tokens
                    .get(&address)
                {
                    changed.extend_from_slice(readers);
                }
            }
            Some(Arc::new(pools))
        } else {
            None
        };
        let before = old.section(SectionKind::TextMetricsPool);
        let after = bundle.section(SectionKind::TextMetricsPool);
        let metrics_changed = before != after;
        if metrics_changed {
            let (before, after) = before.zip(after)?;
            if before.len() != after.len() || before.get(..16) != after.get(..16) {
                return None;
            }
            let (before, before_tail) = before
                .get(fret_loader::TEXT_METRICS_HEADER_LEN..)?
                .as_chunks::<{ fret_loader::TEXT_METRIC_RECORD_LEN }>();
            let (after, after_tail) = after
                .get(fret_loader::TEXT_METRICS_HEADER_LEN..)?
                .as_chunks::<{ fret_loader::TEXT_METRIC_RECORD_LEN }>();
            if !before_tail.is_empty() || !after_tail.is_empty() {
                return None;
            }
            for (index, (prior, next)) in before.iter().zip(after).enumerate() {
                if prior != next
                    && let Some(readers) = self
                        .bundle
                        .lifecycle
                        .presentation_sites
                        .metrics
                        .get(&(index as u32))
                {
                    changed.extend_from_slice(readers);
                }
            }
        }
        let image = style::Image {
            bundle,
            rom: rom_view,
            pools: pools.as_deref().unwrap_or(&self.bundle.pools),
        };
        let mut scratch = FrameScratchBytes::default();
        let affected = self.bundle.lifecycle.presentation_sites.affected(
            &changed,
            styles_changed,
            !self.bundle.choreography.is_empty(),
        )?;
        let event_nodes: FxHashSet<_> = self
            .bundle
            .lifecycle
            .events
            .event_sites
            .iter()
            .map(|site| site.node)
            .collect();
        // Reject ineligible nodes before reserving the PreparedNode staging buffer.
        for &index in &affected {
            let index = index as usize;
            let node = self.bundle.nodes.get(index)?;
            if !matches!(
                tree.kind(node.node),
                Some(NodeKind::Box | NodeKind::Text(_))
            ) || !node.visible
                || node.exiting
                || tree.is_exiting_subtree(node.node)
                || node.secret
                || node.defaults.editor.is_some()
                || tree.text_edit(node.node).is_some()
                || node.part_name.is_some()
                || node.self_part.is_some()
                || node.has_hud_scale()
                || node.host_container
                || node.material
                || self
                    .bundle
                    .lifecycle
                    .structure
                    .caller_styles
                    .contains_key(&index)
                || event_nodes.contains(&index)
                || (!self.host.mods.is_empty() && !node.parts.is_empty())
            {
                return None;
            }
        }
        let mut nodes = Vec::with_capacity(affected.len());
        for index in affected.into_iter().map(|index| index as usize) {
            nodes.push(
                self.prepare_presentation_node(index, image, tree, store, &mut scratch)
                    .ok()?,
            );
        }
        if dirty.has_missing_nodes(self, tree) {
            return None;
        }
        let relink = expressions_changed
            || styles_changed
            || metrics_changed
            || changed.iter().any(|&dag| {
                rom_view.reads_keyed_table(bundle, dag)
                    || environment_units(old, dag) != environment_units(bundle, dag)
            });
        let reverse_dags = (!relink
            && rom.is_none()
            && pools.is_none()
            && !ink_edits.patches.is_empty()
            && !ink_edits.patches.spilled()
            && !changed.spilled())
        .then_some(changed);
        Some(PresentationReload {
            bundle: bundle.clone(),
            host_schema_pin: options.host_schema_hash,
            rom,
            ink_edits,
            reverse_dags,
            pools,
            nodes,
            relink,
            preserve_entrances: false,
        })
    }

    fn prepare_ink_changes(
        &self,
        bundle: &FretBundle,
        changed: &mut SmallVec<[u32; 4]>,
    ) -> Option<InkEdits> {
        let old_rom = self.bundle.program.section(SectionKind::TemplateRom);
        let new_rom = bundle.section(SectionKind::TemplateRom);
        let old_ink = self.bundle.program.section(SectionKind::InkAndGradient);
        let new_ink = bundle.section(SectionKind::InkAndGradient);
        let inks_changed = old_ink != new_ink;
        if !inks_changed && old_rom == new_rom {
            return Some(InkEdits::default());
        }
        let before = parse_solid_inks(old_ink)?;
        let after = parse_solid_inks(new_ink)?;
        if inks_changed && !bundle.theme_patches().is_empty() {
            return None;
        }
        let resized = before.rgba.len() != after.rgba.len();
        // Active Mods were relocated against the old static pool size.
        if resized && !self.host.mods.is_empty() {
            return None;
        }
        self.bundle
            .lifecycle
            .presentation_sites
            .check_ink_templates(before, after)?;
        let mut edits = InkEdits {
            bases: resized.then_some([
                u32::try_from(before.rgba.len()).ok()?,
                u32::try_from(after.rgba.len()).ok()?,
            ]),
            ..InkEdits::default()
        };
        if inks_changed && old_rom == new_rom {
            Sites::extend_ink_changes(&self.bundle.rom, before, after, changed)?;
            return Some(edits);
        }
        diff_template_rom_solid_inks(self, old_rom?, new_rom?, before, after, changed, &mut edits)?;
        if inks_changed {
            // Skins and keyframes are outside TemplateRom and still use the original slots.
            for owner in self
                .bundle
                .rom
                .owners
                .values()
                .filter(|owner| matches!(owner.records[0].tag, rom::SKIN | rom::KEYFRAMES))
            {
                for binding in &owner.bindings {
                    if binding.pool == 3
                        && InkSlotId(binding.handle).is_static()
                        && !fret_loader::InkSlotId(binding.handle).is_sentinel_range()
                    {
                        let slot = binding.handle as usize;
                        if before.rgba.get(slot)? != after.rgba.get(slot)? {
                            changed.push(binding.dag);
                        }
                    }
                }
            }
        }
        Some(edits)
    }

    fn same_mount_options(&self, options: BundleMountOptions<'_>) -> bool {
        let BundleMountOptions {
            parent: _,
            extern_paths,
            actions,
            tags,
            parameters,
            allow_incomplete_parameters,
            record_fields,
            package,
            schema_names,
            inherited_row_themes,
            row_context,
            host_schema_hash: _,
            environment,
            input_roles,
            presentation_seat,
            textures,
            icons,
            named_icons,
            cursors,
            materials,
            virtual_adapters,
            virtual_measured_capacity,
            max_mount_nodes,
            profile,
            sandbox,
            namespace,
            capture_properties,
        } = options;
        fn unique<K: std::hash::Hash + Eq>(keys: impl Iterator<Item = K>) -> bool {
            let mut seen = FxHashSet::default();
            keys.into_iter().all(|key| seen.insert(key))
        }
        self.bundle.sandbox.is_none()
            && sandbox.is_none()
            && namespace.is_none()
            && self.bundle.tags.len() == tags.len()
            && self
                .bundle
                .tags
                .iter()
                .zip(tags)
                .all(|(old, new)| old.is_compatible_with(new))
            && self.host.inputs.textures.len() == textures.len()
            && unique(textures.iter().map(|(k, _)| k))
            && textures
                .iter()
                .all(|(digest, texture)| self.host.inputs.textures.get(digest) == Some(texture))
            && self.host.inputs.icons.len() == icons.len()
            && unique(icons.iter().map(|(k, _)| k))
            && icons
                .iter()
                .all(|(digest, icon)| self.host.inputs.icons.get(digest) == Some(icon))
            && self.host.inputs.named_icons.len() == named_icons.len()
            && unique(named_icons.iter().map(|(name, _)| name))
            && named_icons
                .iter()
                .all(|(name, icon)| self.host.inputs.named_icons.get(*name) == Some(icon))
            && self.host.inputs.cursors.len() == cursors.len()
            && unique(cursors.iter().map(|(k, _)| k))
            && cursors
                .iter()
                .all(|(digest, icon)| self.host.inputs.cursors.get(digest) == Some(icon))
            && self.bundle.bus.material_bindings.is_empty()
            && materials.is_empty()
            && self.bundle.virtual_revisions.keys().all(|adapter| {
                let old = self.host.virtual_adapters.get(adapter);
                let next = virtual_adapters.and_then(|adapters| adapters.get(adapter));
                match (old, next) {
                    (Some(old), Some(next)) => old.same_admitted_snapshot(next),
                    (None, None) => true,
                    _ => false,
                }
            })
            && self.host.inputs.virtual_measured_capacity == virtual_measured_capacity
            && self.host.inputs.max_mount_nodes == max_mount_nodes
            && self.host.inputs.profile == profile
            && self.host.environment == environment
            && self.host.inputs.input_roles == input_roles
            && self.host.inputs.presentation_seat == presentation_seat
            && self.host.inputs.capture_properties == capture_properties
            && super::reload::PriorOwnershipSnapshot::new(self).matches_package(package)
            && self.host.inputs.entry.allow_incomplete_parameters == allow_incomplete_parameters
            && row_context.is_none_or(|row| row.style == self.bundle.root_style)
            && self.bundle.inherited_row_themes.as_slice() == inherited_row_themes
            && self
                .host
                .inputs
                .entry
                .schema_names
                .iter()
                .map(smol_str::SmolStr::as_str)
                .eq(schema_names.iter().copied())
            && self
                .host
                .inputs
                .entry
                .parameters
                .iter()
                .map(|(name, value)| (name.as_str(), value))
                .eq(parameters.iter().map(|(name, value)| (*name, value)))
            && self.bundle.record_fields.len() == record_fields.len()
            && unique(record_fields.iter().map(|(k, _)| k))
            && record_fields.iter().all(|(ty, names)| {
                self.bundle.record_fields.get(ty).is_some_and(|fields| {
                    fields
                        .iter()
                        .map(smol_str::SmolStr::as_str)
                        .eq(names.iter().copied())
                })
            })
            && self.bundle.bus.externs.len() == extern_paths.len()
            && self
                .bundle
                .bus
                .externs
                .values()
                .all(|external| extern_paths.contains(&external.path))
            && self.bundle.bus.action_keys.len() == actions.len()
            && unique(actions.iter())
            && actions
                .iter()
                .all(|name| self.bundle.bus.action_keys.contains_key(*name))
    }

    pub(crate) fn same_global_provenance(&self, bundle: &FretBundle) -> bool {
        super::reload::PriorOwnershipSnapshot::new(self).same_global_provenance(bundle)
    }

    fn same_linkage(&self, bundle: &FretBundle) -> bool {
        use SectionKind::*;

        let old = &self.bundle.program;
        if old.header().binding_hash != bundle.header().binding_hash
            || old.admission() != bundle.admission()
            || old.header().uses_hdr_color != bundle.header().uses_hdr_color
            || old.section(TemplateRom).map(<[u8]>::len)
                != bundle.section(TemplateRom).map(<[u8]>::len)
            || ![
                TypeAndSchemaTable,
                AssetAndFontTable,
                SizingAndCalcPool,
                HostBusBindings,
                I18nCatalog,
                ModOverrides,
                ControllerWireTable,
                StateScopeTable,
                ThemePatchTable,
            ]
            .into_iter()
            .all(|section| old.section(section) == bundle.section(section))
        {
            return false;
        }
        let symbols = if old.asset_count() != 0
            || old.font_count() != 0
            || self.bundle.schema_count != 0
            || old.section(I18nCatalog).is_some()
            || self.bundle.pools.counts.text_metrics_base != 0
        {
            old.symbol_count()
        } else {
            self.bundle.rom.symbol_limit
        };
        old.same_symbol_prefix(bundle, symbols) && old.same_locales(bundle)
    }

    pub(crate) fn publish_presentation_reload(
        &mut self,
        prepared: PresentationReload,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), super::BundleError> {
        let PresentationReload {
            bundle,
            host_schema_pin,
            rom,
            ink_edits,
            reverse_dags,
            pools,
            nodes,
            relink,
            preserve_entrances,
        } = prepared;
        // Preflight every fallible target before mutating mount or tree state.
        if rom.is_none() && !ink_edits.patches.is_empty() {
            if Arc::strong_count(&self.bundle.rom) != 1 || Arc::weak_count(&self.bundle.rom) != 0 {
                return Err(rom::INVALID.into());
            }
            for patch in &ink_edits.patches {
                let owner = self
                    .bundle
                    .rom
                    .owners
                    .get(&patch.owner)
                    .ok_or(rom::INVALID)?;
                if patch.bindings.start > patch.bindings.end
                    || patch.bindings.end as usize > owner.bindings.len()
                {
                    return Err(rom::INVALID.into());
                }
            }
        }
        for prepared_node in &nodes {
            let node = self
                .bundle
                .nodes
                .get(prepared_node.index)
                .ok_or(rom::INVALID)?;
            if tree.kind(node.node).is_none() {
                return Err(super::tree_error(fret_core::TreeError::MissingNode));
            }
            if let Some(super::style::StagedEditorText::Public(text)) = &prepared_node.text {
                let len = u32::try_from(text.len()).map_err(|_| rom::INVALID)?;
                fret_core::runtime::StrRef::from_rom(0, len).ok_or(rom::INVALID)?;
            }
        }
        if relink {
            self.collect_pending_invalidation(tree, store);
        }
        if let Some(rom) = rom {
            self.bundle.rom = rom;
        } else if !ink_edits.patches.is_empty() {
            let rom = Arc::get_mut(&mut self.bundle.rom).ok_or(rom::INVALID)?;
            let mut cursor = 0;
            while cursor < ink_edits.patches.len() {
                let owner_id = ink_edits.patches[cursor].owner;
                let mut end = cursor + 1;
                while end < ink_edits.patches.len() && ink_edits.patches[end].owner == owner_id {
                    end += 1;
                }
                let group = &ink_edits.patches[cursor..end];
                let owner = rom.owners.get_mut(&owner_id).ok_or(rom::INVALID)?;
                if let [patch] = group {
                    for binding in &mut owner.bindings
                        [patch.bindings.start as usize..patch.bindings.end as usize]
                    {
                        if binding.pool == 3 && binding.handle == patch.old_handle {
                            binding.handle = patch.new_handle;
                        }
                    }
                } else {
                    // Patches start in binding order. At most one range is active per source handle.
                    let mut pending = group.iter().peekable();
                    let mut active = FxHashMap::default();
                    let start = group[0].bindings.start;
                    let end = group.iter().map(|p| p.bindings.end).max().unwrap_or(start);
                    for index in start..end {
                        while let Some(patch) = pending.next_if(|p| p.bindings.start == index) {
                            active.insert(patch.old_handle, (patch.bindings.end, patch.new_handle));
                        }
                        let binding = &mut owner.bindings[index as usize];
                        if binding.pool == 3
                            && let Some(&(until, target)) = active.get(&binding.handle)
                            && index < until
                        {
                            binding.handle = target;
                        }
                    }
                }
                cursor = end;
            }
        }
        let static_ink_base = ink_edits.bases.map(|[_, next]| next);
        // The reverse of this exact image pair has the same changed DAGs. The weak
        // identity keeps the proof tied to the verified bytes without retaining them.
        self.bundle.lifecycle.presentation_sites.reverse_ink_edit =
            reverse_dags.map(|dags| ReverseInkEdit {
                previous: self.bundle.program.image_ref(),
                edits: ink_edits.reverse(),
                dags,
            });
        self.bundle.program = bundle;
        #[cfg(feature = "source")]
        self.refresh_node_sources(tree);
        self.refresh_event_source_metadata();
        if let Some(pools) = pools {
            self.bundle.pools = pools;
            if let Some(owner) = self.publication_owner() {
                self.refresh_token_readbacks(store, owner);
            }
        } else if let Some(base) = static_ink_base {
            Arc::make_mut(&mut self.bundle.pools).counts.static_ink_base = base;
        }
        if let Some(base) = static_ink_base {
            self.bundle.end.static_ink_base = base;
        }
        self.publish_presentation_nodes(tree, store, nodes, preserve_entrances)?;
        self.publish_motion_faults(store);
        if relink {
            let previous = self.bundle.lifecycle.invalidation.take();
            self.bind_invalidation(tree, store);
            if let (Some(next), Some(previous)) =
                (&mut self.bundle.lifecycle.invalidation, previous)
            {
                next.inherit_pending(store, previous);
            }
            self.refresh_dirty_effects(tree, store)?;
        } else {
            self.sync_dynamic_textures(tree, store);
            self.bundle
                .lifecycle
                .scroll_queries
                .invalidate_style_values();
        }
        self.host.inputs.host_schema_pin = self.host.inputs.host_schema_pin.or(host_schema_pin);
        Ok(())
    }
}

impl super::Binding {
    pub(super) fn relinked(self, mount: &MountedBundle) -> Option<Self> {
        let owner = mount.bundle.rom.owners.get(&self.owner_id)?;
        owner.bindings.get(self.binding_index as usize).copied()
    }
}

impl super::build::DisplayTemplate {
    // Empty loops have no entries in Sites. Rebuild their constant proofs
    // lazily against the published image, including relocated ink handles.
    pub(super) fn relink(&mut self, mount: &MountedBundle) -> Option<()> {
        let props = if let Some(plan) = &self.initial {
            self.initial = Some(plan.relink(mount, &self.tag)?);
            self.initial.as_ref()?.props()
        } else {
            for prop in &mut self.props {
                prop.binding = prop.binding.relinked(mount)?;
                if !mount.display_prop_admissible(prop) {
                    return None;
                }
            }
            &self.props
        };
        self.direct = style::DirectPlan::link(&mount.bundle.program, props);
        self.features = super::dirty::Features::read(props);
        Some(())
    }
}

// These values project appearance without rebinding a node's routes or identity.
fn presentation_property(name: &str) -> bool {
    let prop = BuiltinProp::from_name(name);
    prop.is_some_and(BuiltinProp::is_presentation_only)
        // The staged projector also expands skin calls and renders plain text.
        || matches!(prop, Some(BuiltinProp::Skin | BuiltinProp::Text | BuiltinProp::Content))
        || matches!(name, "@transition:duration" | "@transition:curve")
}

// Identical instructions can read different length tags from the constant pool.
// Keep the constant fast path distinct from a linked DAG with no unit readers.
fn environment_units(bundle: &FretBundle, id: u32) -> Option<u8> {
    if bundle.constant_dag(id) {
        return None;
    }
    let dag = bundle.dag(id)?;
    Some(
        dag.ops
            .as_chunks::<8>()
            .0
            .iter()
            .zip(dag.reg_types)
            .fold(0, |mask, (op, &ty)| {
                mask | super::dirty::unit_mask(bundle, dag.const_base, op, ty, false)
            }),
    )
}

fn changed_dags(old: &FretBundle, next: &FretBundle, relink: bool) -> Option<SmallVec<[u32; 4]>> {
    if old.dag_count() != next.dag_count() {
        return None;
    }
    let before = old.constant_rows()?;
    let after = next.constant_rows()?;
    let text_changed = old.text_bytes() != next.text_bytes();
    let mut changed = SmallVec::new();
    if relink {
        for id in 0..old.dag_count() as u32 {
            let prior = old.dag(id)?;
            let new = next.dag(id)?;
            if (prior.owner, prior.kind, prior.result_ty) != (new.owner, new.kind, new.result_ty) {
                return None;
            }
            let prior_rows = old.dag_constants(id)?;
            let next_rows = next.dag_constants(id)?;
            if prior.ops != new.ops
                || !prior.same_sources(&new)
                || prior_rows.len() != next_rows.len()
                || prior_rows
                    .iter()
                    .zip(next_rows)
                    .any(|(a, b)| !same_constant(old, next, a, b, text_changed))
            {
                changed.push(id);
            }
        }
        return Some(changed);
    }
    if before.len() != after.len() {
        return None;
    }
    for (block, (before, after)) in before.chunks(64).zip(after.chunks(64)).enumerate() {
        if before == after {
            continue;
        }
        for (index, (before, after)) in before.iter().zip(after).enumerate() {
            if !same_constant(old, next, before, after, text_changed) {
                let dag = next.dag_using_constant((block * 64 + index) as u32)?;
                if changed.last() != Some(&dag) {
                    changed.push(dag);
                }
            }
        }
    }
    if text_changed {
        for &constant in next.string_constants() {
            let (before, after) = (&before[constant as usize], &after[constant as usize]);
            if before == after && literal_text(old, before) != literal_text(next, after) {
                changed.push(next.dag_using_constant(constant)?);
            }
        }
    }
    changed.sort_unstable();
    changed.dedup();
    Some(changed)
}

fn same_constant(
    old: &FretBundle,
    next: &FretBundle,
    a: &[u8; 24],
    b: &[u8; 24],
    text_changed: bool,
) -> bool {
    if a[2] == 1 && a[..8] == b[..8] && (text_changed || a != b) {
        literal_text(old, a) == literal_text(next, b)
    } else {
        a == b
    }
}

fn literal_text<'a>(bundle: &'a FretBundle, raw: &[u8; 24]) -> Option<&'a str> {
    bundle.string(SafeBytes::new(raw).u32_le(8)?)
}

#[derive(Clone, Copy)]
struct SolidInks<'a> {
    rgba: &'a [[u8; 16]],
    templates: InkTemplates<'a>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct InkTemplates<'a> {
    gradients: &'a [[u8; GRADIENT_TEMPLATE_LEN]],
    images: &'a [[u8; BG_IMAGE_TEMPLATE_LEN]],
}

fn parse_solid_inks(section: Option<&[u8]>) -> Option<SolidInks<'_>> {
    let Some(bytes) = section else {
        return Some(SolidInks {
            rgba: &[],
            templates: InkTemplates::default(),
        });
    };
    let mut reader = rom::Reader::new(bytes);
    let header = reader.record(16).ok()?;
    if header.word(12).ok()? != 0 {
        return None;
    }
    let rgba = reader
        .take(header.count(0).ok()?, 16)
        .ok()?
        .as_bytes()
        .as_chunks()
        .0;
    let gradients = reader
        .take(header.count(4).ok()?, GRADIENT_TEMPLATE_LEN)
        .ok()?
        .as_bytes()
        .as_chunks()
        .0;
    let images = reader
        .take(header.count(8).ok()?, BG_IMAGE_TEMPLATE_LEN)
        .ok()?
        .as_bytes()
        .as_chunks()
        .0;
    reader.done().ok()?;
    Some(SolidInks {
        rgba,
        templates: InkTemplates { gradients, images },
    })
}

fn diff_template_rom_solid_inks(
    mount: &MountedBundle,
    old_rom: &[u8],
    new_rom: &[u8],
    before: SolidInks<'_>,
    after: SolidInks<'_>,
    changed: &mut SmallVec<[u32; 4]>,
    edits: &mut InkEdits,
) -> Option<()> {
    let mut old = rom::Reader::new(old_rom);
    let mut new = rom::Reader::new(new_rom);
    let header = old.record(16).ok()?;
    if header.as_bytes() != new.record(16).ok()?.as_bytes() {
        return None;
    }
    let check_unchanged = !after.rgba.starts_with(before.rgba);
    for _ in 0..header.count(0).ok()? {
        diff_owner_solid_inks(
            mount,
            &mut old,
            &mut new,
            [before.rgba, after.rgba],
            check_unchanged,
            changed,
            edits,
        )?;
    }
    let tables = header.count(4).ok()?.checked_add(header.count(8).ok()?)?;
    if old.take(tables, 24).ok()?.as_bytes() != new.take(tables, 24).ok()?.as_bytes() {
        return None;
    }
    for _ in 0..header.count(12).ok()? {
        diff_owner_solid_inks(
            mount,
            &mut old,
            &mut new,
            [before.rgba, after.rgba],
            check_unchanged,
            changed,
            edits,
        )?;
    }
    old.done().ok()?;
    new.done().ok()?;
    Some(())
}

fn diff_owner_solid_inks(
    mount: &MountedBundle,
    old: &mut rom::Reader<'_>,
    new: &mut rom::Reader<'_>,
    [before_rgba, after_rgba]: [&[[u8; 16]]; 2],
    check_unchanged: bool,
    changed: &mut SmallVec<[u32; 4]>,
    edits: &mut InkEdits,
) -> Option<()> {
    let header = old.record(16).ok()?;
    if header.as_bytes() != new.record(16).ok()?.as_bytes() {
        return None;
    }
    let owner = header.short(0).ok()?;
    let records = mount.bundle.rom.owners.get(&owner)?.record_bytes;
    if old.record(records).ok()?.as_bytes() != new.record(records).ok()?.as_bytes() {
        return None;
    }
    let count = header.count(8).ok()?;
    let old_rows = old.take(count, 20).ok()?.as_bytes().as_chunks::<20>().0;
    let new_rows = new.take(count, 20).ok()?.as_bytes().as_chunks::<20>().0;
    let mut by_old = FxHashMap::<u32, (u32, usize)>::default();
    let mut by_new = FxHashMap::<u32, u32>::default();
    const BLOCK: usize = 64;
    for (block, (old, new)) in old_rows
        .chunks(BLOCK)
        .zip(new_rows.chunks(BLOCK))
        .enumerate()
    {
        if !check_unchanged && old == new {
            by_old.clear();
            by_new.clear();
            continue;
        }
        for (offset, (prior, next)) in old.iter().zip(new).enumerate() {
            if prior[..16] != next[..16] {
                return None;
            }
            let old_handle = SafeBytes::new(prior).u32_le(16)?;
            let new_handle = SafeBytes::new(next).u32_le(16)?;
            let old_ink = InkSlotId(old_handle);
            let new_ink = InkSlotId(new_handle);
            let old_sentinel = fret_loader::InkSlotId(old_handle).as_sentinel();
            let new_sentinel = fret_loader::InkSlotId(new_handle).as_sentinel();
            let static_ink = prior[13] == 3 && old_ink.is_static();
            let matched = by_old
                .get(&old_handle)
                .copied()
                .filter(|&(to, _)| to == new_handle)
                .map(|(_, index)| index);
            if static_ink && matched.is_none() {
                if let Some((to, _)) = by_old.remove(&old_handle) {
                    by_new.remove(&to);
                }
                if let Some(from) = by_new.remove(&new_handle) {
                    by_old.remove(&from);
                }
            }
            if old_handle != new_handle {
                if !static_ink || !new_ink.is_static() {
                    return None;
                }
                let index = (block * BLOCK + offset) as u32;
                if let Some(patch_idx) = matched {
                    edits.patches[patch_idx].bindings.end = index + 1;
                } else {
                    let patch_idx = edits.patches.len();
                    edits.patches.push(InkHandlePatch {
                        owner,
                        old_handle,
                        new_handle,
                        bindings: index..index + 1,
                    });
                    by_old.insert(old_handle, (new_handle, patch_idx));
                    by_new.insert(new_handle, old_handle);
                }
            } else {
                if !static_ink || !check_unchanged {
                    continue;
                }
            }
            if old_sentinel != new_sentinel
                || (old_sentinel.is_none()
                    && before_rgba.get(old_handle as usize)?
                        != after_rgba.get(new_handle as usize)?)
            {
                changed.push(SafeBytes::new(prior).u32_le(4)?);
            }
        }
    }
    Some(())
}
