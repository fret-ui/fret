use crate::controls::props::OPEN;
use crate::controls::props::{TypedProps, value_props};
use fret_core::behaviors::PanelPresence;

use std::{collections::hash_map::Entry, time::Duration};

use fret_core::{
    ChangeReason, ChangeSource, CollectionTopology, EditPhase, FocusMode, ItemEligibility, NodeId,
    NodeStyle, OccupantEpoch, OccupantId, PseudoState as P, SeatId, SelectionCore, SelectionDelta,
    UiTree,
    behaviors::SelectionMode,
    input::ControlKeys,
    layout::{Display, Length},
    semantics::{Orientation, SemanticsActions as A, SemanticsFlags, SemanticsRole as R},
};
use fret_data::{
    DataStore, SandboxTags, UiValue, WriterAuthority,
    schema::{PropSpec, PropType},
};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;

use super::{BaseRuntime, RoutedInput, tabs::navigate_headers, within};
use crate::{
    ControlId, ControlKind, ControlPartSpec, ControlPortSpec, ControlProjector, ControlSpec,
    ControlState, EditKey, EditOrigin, EditProposal, PartBinding, PartCardinality as Count, PartId,
    PortDelta, PortKind, RowKey,
    controls::Behavior,
    projector::{Projection, activation},
    registry::{CONTENT, TRIGGER, project, schema_parts, value_ports},
};

const VALUES: ControlPortSpec = ControlPortSpec::value(PortKind::Value);
const HEADING: PartId = PartId("heading");
const ATTRS: &[&str] = &["data-state", "data-orientation"];
const PARTS: [ControlPartSpec; 2] = [
    ControlPartSpec::new(TRIGGER.0, Count::One),
    ControlPartSpec::new(CONTENT.0, Count::One),
];
const REPEATED: [ControlPartSpec; 3] = [
    ControlPartSpec::new(TRIGGER.0, Count::OneOrMore),
    ControlPartSpec::new(CONTENT.0, Count::OneOrMore),
    ControlPartSpec::new(HEADING.0, Count::ZeroOrMore),
];
const AXIS: PropSpec = PropSpec::new(
    "orientation",
    PropType::Enum(fret_data::runtime::controller_keywords::ORIENTATION),
);
const REVEAL: PropSpec = PropSpec::new("reveal-duration", PropType::Scalar);
const PROJECTIONS: [crate::ProjectionSpec; 3] = [
    project(None, R::Group, P::INVALID, ATTRS),
    project(Some(TRIGGER), R::Button, P::OPEN.union(P::INVALID), ATTRS),
    project(Some(CONTENT), R::Group, P::OPEN.union(P::INVALID), ATTRS),
];
const TRIGGER_WRAPPER: &[crate::ProjectionSpec] = &[project(
    Some(TRIGGER),
    R::Auto,
    P::OPEN.union(P::INVALID),
    ATTRS,
)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WrappedDisclosureState {
    pub(super) open: bool,
    pub(super) content: Option<NodeId>,
    pub(super) writable: bool,
    pub(super) locked: bool,
    pub(super) duplicate: bool,
    pub(super) accordion: bool,
    pub(super) orientation: Orientation,
}

pub(crate) const COLLAPSIBLE: ControlSpec = ControlSpec {
    tag: "collapsible",
    kind: ControlKind::Collapsible,
    sandbox_tag: SandboxTags::BOX,
    parts: &PARTS,
    schema_parts: &schema_parts(PARTS),
    ports: &value_ports(OPEN),
    properties: &[
        value_props(OPEN)[0],
        value_props(OPEN)[1],
        AXIS,
        REVEAL,
        PropSpec::new("atomic-change", PropType::Bool),
    ],
    projections: &PROJECTIONS,
    focus_owner: Some(TRIGGER),
    active_descendant_target: None,
    keyed_parts: &[],
    visual_outputs: ATTRS,
    parked_input_keepalive: false,
    metadata: crate::spec::TagMetadata::RESETTABLE,
};
pub(crate) const ACCORDION: ControlSpec = ControlSpec {
    tag: "accordion",
    kind: ControlKind::Accordion,
    sandbox_tag: SandboxTags::BOX,
    parts: &REPEATED,
    schema_parts: &[
        REPEATED[0].to_part_spec().with_paired_key(CONTENT.0),
        REPEATED[1].to_part_spec().with_paired_key(TRIGGER.0),
        REPEATED[2].to_part_spec(),
    ],
    ports: &value_ports(VALUES),
    properties: &[
        value_props(VALUES)[0],
        value_props(VALUES)[1],
        AXIS,
        REVEAL,
        PropSpec::new("multiple", PropType::Bool),
        PropSpec::new("collapsible", PropType::Bool),
        PropSpec::new("heading-level", PropType::Scalar),
    ],
    projections: &[
        PROJECTIONS[0],
        PROJECTIONS[1],
        PROJECTIONS[2],
        project(Some(HEADING), R::Heading, P::empty(), &[]),
    ],
    keyed_parts: &[TRIGGER, CONTENT],
    metadata: crate::spec::TagMetadata::EMPTY,
    ..COLLAPSIBLE
};

#[derive(Debug)]
pub(crate) struct Disclosure {
    accordion: bool,
    multiple: bool,
    collapsible: bool,
    atomic_change: bool,
    heading_level: usize,
    orientation: Orientation,
    duration: Duration,
    parts_dirty: bool,
    triggers: FxHashMap<RowKey, NodeId>,
    counterparts: FxHashMap<NodeId, NodeId>,
    duplicates: FxHashSet<NodeId>,
    selection: SelectionCore<RowKey>,
    selection_delta: SelectionDelta<RowKey>,
    last_accepted: Option<UiValue>,
    panels: FxHashMap<NodeId, Reveal>,
    moving: FxHashSet<NodeId>,
    wrapped_triggers: SmallVec<[(NodeId, OccupantId); 4]>,
}

const REVEAL_POS_EPS: f32 = 1e-4;
const REVEAL_VEL_EPS: f32 = 1e-3;

#[derive(Debug)]
struct Reveal {
    occupant: OccupantEpoch,
    spring: fret_core::behaviors::SpringState,
    pixel: Option<(Orientation, fret_core::behaviors::SpringState, f32)>,
    open: bool,
    frozen: Option<FrozenSize>,
}

#[derive(Debug)]
struct FrozenSize {
    axis: Orientation,
    size: Length,
    original: [Length; 4],
    grow: f32,
    slot: Option<fret_core::layout::AxisSizing>,
}

impl FrozenSize {
    fn slot(
        axis: Orientation,
        style: &mut NodeStyle,
    ) -> &mut Option<fret_core::layout::AxisSizing> {
        match axis {
            Orientation::Horizontal => &mut style.w,
            Orientation::Vertical => &mut style.h,
        }
    }

    fn fields(axis: Orientation, style: &mut NodeStyle) -> [&mut Length; 4] {
        if axis == Orientation::Vertical {
            [
                &mut style.height,
                &mut style.min_height,
                &mut style.max_height,
                &mut style.flex_basis,
            ]
        } else {
            [
                &mut style.width,
                &mut style.min_width,
                &mut style.max_width,
                &mut style.flex_basis,
            ]
        }
    }

    fn apply(&mut self, style: &mut NodeStyle, first: bool) {
        let imposed = fret_core::layout::AxisSizing::Length(self.size);
        let slot = Self::slot(self.axis, style);
        if first || *slot != Some(imposed) {
            self.slot = *slot;
            if slot.is_some() {
                *slot = Some(imposed);
            }
        }
        for (index, field) in Self::fields(self.axis, style).into_iter().enumerate() {
            let imposed = if index == 3 { Length::Auto } else { self.size };
            if first || *field != imposed {
                self.original[index] = *field;
                *field = imposed;
            }
        }
        if first || style.flex_grow != 0.0 {
            self.grow = std::mem::replace(&mut style.flex_grow, 0.0);
        }
    }

    fn restore(self, style: &mut NodeStyle) {
        let slot = Self::slot(self.axis, style);
        if *slot == Some(fret_core::layout::AxisSizing::Length(self.size)) {
            *slot = self.slot;
        }
        for (index, field) in Self::fields(self.axis, style).into_iter().enumerate() {
            let imposed = if index == 3 { Length::Auto } else { self.size };
            if *field == imposed {
                *field = self.original[index];
            }
        }
        if style.flex_grow == 0.0 {
            style.flex_grow = self.grow;
        }
    }
}

impl Reveal {
    fn new(occupant: OccupantEpoch, open: bool) -> Self {
        let rest = f32::from(open);
        Self {
            occupant,
            spring: fret_core::behaviors::SpringState::new(rest, rest),
            pixel: None,
            open,
            frozen: None,
        }
    }

    fn factor(&self) -> f32 {
        if !self.moving() {
            f32::from(self.open)
        } else {
            self.spring.pos.clamp(0.0, 1.0)
        }
    }

    fn natural_extent(&self, tree: &UiTree, node: NodeId, axis: Orientation) -> Option<f32> {
        let axis_index = usize::from(axis == Orientation::Vertical);
        tree.reveal_natural_extent(node, axis_index).or_else(|| {
            (!self.moving() && self.open)
                .then(|| Self::visible_extent(tree, node, axis))
                .flatten()
                .filter(|&v| v > 0.0 && v.is_finite())
        })
    }

    fn sync_pixel_target(&mut self, tree: &UiTree, node: NodeId, axis: Orientation) {
        if self.pixel.is_some_and(|(px_axis, _, _)| px_axis != axis) {
            self.pixel = None;
        }
        let natural = self.natural_extent(tree, node, axis);
        if let Some((_, px_spring, scale)) = &mut self.pixel {
            if let Some(nat) = natural {
                *scale = nat.max(1.0);
                px_spring.target = if self.open { nat } else { 0.0 };
            } else if !self.open {
                px_spring.target = 0.0;
            }
        } else if self.moving()
            && let Some(nat) = natural
        {
            let pos = (self.spring.pos.clamp(0.0, 1.0) * nat).max(0.0);
            let vel = self.spring.vel * nat;
            let target = if self.open { nat } else { 0.0 };
            self.pixel = Some((
                axis,
                fret_core::behaviors::SpringState { pos, vel, target },
                nat.max(1.0),
            ));
        }
    }

    fn set_open(&mut self, tree: &UiTree, node: NodeId, axis: Orientation, open: bool) {
        if self.open != open {
            let settled_extent = (!self.moving() && self.open)
                .then(|| Self::visible_extent(tree, node, axis))
                .flatten()
                .filter(|&v| v > 0.0 && v.is_finite());
            let axis_index = usize::from(axis == Orientation::Vertical);
            let natural = tree
                .reveal_natural_extent(node, axis_index)
                .or(settled_extent);
            self.open = open;
            self.spring.target = f32::from(open);
            if self.pixel.is_some_and(|(px_axis, _, _)| px_axis != axis) {
                self.pixel = None;
            }
            if let Some((_, px_spring, scale)) = &mut self.pixel {
                if let Some(nat) = natural {
                    *scale = nat.max(1.0);
                    px_spring.target = if open { nat } else { 0.0 };
                } else {
                    px_spring.target = if open { *scale } else { 0.0 };
                }
            } else if let Some(nat) = natural {
                let pos = (self.spring.pos.clamp(0.0, 1.0) * nat).max(0.0);
                let vel = self.spring.vel * nat;
                let target = if open { nat } else { 0.0 };
                self.pixel = Some((
                    axis,
                    fret_core::behaviors::SpringState { pos, vel, target },
                    nat.max(1.0),
                ));
            }
        }
    }

    fn snap_to(&mut self, open: bool) {
        let rest = f32::from(open);
        self.open = open;
        self.spring = fret_core::behaviors::SpringState::new(rest, rest);
        self.pixel = None;
    }

    fn moving(&self) -> bool {
        if let Some((_, px_spring, scale)) = self.pixel {
            let scale = scale.max(1.0);
            (px_spring.pos - px_spring.target).abs() > REVEAL_POS_EPS * scale
                || px_spring.vel.abs() > REVEAL_VEL_EPS * scale
        } else {
            (self.spring.pos - self.spring.target).abs() > REVEAL_POS_EPS
                || self.spring.vel.abs() > REVEAL_VEL_EPS
        }
    }

    fn advance(
        &mut self,
        tree: &UiTree,
        node: NodeId,
        axis: Orientation,
        dt_seconds: f32,
        duration: Duration,
        reduced: bool,
    ) {
        if reduced || duration.is_zero() || !dt_seconds.is_finite() {
            self.snap_to(self.open);
            return;
        }
        self.sync_pixel_target(tree, node, axis);
        // Critically damped (bounce = 0.0 -> damping = 1.0): zero overshoot into negative extent.
        let (response, damping) =
            fret_core::behaviors::SpringState::from_visual_duration(duration.as_secs_f32(), 0.0);
        if let Some((_, px_spring, scale)) = &mut self.pixel {
            px_spring.advance(dt_seconds, response, damping);
            if px_spring.pos < 0.0 {
                px_spring.pos = 0.0;
                if px_spring.vel < 0.0 {
                    px_spring.vel = 0.0;
                }
            }
            let norm_scale = (*scale).max(1.0);
            self.spring.pos = (px_spring.pos / norm_scale).clamp(0.0, 1.0);
            self.spring.vel = px_spring.vel / norm_scale;
            if !self.moving() {
                self.snap_to(self.open);
            }
        } else {
            self.spring.advance(dt_seconds, response, damping);
            if !self.moving() {
                self.snap_to(self.open);
            }
        }
    }

    fn visible_extent(tree: &UiTree, node: NodeId, axis: Orientation) -> Option<f32> {
        let bounds = tree.local_bounds(node)?;
        Some(if axis == Orientation::Vertical {
            bounds.height
        } else {
            bounds.width
        })
    }

    fn freeze(&mut self, tree: &mut UiTree, node: NodeId, axis: Orientation) {
        let natural = self.natural_extent(tree, node, axis).or_else(|| {
            let visible = Self::visible_extent(tree, node, axis)?;
            let factor = self.factor();
            (visible > 0.0 && factor > 0.0).then_some(visible / factor)
        });
        let Some(natural) = natural.filter(|&v| v > 0.0 && v.is_finite()) else {
            return;
        };
        let mut frozen = FrozenSize {
            axis,
            size: Length::Px(natural),
            original: [Length::Auto; 4],
            grow: 0.0,
            slot: None,
        };
        if let Ok(mut slot) = tree.node_mut(node) {
            let _ = slot.edit_style(|style| frozen.apply(style, true));
            self.frozen = Some(frozen);
        }
    }

    fn update(&mut self, tree: &mut UiTree, node: NodeId, axis: Orientation) {
        self.sync_pixel_target(tree, node, axis);
        let moving = self.moving();
        if !moving {
            self.pixel = None;
        }
        let (start_extent, factor) = if moving {
            if let Some((_, px_spring, _)) = self.pixel {
                (Some(px_spring.pos.max(0.0)), 0.0)
            } else {
                (None, self.factor())
            }
        } else {
            (None, f32::from(self.open))
        };
        let axis_index = usize::from(axis == Orientation::Vertical);
        tree.set_reveal_start_extent(node, axis_index, start_extent);
        tree.set_reveal_start_extent(node, 1 - axis_index, None);
        if let Some(owner) = tree
            .occupant_id(node)
            .filter(|owner| owner.epoch == self.occupant)
        {
            tree.set_panel_presence(
                owner,
                if self.open || moving {
                    PanelPresence::InFlowReveal
                } else {
                    PanelPresence::Park {
                        reserve_layout: false,
                    }
                },
            );
        }
        if let Ok(mut slot) = tree.node_mut(node) {
            if self
                .frozen
                .as_ref()
                .is_some_and(|freeze| self.open || !moving || freeze.axis != axis)
                && let Some(frozen) = self.frozen.take()
            {
                let _ = slot.edit_style(|style| frozen.restore(style));
            } else if let Some(frozen) = &mut self.frozen {
                let _ = slot.edit_style(|style| frozen.apply(style, false));
            }
            let factor = if moving {
                UiValue::F64(f64::from(factor.min(1.0 - f32::EPSILON)))
            } else {
                UiValue::Null
            };
            let (property, other) = if axis == Orientation::Vertical {
                ("reveal-height", "reveal-width")
            } else {
                ("reveal-width", "reveal-height")
            };
            let _ = slot.apply_property(other, &UiValue::Null);
            let _ = slot.apply_property(property, &factor);
        }
    }
}

impl Disclosure {
    pub(crate) fn new(kind: ControlKind) -> Self {
        Self {
            accordion: kind == ControlKind::Accordion,
            multiple: false,
            collapsible: true,
            atomic_change: false,
            heading_level: 3,
            orientation: Orientation::Vertical,
            duration: Duration::from_millis(160),
            parts_dirty: true,
            triggers: FxHashMap::default(),
            counterparts: FxHashMap::default(),
            duplicates: FxHashSet::default(),
            selection: SelectionCore::new(SelectionMode::Single),
            selection_delta: SelectionDelta::default(),
            last_accepted: None,
            panels: FxHashMap::default(),
            moving: FxHashSet::default(),
            wrapped_triggers: SmallVec::new(),
        }
    }

    pub(super) fn is_moving(&self) -> bool {
        !self.moving.is_empty()
    }

    pub(super) fn is_display_contents(tree: &UiTree, node: NodeId) -> bool {
        matches!(tree.effective_layout_display(node), Some(Display::Contents))
    }

    pub(super) fn wrapped_trigger_for(&self, wrapper: NodeId) -> Option<OccupantId> {
        self.wrapped_triggers
            .iter()
            .find_map(|&(node, occupant)| (node == wrapper).then_some(occupant))
    }

    pub(super) fn effective_trigger(&self, tree: &UiTree, trigger: NodeId) -> NodeId {
        self.wrapped_trigger_for(trigger)
            .filter(|occupant| occupant.is_live_in(tree))
            .map_or(trigger, |occupant| occupant.node)
    }

    fn effective_trigger_ref<'a>(&'a self, tree: &UiTree, trigger: &'a NodeId) -> &'a NodeId {
        self.wrapped_triggers
            .iter()
            .find_map(|(node, occupant)| {
                (*node == *trigger && occupant.is_live_in(tree)).then_some(&occupant.node)
            })
            .unwrap_or(trigger)
    }

    pub(in crate::runtime) fn take_wrapped_triggers(
        &mut self,
    ) -> SmallVec<[(NodeId, OccupantId); 4]> {
        std::mem::take(&mut self.wrapped_triggers)
    }

    pub(in crate::runtime) fn take_wrapped_trigger_for(
        &mut self,
        wrapper: NodeId,
    ) -> Option<OccupantId> {
        let index = self
            .wrapped_triggers
            .iter()
            .position(|&(node, _)| node == wrapper)?;
        Some(self.wrapped_triggers.swap_remove(index).1)
    }

    fn is_owned_part(
        &self,
        keys: &crate::runtime::PartKeys,
        tree: &UiTree,
        root: NodeId,
        part: &PartBinding,
        parts: &[PartBinding],
    ) -> bool {
        if is_inside_content(tree, root, part.node, parts) {
            return false;
        }
        if self.accordion && matches!(part.owner.part, TRIGGER | CONTENT) {
            return keys.contains_key(&part.node);
        }
        true
    }

    pub(super) fn is_owned_trigger(
        &self,
        tree: &UiTree,
        control: &ControlState,
        node: NodeId,
    ) -> bool {
        control
            .parts
            .iter()
            .find(|part| part.node == node && part.owner.part == TRIGGER)
            .is_some_and(|part| {
                self.is_owned_part(&control.keys, tree, control.root, part, &control.parts)
                    && !self.duplicates.contains(&node)
            })
    }

    fn wrapped_state_for(
        &self,
        tree: &UiTree,
        control: &ControlState,
        wrapper: NodeId,
    ) -> Option<WrappedDisclosureState> {
        if tree
            .semantic_flags(control.root)
            .contains(SemanticsFlags::HIDDEN)
            || tree
                .semantic_flags(wrapper)
                .contains(SemanticsFlags::HIDDEN)
        {
            return None;
        }
        let duplicate = self.duplicates.contains(&wrapper);
        let open = !duplicate
            && self.open(
                control.controlled_value().accepted,
                control.keys.get(&wrapper),
            );
        let locked = self.locked(open);
        let disabled = tree
            .semantic_flags(control.root)
            .contains(SemanticsFlags::DISABLED)
            || tree
                .semantic_flags(wrapper)
                .contains(SemanticsFlags::DISABLED)
            || tree.pseudo_state(wrapper).contains(P::DISABLED);
        Some(WrappedDisclosureState {
            open,
            content: self.counterparts.get(&wrapper).copied(),
            writable: control.writable() && !disabled,
            locked,
            duplicate,
            accordion: self.accordion,
            orientation: self.orientation,
        })
    }

    pub(crate) fn configure(&mut self, prop: TypedProps<impl Fn(&str) -> UiValue>) {
        self.orientation = prop.orientation("orientation", Orientation::Vertical);
        let multiple = prop.bool("multiple", false);
        if self.multiple != multiple {
            self.multiple = multiple;
            self.selection = SelectionCore::new(if multiple {
                SelectionMode::Multiple
            } else {
                SelectionMode::Single
            });
        }
        self.collapsible = prop.bool("collapsible", true);
        self.atomic_change = prop.bool("atomic-change", false);
        self.heading_level = prop
            .finite_f64("heading-level")
            .filter(|level| (1.0..=6.0).contains(level) && level.fract() == 0.0)
            .map_or(3, |level| level as usize);
        self.duration = prop.clamped_duration_ms("reveal-duration", 160, Duration::MAX);
        self.parts_dirty = true;
    }

    pub(crate) fn default_value(&self) -> UiValue {
        if self.accordion {
            if self.multiple {
                UiValue::List(Default::default())
            } else {
                UiValue::Null
            }
        } else {
            UiValue::Bool(false)
        }
    }

    pub(crate) fn accepts(&self, value: &UiValue) -> bool {
        if !self.accordion {
            return matches!(value, UiValue::Bool(_));
        }
        if self.multiple {
            let mut seen = FxHashSet::default();
            value.as_list().is_some_and(|items| {
                items.iter().all(|item| {
                    RowKey::from_value(item)
                        .is_some_and(|key| self.triggers.contains_key(&key) && seen.insert(key))
                })
            })
        } else {
            self.has_key(value) || self.collapsible && *value == UiValue::Null
        }
    }

    fn has_key(&self, value: &UiValue) -> bool {
        RowKey::from_value(value).is_some_and(|key| self.triggers.contains_key(&key))
    }

    fn locked(&self, open: bool) -> bool {
        self.accordion && !self.multiple && !self.collapsible && open
    }

    fn normalize<'a>(
        &self,
        value: &UiValue,
        fallback: impl FnOnce() -> Option<&'a RowKey>,
    ) -> UiValue {
        if !self.accordion {
            return if self.accepts(value) {
                value.clone()
            } else {
                self.last_accepted.clone().unwrap_or(UiValue::Bool(false))
            };
        }
        let value = match value {
            UiValue::Str(_)
            | UiValue::I64(_)
            | UiValue::U64(_)
            | UiValue::Null
            | UiValue::List(_) => value,
            _ => self.last_accepted.as_ref().unwrap_or(&UiValue::Null),
        };
        if self.multiple {
            if self.accepts(value) {
                return value.clone();
            }
            let mut seen = FxHashSet::default();
            return crate::controls::props::list_or_single(value)
                .iter()
                .filter(|item| {
                    RowKey::from_value(item)
                        .is_some_and(|key| self.triggers.contains_key(&key) && seen.insert(key))
                })
                .cloned()
                .collect::<Vec<_>>()
                .into();
        }
        let first = |value: &UiValue| {
            crate::controls::props::list_or_single(value)
                .iter()
                .find(|item| self.has_key(item))
                .cloned()
        };
        first(value)
            .or_else(|| {
                if self.collapsible {
                    return None;
                }
                self.last_accepted
                    .as_ref()
                    .and_then(first)
                    .or_else(|| fallback().map(RowKey::to_value))
            })
            .unwrap_or_default()
    }

    fn sync_selection(
        &mut self,
        keys: &crate::runtime::PartKeys,
        value: &UiValue,
        parts: &[PartBinding],
    ) {
        if !self.accordion || self.last_accepted.as_ref() == Some(value) {
            return;
        }
        let topology = SectionTopology {
            parts,
            keys,
            triggers: &self.triggers,
        };
        self.selection.clear(&mut self.selection_delta);
        for key in crate::controls::props::list_or_single(value)
            .iter()
            .filter_map(RowKey::from_value)
        {
            self.selection
                .add(&key, &topology, &mut self.selection_delta);
        }
    }

    fn sync_parts(
        &mut self,
        keys: &crate::runtime::PartKeys,
        tree: &mut UiTree,
        root: NodeId,
        parts: &[crate::PartBinding],
    ) {
        self.parts_dirty = false;
        self.triggers.clear();
        self.counterparts.clear();
        self.duplicates.clear();
        let mut content = FxHashSet::default();
        let mut panels = FxHashSet::default();
        let mut trigger = None;
        for part in parts.iter().filter(|part| {
            part.owner.part == TRIGGER && !is_inside_content(tree, root, part.node, parts)
        }) {
            if !self.accordion {
                trigger = Some(part.node);
            } else if let Some(key) = keys.get(&part.node) {
                match self.triggers.entry(key.clone()) {
                    Entry::Vacant(entry) => {
                        entry.insert(part.node);
                    }
                    Entry::Occupied(_) => {
                        self.duplicates.insert(part.node);
                    }
                }
            }
        }
        for part in parts {
            if part.owner.part != CONTENT || !self.is_owned_part(keys, tree, root, part, parts) {
                continue;
            }
            panels.insert(part.node);
            let trigger = if self.accordion {
                keys.get(&part.node).and_then(|key| {
                    if !content.insert(key) {
                        self.duplicates.insert(part.node);
                        return None;
                    }
                    self.triggers.get(key).copied()
                })
            } else {
                trigger
            };
            if let Some(trigger) = trigger {
                self.counterparts.insert(trigger, part.node);
                self.counterparts.insert(part.node, trigger);
            }
        }
        self.panels.retain(|node, reveal| {
            if panels.contains(node) {
                return true;
            }
            if tree.occupant_epoch(*node) == Some(reveal.occupant) {
                reveal.snap_to(true);
                reveal.update(tree, *node, self.orientation);
            }
            false
        });
        self.moving.retain(|node| panels.contains(node));
    }

    fn key_matches(value: &UiValue, key: &RowKey) -> bool {
        match (value, key) {
            (UiValue::Str(value), RowKey::String(key)) => value.as_ref() == key.as_str(),
            (UiValue::I64(value), RowKey::Int(key)) => value == key,
            (UiValue::U64(value), RowKey::Uint(key)) => value == key,
            _ => false,
        }
    }

    fn open(&self, value: &UiValue, key: Option<&RowKey>) -> bool {
        if !self.accordion {
            return *value == UiValue::Bool(true);
        }
        key.is_some_and(|key| self.selection.contains(key))
    }

    fn accordion_value(
        &self,
        keys: &crate::runtime::PartKeys,
        value: &UiValue,
        trigger: NodeId,
    ) -> Option<UiValue> {
        let key = keys.get(&trigger)?;
        let open = self.selection.contains(key);
        if self.duplicates.contains(&trigger) || self.locked(open) {
            return None;
        }
        if self.multiple {
            let mut values = value.as_list().unwrap_or_default().to_vec();
            if open {
                values.retain(|item| !Self::key_matches(item, key));
            } else {
                values.push(key.to_value());
            }
            Some(UiValue::List(values.into()))
        } else if open {
            Some(UiValue::Null)
        } else {
            Some(key.to_value())
        }
    }

    pub(crate) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        // The open/value port controls disclosure presentation. It does not govern edits inside
        // disclosed descendants.
        let pseudo = control.projected_state() - P::READ_ONLY;
        projector.project(
            tree,
            control.spec,
            control.root,
            None,
            Projection {
                pseudo,
                ..Default::default()
            },
        );
        for binding in &control.parts {
            if !self.is_owned_part(&control.keys, tree, control.root, binding, &control.parts) {
                continue;
            }
            let node = binding.node;
            if binding.owner.part == HEADING {
                let mut projection = Projection::default();
                projection.semantics.level = Some(self.heading_level);
                projector.project(tree, control.spec, node, Some(HEADING), projection);
                continue;
            }
            let duplicate = self.duplicates.contains(&node);
            let open = !duplicate
                && self.open(control.controlled_value().accepted, control.keys.get(&node));
            let mut projection = Projection {
                pseudo,
                state: Some(if open { "open" } else { "closed" }),
                ..Default::default()
            };
            projection.pseudo.set(P::OPEN, open);
            projection
                .pseudo
                .set(P::INVALID, duplicate || control.issue().is_some());
            projection.semantics.orientation = Some(self.orientation);
            if binding.owner.part == TRIGGER {
                let wrapper = Self::is_display_contents(tree, node);
                tree.set_control_suppress_default_click(node, wrapper);
                if wrapper {
                    tree.set_control_focus_mode(node, None);
                    tree.set_control_activation(node, false);
                    tree.set_control_keys(node, ControlKeys::empty());
                    let spec = ControlSpec {
                        projections: TRIGGER_WRAPPER,
                        ..*control.spec
                    };
                    projector.project(tree, &spec, node, Some(TRIGGER), projection);
                    continue;
                }
                activation(
                    tree,
                    node,
                    FocusMode::All,
                    if self.accordion {
                        ControlKeys::SPACE | super::roving_keys(self.orientation)
                    } else {
                        ControlKeys::SPACE
                    },
                );
                projection
                    .semantics
                    .controls
                    .extend(self.counterparts.get(&node).copied());
                projection.semantics.aria_disabled = duplicate || self.locked(open);
                projection.semantics.focus_when_disabled = self.locked(open)
                    && !tree.authored_semantics(node).is_some_and(|semantics| {
                        semantics
                            .flags
                            .contains(fret_core::semantics::SemanticsFlags::DISABLED)
                    });
                if control.writable() && !projection.semantics.aria_disabled {
                    projection.semantics.actions =
                        A::ACTIVATE | if open { A::COLLAPSE } else { A::EXPAND };
                }
            } else {
                projection.semantics.inert = !open;
                if self.accordion {
                    projection.semantics.labelled_by = self
                        .counterparts
                        .get(&node)
                        .copied()
                        .map(|trigger| self.effective_trigger(tree, trigger));
                }
            }
            projector.project(
                tree,
                control.spec,
                node,
                Some(binding.owner.part),
                projection,
            );
        }
    }
}

struct SectionTopology<'a> {
    parts: &'a [PartBinding],
    keys: &'a FxHashMap<NodeId, RowKey>,
    triggers: &'a FxHashMap<RowKey, NodeId>,
}

impl CollectionTopology<RowKey> for SectionTopology<'_> {
    fn eligibility(&self, key: &RowKey) -> ItemEligibility {
        // External selections may expand disabled sections. Input separately checks the trigger.
        if self.triggers.contains_key(key) {
            ItemEligibility::EXISTS | ItemEligibility::VISIBLE | ItemEligibility::SELECTABLE
        } else {
            ItemEligibility::empty()
        }
    }

    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a RowKey>
    where
        RowKey: 'a,
    {
        self.parts.iter().filter_map(|part| {
            if part.owner.part != TRIGGER {
                return None;
            }
            let key = self.keys.get(&part.node)?;
            (self.triggers.get(key) == Some(&part.node)).then_some(key)
        })
    }
}

impl BaseRuntime {
    pub(super) fn sync_disclosure(&mut self, tree: &mut UiTree, id: ControlId) {
        let control = &mut self.controls[id];
        let Behavior::Disclosure(disclosure) = &mut control.behavior else {
            return;
        };
        if disclosure.parts_dirty {
            let root = control.root;
            disclosure.sync_parts(&control.keys, tree, root, &control.parts);
        }
        let cancelled = disclosure.accordion
            && control
                .value_state
                .logical_draft()
                .is_some_and(|value| !disclosure.accepts(value));
        if cancelled {
            self.cancel(tree, id, true);
        }
        let control = &mut self.controls[id];
        let Behavior::Disclosure(disclosure) = &mut control.behavior else {
            return;
        };
        let canonical = if control.value_state.secret {
            UiValue::Null
        } else {
            disclosure.normalize(control.value_state.controlled_value().accepted, || {
                let topology = SectionTopology {
                    parts: &control.parts,
                    keys: &control.keys,
                    triggers: &disclosure.triggers,
                };
                topology
                    .presentation_order()
                    .find(|&key| {
                        !tree
                            .pseudo_state(disclosure.triggers[key])
                            .contains(P::DISABLED)
                    })
                    .or_else(|| topology.presentation_order().next())
                    .and_then(|key| disclosure.triggers.get_key_value(key).map(|(key, _)| key))
            })
        };
        disclosure.sync_selection(&control.keys, &canonical, &control.parts);
        if let Some(raw) =
            self.delta
                .normalize_value(id, &mut control.value_state.accepted, &canonical, true)
            && let Some(port) = control.spec.value_port()
        {
            self.delta.ports.push(PortDelta::ValueChanged {
                control: id,
                port: port.name,
                previous: raw,
                current: canonical.clone(),
                revision: control.value_state.revision,
                source: control.value_state.source,
                reason: control.value_state.reason,
            });
        }
        disclosure.last_accepted = (!control.value_state.secret).then_some(canonical);
        let mut recoveries = smallvec::SmallVec::<[_; 2]>::new();
        let mut updates = smallvec::SmallVec::<[_; 4]>::new();
        let immediate = disclosure.duration.is_zero() || tree.reduced_motion();
        let root = control.root;
        for part in &control.parts {
            if part.owner.part != CONTENT
                || !disclosure.is_owned_part(&control.keys, tree, root, part, &control.parts)
            {
                continue;
            }
            let node = part.node;
            let Some(occupant) = tree.occupant_epoch(node) else {
                continue;
            };
            let key = control.keys.get(&node);
            let open = !disclosure.duplicates.contains(&node)
                && disclosure.open(&control.value_state.accepted, key);
            let focus_target = disclosure
                .counterparts
                .get(&node)
                .copied()
                .map(|trigger| disclosure.effective_trigger(tree, trigger));
            let entry = disclosure.panels.entry(node);
            let added = match &entry {
                Entry::Vacant(_) => true,
                Entry::Occupied(entry) => entry.get().occupant != occupant,
            };
            let reveal = entry.or_insert_with(|| Reveal::new(occupant, open));
            if reveal.occupant != occupant {
                if let Some(frozen) = reveal.frozen.take()
                    && let Ok(mut slot) = tree.node_mut(node)
                {
                    let _ = slot.edit_style(|style| frozen.restore(style));
                }
                *reveal = Reveal::new(occupant, open);
            }
            let changed = reveal.open != open;
            if reveal.open && !open {
                if let Some(focus_target) = focus_target {
                    recoveries.extend(
                        tree.focused_seats()
                            .filter(|(_, focused)| within(tree, *focused, node))
                            .map(|(seat, _)| (seat, focus_target)),
                    );
                }
                if !immediate && reveal.frozen.is_none() {
                    reveal.freeze(tree, node, disclosure.orientation);
                }
            }
            reveal.set_open(tree, node, disclosure.orientation, open);
            if immediate {
                reveal.snap_to(open);
            }
            if added || changed || reveal.frozen.is_some() || disclosure.moving.contains(&node) {
                updates.push(node);
            }
        }
        for (seat, trigger) in recoveries {
            let surface = super::presenting_root(tree, control.root);
            let _ = tree.set_focus_for_seat(surface, seat, trigger);
        }
        for node in updates {
            if let Some(reveal) = disclosure.panels.get_mut(&node) {
                reveal.update(tree, node, disclosure.orientation);
                if reveal.moving() {
                    disclosure.moving.insert(node);
                } else {
                    disclosure.moving.remove(&node);
                }
            }
        }
        if !disclosure.moving.is_empty() {
            if self.timed.insert(tree, id, control.root) {
                tree.request_anim_frame(control.root);
            } else {
                self.advance_disclosure(tree, id, Duration::MAX);
            }
        } else {
            self.timed.remove(&id);
        }
        self.sync_wrapped_disclosure_triggers(tree, id);
    }

    pub(in crate::runtime) fn find_wrapped_disclosure_trigger(
        &self,
        tree: &UiTree,
        wrapper: NodeId,
    ) -> Option<OccupantId> {
        if !Disclosure::is_display_contents(tree, wrapper) {
            return None;
        }
        let mut current = *tree.children(wrapper).first()?;
        loop {
            let descend = if tree.layers().is_layer_root(current) || !tree.is_available(current) {
                false
            } else if (self.is_wrappable_button_trigger(current)
                || (self.control(current).is_none()
                    && self.part_owner(current).is_none()
                    && tree
                        .style(current)
                        .is_some_and(|style| style.focus_mode != FocusMode::None)
                    && tree.eligibility(current).is_focus_eligible()))
                && let Some(occupant) = tree.occupant_id(current)
            {
                return Some(occupant);
            } else {
                true
            };
            current = next_subtree_node(tree, wrapper, current, descend)?;
        }
    }

    fn sync_wrapped_disclosure_triggers(&mut self, tree: &mut UiTree, id: ControlId) {
        let same = {
            let control = &self.controls[id];
            let root = control.root;
            let Behavior::Disclosure(disclosure) = &control.behavior else {
                return;
            };
            let mut iter = control.parts.iter().filter_map(|part| {
                (part.owner.part == TRIGGER
                    && disclosure.is_owned_part(&control.keys, tree, root, part, &control.parts))
                .then(|| {
                    self.find_wrapped_disclosure_trigger(tree, part.node)
                        .map(|occupant| (part.node, occupant))
                })
                .flatten()
            });
            disclosure
                .wrapped_triggers
                .iter()
                .all(|expected| iter.next().as_ref() == Some(expected))
                && iter.next().is_none()
        };
        if !same {
            let mut next: SmallVec<[(NodeId, OccupantId); 4]> = SmallVec::new();
            {
                let control = &self.controls[id];
                let root = control.root;
                let Behavior::Disclosure(disclosure) = &control.behavior else {
                    return;
                };
                for part in &control.parts {
                    if part.owner.part == TRIGGER
                        && disclosure.is_owned_part(&control.keys, tree, root, part, &control.parts)
                        && let Some(occupant) =
                            self.find_wrapped_disclosure_trigger(tree, part.node)
                    {
                        next.push((part.node, occupant));
                    }
                }
            }
            let previous = {
                let Behavior::Disclosure(disclosure) = &mut self.controls[id].behavior else {
                    return;
                };
                std::mem::replace(&mut disclosure.wrapped_triggers, next)
            };
            for &(old_wrapper, old) in &previous {
                let still_wrapped = match &self.controls[id].behavior {
                    Behavior::Disclosure(disclosure) => disclosure
                        .wrapped_triggers
                        .iter()
                        .any(|&(_, current)| current == old),
                    _ => false,
                };
                if !still_wrapped {
                    self.cancel_delegated_gestures_for_target(
                        tree,
                        id,
                        old_wrapper,
                        Some(old.node),
                    );
                    self.reproject_wrapped_disclosure_target(tree, old, id, None);
                }
            }
        }
        let len = match &self.controls[id].behavior {
            Behavior::Disclosure(disclosure) => disclosure.wrapped_triggers.len(),
            _ => return,
        };
        for index in 0..len {
            let (wrapper, occupant) = match &self.controls[id].behavior {
                Behavior::Disclosure(disclosure) => disclosure.wrapped_triggers[index],
                _ => return,
            };
            let expected = self.controls.get(id).and_then(|control| {
                let Behavior::Disclosure(disclosure) = &control.behavior else {
                    return None;
                };
                disclosure.wrapped_state_for(tree, control, wrapper)
            });
            self.reproject_wrapped_disclosure_target(tree, occupant, id, expected);
        }
    }

    pub(in crate::runtime) fn reproject_wrapped_disclosure_target(
        &mut self,
        tree: &mut UiTree,
        target: OccupantId,
        owner_id: ControlId,
        expected: Option<WrappedDisclosureState>,
    ) {
        if !target.is_live_in(tree) {
            return;
        }
        let child_control = self
            .part_owner(target.node)
            .map(|owner| owner.control)
            .or_else(|| self.control(target.node))
            .filter(|&child| child != owner_id);
        if let Some(child_id) = child_control {
            if let Some(control) = self.controls.get(child_id)
                && let Behavior::Choices(choices) = &control.behavior
                && choices.wrapped_disclosure() == expected
            {
                return;
            }
            self.project(tree, child_id);
            return;
        }
        let Some(state) = expected else {
            tree.set_control_semantics(target.node, None);
            tree.set_control_activation(target.node, false);
            tree.set_control_keys(target.node, ControlKeys::empty());
            tree.set_control_focus_mode(target.node, None);
            return;
        };
        let keys = if state.accordion {
            ControlKeys::SPACE | super::roving_keys(state.orientation)
        } else {
            ControlKeys::SPACE
        };
        activation(tree, target.node, FocusMode::All, keys);
        let mut semantics = tree
            .control_semantics(target.node)
            .cloned()
            .unwrap_or_default();
        if semantics.role == R::Auto {
            semantics.role = R::Button;
        }
        semantics.controls.clear();
        semantics.controls.extend(state.content);
        semantics.owned.insert(P::OPEN);
        semantics.state.set(P::OPEN, state.open);
        semantics.orientation = Some(state.orientation);
        semantics.aria_disabled = state.duplicate || state.locked;
        semantics.focus_when_disabled = state.locked
            && !tree
                .authored_semantics(target.node)
                .is_some_and(|s| s.flags.contains(SemanticsFlags::DISABLED));
        semantics.actions = if state.writable && !semantics.aria_disabled {
            A::ACTIVATE | if state.open { A::COLLAPSE } else { A::EXPAND }
        } else {
            A::empty()
        };
        tree.set_control_semantics(target.node, Some(semantics));
    }

    pub(super) fn wrapped_disclosure_owner(
        &self,
        tree: &UiTree,
        target: NodeId,
    ) -> Option<(ControlId, NodeId)> {
        let mut cursor = tree.parent(target);
        while let Some(node) = cursor {
            if let Some(owner) = self.part_owner(node)
                && owner.part == TRIGGER
                && let Some(control) = self.controls.get(owner.control)
                && let Behavior::Disclosure(disclosure) = &control.behavior
                && disclosure.is_owned_part(
                    &control.keys,
                    tree,
                    control.root,
                    &PartBinding { node, owner },
                    &control.parts,
                )
                && self
                    .find_wrapped_disclosure_trigger(tree, node)
                    .is_some_and(|wrapped| wrapped.node == target && wrapped.is_live_in(tree))
            {
                return Some((owner.control, node));
            }
            if tree.layers().is_layer_root(node) {
                break;
            }
            cursor = tree.parent(node);
        }
        None
    }

    pub(super) fn wrapped_disclosure_state(
        &self,
        tree: &UiTree,
        target: NodeId,
    ) -> Option<WrappedDisclosureState> {
        let (id, wrapper) = self.wrapped_disclosure_owner(tree, target)?;
        let control = self.controls.get(id)?;
        let Behavior::Disclosure(disclosure) = &control.behavior else {
            return None;
        };
        disclosure.wrapped_state_for(tree, control, wrapper)
    }

    pub(super) fn has_wrapped_disclosure_action(&self, tree: &UiTree, target: NodeId) -> bool {
        self.wrapped_disclosure_state(tree, target)
            .is_some_and(|state| state.writable && !state.locked && !state.duplicate)
    }

    pub(super) fn activate_wrapped_disclosure_trigger(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        origin: EditOrigin,
    ) -> Option<EditKey> {
        let (id, wrapper) = self.wrapped_disclosure_owner(tree, origin.target)?;
        self.activate_disclosure_wrapper(tree, store, id, wrapper, origin)
    }

    fn activate_disclosure_wrapper(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        wrapper: NodeId,
        origin: EditOrigin,
    ) -> Option<EditKey> {
        self.retire_stale_edit(tree, id);
        let owner = self.part_owner(wrapper)?;
        if owner.control != id || owner.part != TRIGGER {
            return None;
        }
        let control = self.controls.get(id)?;
        let Behavior::Disclosure(disclosure) = &control.behavior else {
            return None;
        };
        if !disclosure.is_owned_part(
            &control.keys,
            tree,
            control.root,
            &PartBinding {
                node: wrapper,
                owner,
            },
            &control.parts,
        ) {
            return None;
        }
        let state = disclosure.wrapped_state_for(tree, control, wrapper)?;
        if !state.writable || state.locked || state.duplicate {
            return None;
        }
        let accepted = control.accepted_value();
        let reason = ChangeReason::TriggerToggle;
        let proposal = if disclosure.accordion {
            EditProposal::absolute(
                disclosure.accordion_value(&control.keys, accepted, wrapper)?,
                EditPhase::Commit,
                reason,
            )
        } else {
            let open = disclosure.open(accepted, None);
            control.propose_open(store, Some(open), !open, reason)?
        };
        if disclosure.atomic_change
            && let Some(occupant) = tree.occupant_id(control.root)
            && let authority @ (WriterAuthority::HostPath(path)
            | WriterAuthority::ProjectedHostPath { local: path, .. }) =
                self.resolve_writer_authority(tree, store, occupant)
        {
            return self.submit_queued_commit(
                tree,
                id,
                origin,
                proposal,
                authority,
                store.vector_projection(path),
            );
        }
        self.commit_atomic_edit(tree, store, id, origin, proposal)
    }

    pub(super) fn sync_disclosure_layout(&mut self, tree: &UiTree) {
        for id in self.timed.ids() {
            let Some(control) = self.controls.get_mut(id) else {
                continue;
            };
            let Behavior::Disclosure(disclosure) = &mut control.behavior else {
                continue;
            };
            let axis = disclosure.orientation;
            for &node in &disclosure.moving {
                if let Some(reveal) = disclosure.panels.get_mut(&node) {
                    reveal.sync_pixel_target(tree, node, axis);
                }
            }
        }
    }

    pub(super) fn advance_disclosure(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        elapsed: Duration,
    ) {
        let control = &mut self.controls[id];
        let Behavior::Disclosure(disclosure) = &mut control.behavior else {
            return;
        };
        let reduced = tree.reduced_motion();
        let snap_all = elapsed == Duration::MAX;
        let dt_seconds = if snap_all {
            f32::INFINITY
        } else {
            elapsed.as_secs_f32()
        };
        let mut retired = false;
        disclosure.moving.retain(|node| {
            let Some(reveal) = disclosure.panels.get_mut(node) else {
                return false;
            };
            if tree.occupant_epoch(*node) != Some(reveal.occupant) {
                retired = true;
                return false;
            }
            reveal.advance(
                tree,
                *node,
                disclosure.orientation,
                dt_seconds,
                disclosure.duration,
                reduced || snap_all,
            );
            reveal.update(tree, *node, disclosure.orientation);
            reveal.moving()
        });
        if retired {
            self.project(tree, id);
        } else if disclosure.moving.is_empty() {
            self.timed.remove(&id);
        } else {
            tree.request_anim_frame(control.root);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn activate_disclosure(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        id: ControlId,
        target: NodeId,
        seat: SeatId,
        source: ChangeSource,
    ) -> Option<EditKey> {
        let owner = self.part_owner(target)?;
        if owner.control != id || owner.part != TRIGGER {
            return None;
        }
        {
            let control = self.controls.get(id)?;
            let Behavior::Disclosure(disclosure) = &control.behavior else {
                return None;
            };
            if !disclosure.is_owned_part(
                &control.keys,
                tree,
                control.root,
                &PartBinding {
                    node: target,
                    owner,
                },
                &control.parts,
            ) || disclosure.duplicates.contains(&target)
            {
                return None;
            }
        }
        if Disclosure::is_display_contents(tree, target) {
            let wrapped = match &self.controls.get(id)?.behavior {
                Behavior::Disclosure(disclosure) => disclosure.effective_trigger(tree, target),
                _ => return None,
            };
            return self.activate_disclosure_wrapper(
                tree,
                store,
                id,
                target,
                EditOrigin {
                    target: wrapped,
                    surface,
                    seat,
                    source,
                },
            );
        }
        self.retire_stale_edit(tree, id);
        let control = &self.controls[id];
        let Behavior::Disclosure(disclosure) = &control.behavior else {
            return None;
        };
        let accepted = control.accepted_value();
        let reason = ChangeReason::TriggerToggle;
        let proposal = if disclosure.accordion {
            EditProposal::absolute(
                disclosure.accordion_value(&control.keys, accepted, target)?,
                EditPhase::Commit,
                reason,
            )
        } else {
            let open = disclosure.open(accepted, None);
            control.propose_open(store, Some(open), !open, reason)?
        };
        let origin = EditOrigin {
            target,
            surface,
            seat,
            source,
        };
        if disclosure.atomic_change
            && let Some(occupant) = tree.occupant_id(control.root)
            && let authority @ (WriterAuthority::HostPath(path)
            | WriterAuthority::ProjectedHostPath { local: path, .. }) =
                self.resolve_writer_authority(tree, store, occupant)
        {
            return self.submit_queued_commit(
                tree,
                id,
                origin,
                proposal,
                authority,
                store.vector_projection(path),
            );
        }
        self.commit_atomic_edit(tree, store, id, origin, proposal)
    }

    pub(super) fn route_disclosure(&mut self, input: &mut RoutedInput<'_>) -> bool {
        let Some(target) = input.tree.input_control_key() else {
            return false;
        };
        let disc_id = self
            .part_owner(target)
            .filter(|owner| {
                owner.part == TRIGGER && {
                    let control = &self.controls[owner.control];
                    matches!(
                        &control.behavior,
                        Behavior::Disclosure(disclosure)
                            if disclosure.is_owned_part(&control.keys,
                                input.tree,
                                control.root,
                                &PartBinding {
                                    node: target,
                                    owner: *owner,
                                },
                                &control.parts,
                            ) && !disclosure.duplicates.contains(&target)
                    )
                }
            })
            .map(|owner| owner.control)
            .or_else(|| {
                self.wrapped_disclosure_owner(input.tree, target)
                    .map(|(id, _)| id)
            });
        let Some(disc_id) = disc_id else {
            return false;
        };
        let control = &self.controls[disc_id];
        let Behavior::Disclosure(disclosure) = &control.behavior else {
            return false;
        };
        let Some(key) = input.key() else {
            return false;
        };
        let seat = input.seat;
        let triggers = control
            .parts
            .iter()
            .filter(|part| {
                part.owner.part == TRIGGER
                    && disclosure.is_owned_part(
                        &control.keys,
                        input.tree,
                        control.root,
                        part,
                        &control.parts,
                    )
                    && !disclosure.duplicates.contains(&part.node)
            })
            .map(|part| disclosure.effective_trigger_ref(input.tree, &part.node));
        navigate_headers(
            input.tree,
            input.surface,
            seat,
            triggers,
            target,
            &key,
            disclosure.orientation,
        )
        .is_some_and(|node| input.tree.set_focus_for_seat(input.surface, seat, node))
    }
}

fn next_subtree_node(
    tree: &UiTree,
    root: NodeId,
    mut current: NodeId,
    descend: bool,
) -> Option<NodeId> {
    if descend && let Some(&first_child) = tree.children(current).first() {
        return Some(first_child);
    }
    loop {
        let parent = tree.parent(current)?;
        let siblings = tree.children(parent);
        if let Some(pos) = siblings.iter().position(|&node| node == current)
            && let Some(&next) = siblings.get(pos + 1)
        {
            return Some(next);
        }
        if parent == root {
            return None;
        }
        current = parent;
    }
}

fn is_inside_content(tree: &UiTree, root: NodeId, node: NodeId, parts: &[PartBinding]) -> bool {
    std::iter::successors(tree.parent(node), |&ancestor| tree.parent(ancestor))
        .take_while(|&ancestor| ancestor != root)
        .any(|ancestor| {
            parts
                .iter()
                .any(|part| part.owner.part == CONTENT && part.node == ancestor)
        })
}
