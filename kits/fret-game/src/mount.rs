//! Binds game projections to authored parts of a retained surface.

use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, Ordering},
};

use fret_base::{ControlProjector, MountedParts, Projection};
use fret_core::{
    Direction, NodeId, OccupantId, UiTree, UiValue,
    layout::Length,
    semantics::{ControlSemantics, SemanticsNumeric},
    text::TextContent,
};
use fret_data::{
    DataStore, InstanceId, PathKey,
    patch::{CustomTagSpec, MountDelta},
    runtime::MountedBundle,
    schema::PartId,
    store::{StoreError, StoreId},
};
use fret_render::{Affine2d, BorderStyle, Color, DrawList, DropShadow};
use smallvec::SmallVec;
use smol_str::SmolStr;
use thiserror::Error;

use crate::{
    combat::{
        CombatFeed, DamageNumberPool, FeedEntry, FeedLane, MAX_DAMAGE_GLYPHS, format_damage_into,
    },
    compass::{CompassEdge, CompassProjection, Elevation},
    resource_bar::{ResourceBarProjection, fill_edge, project_edge},
    spatial::{WorldMarkerPlacement, WorldMarkerProjection},
    telemetry::ThreatRing,
    unit,
};

mod tags;

pub use tags::GAME_TAGS;
use tags::{COMBAT_FEED, COMPASS, DAMAGE, FILL_PARTS, RESOURCE, SLOT, THREATS, WORLD_MARKERS};

/// Reason a HUD controller cannot bind to the authored tree.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum HudMountError {
    /// The tracked mount, tree and store do not share a live binding.
    #[error("HUD binding requires its live, tracked blueprint mount and its owning tree and store")]
    WrongMount,
    /// The node does not carry a live registered game tag.
    #[error("node {0:?} is not a live, registered game tag")]
    UnknownTag(NodeId),
    /// A required named part is absent from the HUD.
    #[error("missing HUD part {0}")]
    MissingPart(&'static str),
    /// A slot lacks a nonnegative integer `item_key`.
    #[error("HUD slot {0:?} needs a nonnegative integer item_key")]
    InvalidSlot(NodeId),
    /// Two authored slots claim the same index.
    #[error("HUD slot index {0} is used more than once")]
    DuplicateSlot(usize),
}

#[derive(Debug)]
struct SlotText {
    occupant: OccupantId,
    // Only the ownership flag is shared through `&self`; the text lives in the exclusive tree.
    written: AtomicBool,
    baseline: SmolStr,
    is_glyph: bool,
}

impl SlotText {
    fn is_current(&self, tree: &UiTree, value: &str) -> bool {
        matches!(tree.text_content(self.occupant.node()), Some(TextContent::Plain(current)) if current == value)
    }

    fn write(&self, tree: &mut UiTree, value: SmolStr) {
        if tree
            .set_text_decorative_fixed(self.occupant.node(), value)
            .is_ok()
        {
            self.written.store(true, Ordering::Relaxed);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct MarkerPaint {
    border: Color,
    stroke: BorderStyle,
    shadow: Option<DropShadow>,
}

impl MarkerPaint {
    fn read(tree: &UiTree, pin: NodeId, glyph: NodeId) -> Option<Self> {
        let style = tree.style(pin)?;
        Some(Self {
            border: style.border_color,
            stroke: style
                .decoration
                .map_or(BorderStyle::Solid, |d| d.border_style),
            shadow: tree.style(glyph)?.drop_shadow,
        })
    }

    fn apply(self, tree: &mut UiTree, slot: &SlotPart) {
        let Some(text) = &slot.text else { return };
        if !slot.carrier.is_live_in(tree) || !text.occupant.is_live_in(tree) {
            return;
        }
        let pin = slot.carrier.node();
        let glyph = text.occupant.node();
        let Some(previous) = Self::read(tree, pin, glyph) else {
            return;
        };
        if previous.border != self.border || previous.stroke != self.stroke {
            let _ = tree.node_mut(pin).and_then(|mut part| {
                part.edit_style(|style| {
                    style.border_color = self.border;
                    style.decoration.get_or_insert_default().border_style = self.stroke;
                })
            });
        }
        if previous.shadow != self.shadow {
            let _ = tree
                .node_mut(glyph)
                .and_then(|mut part| part.edit_style(|style| style.drop_shadow = self.shadow));
        }
    }
}

#[derive(Debug)]
struct SlotPart {
    index: usize,
    carrier: OccupantId,
    release_opacity: f32,
    release_hidden: bool,
    marker: Option<MarkerPaint>,
    text: Option<SlotText>,
    label: Option<OccupantId>,
}

#[derive(Debug)]
enum PaintParts {
    Fills([OccupantId; 4], [f32; 2]),
    Slots(Vec<SlotPart>),
}

#[derive(Debug, Default)]
struct SlotOccupant {
    carrier: bool,
    label: bool,
    retained_carrier: bool,
    text: bool,
    retained_text: Option<SmolStr>,
    marker: Option<MarkerPaint>,
}

impl PaintParts {
    fn read(
        tree: &UiTree,
        store: &DataStore,
        mounted: &MountedBundle,
        parts: &MountedParts,
        spec: &CustomTagSpec,
    ) -> Result<Self, HudMountError> {
        if spec.tag == RESOURCE.tag {
            let resolve = |part: PartId| {
                parts
                    .part(part)
                    .and_then(|node| tree.occupant_id(node))
                    .ok_or(HudMountError::MissingPart(part.0))
            };
            let [current, ghost, preview, shield] = FILL_PARTS;
            let fills = [
                resolve(current)?,
                resolve(ghost)?,
                resolve(preview)?,
                resolve(shield)?,
            ];
            let opacity =
                [fills[2], fills[3]].map(|part| authored_opacity(mounted, store, part.node()));
            return Ok(Self::Fills(fills, opacity));
        }
        let projects_text =
            spec.tag == DAMAGE.tag || spec.tag == COMBAT_FEED.tag || spec.tag == WORLD_MARKERS.tag;
        let mut slots = Vec::new();
        for node in parts.nodes(SLOT) {
            let index = match mounted.active_prop(store, node, "item_key") {
                Some(UiValue::Str(value)) => value.parse::<usize>().ok(),
                Some(UiValue::I64(value)) => usize::try_from(value).ok(),
                Some(UiValue::U64(value)) => usize::try_from(value).ok(),
                _ => None,
            }
            .ok_or(HudMountError::InvalidSlot(node))?;
            let carrier = tree
                .occupant_id(node)
                .ok_or(HudMountError::InvalidSlot(node))?;
            // Use the active authored property even when a retained carrier is
            // being rebound with the controller's last projection still applied.
            let release_opacity = authored_opacity(mounted, store, node);
            let release_hidden = authored_aria_hidden(mounted, store, node);
            let marker_part = |part| {
                tree.children(node).iter().copied().find(|&child| {
                    spec.tag == WORLD_MARKERS.tag && mounted.part(child) == Some(part)
                })
            };
            let label = marker_part("marker_label").and_then(|id| tree.occupant_id(id));
            let text = if projects_text {
                let target = if spec.tag == WORLD_MARKERS.tag {
                    marker_part("glyph")
                } else {
                    find_slot_text(tree, mounted, node)
                };
                target
                    .and_then(|text| tree.occupant_id(text))
                    .map(|occupant| SlotText {
                        occupant,
                        written: AtomicBool::new(false),
                        is_glyph: spec.tag == WORLD_MARKERS.tag,
                        baseline: if spec.tag == WORLD_MARKERS.tag {
                            tree.text_content(occupant.node())
                                .map(|text| SmolStr::new(text.as_str()))
                                .unwrap_or_default()
                        } else {
                            SmolStr::default()
                        },
                    })
            } else {
                None
            };
            let marker = text
                .as_ref()
                .filter(|text| text.is_glyph)
                .and_then(|text| MarkerPaint::read(tree, node, text.occupant.node()));
            slots.push(SlotPart {
                marker,
                index,
                carrier,
                release_opacity,
                release_hidden,
                label,
                text,
            });
        }
        slots.sort_unstable_by_key(|slot| slot.index);
        if let Some(pair) = slots.windows(2).find(|pair| pair[0].index == pair[1].index) {
            return Err(HudMountError::DuplicateSlot(pair[0].index));
        }
        Ok(Self::Slots(slots))
    }

    fn release(
        &self,
        tree: &mut UiTree,
        channel: fret_core::AttrChannel,
        next: Option<&Self>,
        occupants: &mut HashMap<OccupantId, SlotOccupant>,
        spec: &CustomTagSpec,
    ) {
        let projects_semantics = spec.tag == COMBAT_FEED.tag || spec.tag == WORLD_MARKERS.tag;
        let projects_hidden = projects_semantics || spec.tag == COMPASS.tag;
        let mut release_carrier = |part: OccupantId, opacity, hidden: Option<bool>| {
            let retained = match next {
                Some(Self::Fills(fills, _)) => fills.contains(&part),
                Some(Self::Slots(_)) => occupants
                    .get_mut(&part)
                    .filter(|binding| binding.carrier)
                    .is_some_and(|binding| {
                        binding.retained_carrier = true;
                        true
                    }),
                None => false,
            };
            if !retained && part.is_live_in(tree) {
                paint(tree, part, Affine2d::IDENTITY, opacity);
                tree.clear_state_attr_channel(part.node(), channel);
                if let Some(hidden) = hidden {
                    tree.set_aria_hidden(part.node(), hidden);
                }
                if projects_semantics {
                    tree.set_control_semantics(part.node(), None);
                }
            }
        };
        match self {
            Self::Fills(fills, opacity) => {
                for (&fill, alpha) in
                    fills
                        .iter()
                        .zip([None, None, Some(opacity[0]), Some(opacity[1])])
                {
                    release_carrier(fill, alpha, None);
                }
                if next.is_none() {
                    for fill in &fills[..2] {
                        if fill.is_live_in(tree)
                            && let Some(edge) = fill_edge(tree, fill.node())
                        {
                            let rtl = tree.resolved_layout_direction(fill.node()) == Direction::Rtl;
                            project_edge(tree, edge, 0., 0., rtl);
                        }
                    }
                }
            }
            Self::Slots(slots) => {
                for slot in slots {
                    release_carrier(
                        slot.carrier,
                        Some(slot.release_opacity),
                        projects_hidden.then_some(slot.release_hidden),
                    );
                }
                for slot in slots {
                    if let Some(marker) = slot.marker {
                        if next.is_some()
                            && let Some(binding) = occupants.get_mut(&slot.carrier)
                            && binding.retained_carrier
                        {
                            binding.marker = Some(marker);
                        } else {
                            marker.apply(tree, slot);
                        }
                    }
                }
                for label in slots.iter().filter_map(|slot| slot.label) {
                    if label.is_live_in(tree)
                        && !(next.is_some() && occupants.get(&label).is_some_and(|part| part.label))
                    {
                        tree.set_paint_transform(label.node(), None);
                    }
                }
                for text in slots.iter().filter_map(|slot| slot.text.as_ref()) {
                    if !text.occupant.is_live_in(tree) {
                        continue;
                    }
                    let written = text.written.load(Ordering::Relaxed);
                    if next.is_some()
                        && let Some(binding) = occupants.get_mut(&text.occupant)
                        && binding.text
                    {
                        if written {
                            binding.retained_text = Some(text.baseline.clone());
                        }
                        continue;
                    }
                    if text.is_glyph {
                        tree.set_paint_transform(text.occupant.node(), None);
                    }
                    if written {
                        let _ = tree
                            .set_text_decorative_fixed(text.occupant.node(), text.baseline.clone());
                    }
                }
            }
        }
    }
}

fn authored_aria_hidden(mounted: &MountedBundle, store: &DataStore, node: NodeId) -> bool {
    mounted.authored_decorative(store, node).unwrap_or_else(|| {
        matches!(
            mounted.active_prop(store, node, "aria_hidden"),
            Some(UiValue::Bool(true))
        )
    })
}

fn authored_opacity(mounted: &MountedBundle, store: &DataStore, node: NodeId) -> f32 {
    match mounted
        .active_prop(store, node, "opacity")
        .and_then(|value| value.length())
    {
        Some(Length::Px(value)) => value.clamp(0.0, 1.0),
        _ => 1.0,
    }
}

fn marker_palette(tree: &UiTree, root: NodeId, spec: &CustomTagSpec) -> Option<OccupantId> {
    if spec.tag != WORLD_MARKERS.tag {
        return None;
    }
    let &palette = tree.children(root).first()?;
    (tree.key(palette) == Some("hud-marker-direction"))
        .then(|| tree.occupant_id(palette))
        .flatten()
}

fn high_contrast(tree: &UiTree, store: &DataStore, mounted: &MountedBundle, root: NodeId) -> bool {
    matches!(
        mounted.active_prop(store, root, "high_contrast"),
        Some(UiValue::Bool(true))
    ) || matches!(
        store
            .surface_environment_path(
                tree.id(),
                mounted.presenting_surface(),
                "$env.high-contrast"
            )
            .and_then(|path| store.get(path)),
        Some(UiValue::Bool(true))
    )
}

fn find_slot_text(tree: &UiTree, mounted: &MountedBundle, root: NodeId) -> Option<NodeId> {
    if matches!(tree.text_content(root), Some(TextContent::Plain(_))) {
        return Some(root);
    }
    let mut stack: SmallVec<[NodeId; 8]> = tree.children(root).iter().rev().copied().collect();
    while let Some(node) = stack.pop() {
        // Stop at nested controls, host boundaries, and focusable interactive subtrees so a slot
        // carrier never overwrites an embedded button or nested widget's label text.
        if mounted
            .tag(node)
            .is_some_and(|tag| !is_slot_layout_tag(tag))
        {
            continue;
        }
        if tree
            .style(node)
            .is_some_and(|style| style.focus_mode != fret_core::FocusMode::None)
        {
            continue;
        }
        if matches!(tree.text_content(node), Some(TextContent::Plain(_))) {
            return Some(node);
        }
        stack.extend(tree.children(node).iter().rev().copied());
    }
    None
}

fn is_slot_layout_tag(tag: &str) -> bool {
    matches!(
        tag,
        "frame" | "row" | "col" | "flow" | "stack" | "text" | "grid"
    )
}

fn is_descendant_of(tree: &UiTree, mut node: NodeId, ancestor: NodeId) -> bool {
    if node == ancestor {
        return true;
    }
    while let Some(parent) = tree.parent(node) {
        if parent == ancestor {
            return true;
        }
        node = parent;
    }
    false
}

/// Projection binding for one instance of a tag in [`GAME_TAGS`]. The host owns the controller.
///
/// Parts are fixed-layout paint carriers within the tag's coordinate system. Give each resource
/// fill the full track width and put the threat artwork above its slot's rotation origin.
/// A slot's `item_key` indexes the caller's markers or pool. Combat feeds use it to order
/// the available slots, so gaps in keys never consume entries. This binding drives the
/// carrier's transform and (for slots) opacity. Place decorative
/// styling and motion inside the carrier. Set `hit: .none` on passive tags.
///
/// For paint-only damage updates, use a `host_slot` carrier with a host-owned decorative text
/// child. Give that text child fixed pixel dimensions, clipping, and single-line typography.
#[derive(Debug)]
pub struct GameHudMount {
    instance: InstanceId,
    store: StoreId,
    root: OccupantId,
    spec: &'static CustomTagSpec,
    high_contrast: bool,
    marker_palette: Option<OccupantId>,
    parts: MountedParts,
    projector: ControlProjector,
    paint_parts: Option<PaintParts>,
    slot_occupants: HashMap<OccupantId, SlotOccupant>,
}

impl GameHudMount {
    /// Attaches to a blueprint mounted with change tracking so rebound parts can be synced.
    pub fn attach(
        tree: &mut UiTree,
        store: &DataStore,
        mounted: &MountedBundle,
        node: NodeId,
    ) -> Result<Self, HudMountError> {
        if mounted.tree_id() != tree.id() || !mounted.tracks_changes(store) {
            return Err(HudMountError::WrongMount);
        }
        if !mounted.owns_live_node(tree, node) {
            return Err(HudMountError::UnknownTag(node));
        }
        let spec = GAME_TAGS
            .iter()
            .find(|spec| {
                mounted.tag(node) == Some(spec.tag)
                    && mounted
                        .registered_tags()
                        .iter()
                        .any(|tag| tag.is_compatible_with(spec))
            })
            .ok_or(HudMountError::UnknownTag(node))?;
        let root = tree
            .occupant_id(node)
            .ok_or(HudMountError::UnknownTag(node))?;
        let parts = MountedParts::new(tree, mounted, node, spec);
        let paint_parts = PaintParts::read(tree, store, mounted, &parts, spec)?;
        let projector = ControlProjector::with_channel(tree, "fret.game");
        if spec.tag == COMBAT_FEED.tag
            && let PaintParts::Slots(slots) = &paint_parts
        {
            for slot in slots {
                project_feed_slot(tree, projector.channel(), slot.carrier, false, None);
            }
        }
        Ok(Self {
            instance: mounted.root_instance(),
            store: store.id(),
            root,
            spec,
            high_contrast: high_contrast(tree, store, mounted, node),
            marker_palette: marker_palette(tree, node, spec),
            parts,
            projector,
            paint_parts: Some(paint_parts),
            slot_occupants: HashMap::new(),
        })
    }

    /// Rebinds affected parts after a tracked mount delta, including compatible hot reloads.
    pub fn sync(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mounted: &MountedBundle,
        delta: &MountDelta,
    ) -> Result<(), HudMountError> {
        if self.root.tree() != tree.id()
            || self.store != store.id()
            || self.instance != mounted.root_instance()
            || mounted.tree_id() != tree.id()
        {
            return Err(HudMountError::WrongMount);
        }
        let node = self.root.node();
        let Some(root) = tree
            .occupant_id(node)
            .filter(|_| mounted.is_live_node(node) && mounted.tag(node) == Some(self.spec.tag))
        else {
            self.detach(tree);
            return Ok(());
        };
        self.high_contrast = high_contrast(tree, store, mounted, node);
        self.marker_palette = marker_palette(tree, node, self.spec);
        let rebound = self.parts.sync(tree, mounted, delta, &self.projector);
        let slot_text_changed = self.slots_need_refresh(tree, delta);
        if rebound
            || slot_text_changed
            || root != self.root
            || self.paint_parts.is_none()
            || delta
                .props_changed
                .iter()
                .any(|&node| self.parts.owns(tree, node))
        {
            self.root = root;
            let mut next = PaintParts::read(tree, store, mounted, &self.parts, self.spec);
            let channel = self.projector.channel();
            let combat_feed = self.spec.tag == COMBAT_FEED.tag;
            self.slot_occupants.clear();
            if let Ok(PaintParts::Slots(slots)) = &next {
                for slot in slots {
                    self.slot_occupants.entry(slot.carrier).or_default().carrier = true;
                    if let Some(label) = slot.label {
                        self.slot_occupants.entry(label).or_default().label = true;
                    }
                    if let Some(text) = &slot.text {
                        self.slot_occupants.entry(text.occupant).or_default().text = true;
                    }
                }
            }
            if let Some(old) = self.paint_parts.take() {
                old.release(
                    tree,
                    channel,
                    next.as_ref().ok(),
                    &mut self.slot_occupants,
                    self.spec,
                );
            }
            if let Ok(PaintParts::Slots(slots)) = &mut next {
                for slot in slots {
                    if let Some(text) = &mut slot.text
                        && let Some(baseline) = self
                            .slot_occupants
                            .get_mut(&text.occupant)
                            .and_then(|binding| binding.retained_text.take())
                    {
                        text.baseline = baseline;
                        text.written.store(true, Ordering::Relaxed);
                    }
                    let binding = &self.slot_occupants[&slot.carrier];
                    if binding.marker.is_some() {
                        slot.marker = binding.marker;
                    }
                    if combat_feed && !binding.retained_carrier {
                        project_feed_slot(tree, channel, slot.carrier, false, None);
                    }
                }
            }
            self.paint_parts = Some(next?);
        }
        Ok(())
    }

    /// Releases these controller-owned projections, including any parts still in the tree.
    pub fn detach(&mut self, tree: &mut UiTree) {
        if self.root.tree() == tree.id() {
            let channel = self.projector.channel();
            if let Some(parts) = self.paint_parts.take() {
                parts.release(tree, channel, None, &mut self.slot_occupants, self.spec);
            }
            self.parts.clear(tree, &self.projector);
        }
    }

    fn slots_need_refresh(&self, tree: &UiTree, delta: &MountDelta) -> bool {
        let Some(PaintParts::Slots(slots)) = self.paint_parts.as_ref() else {
            return false;
        };
        if slots.iter().any(|slot| {
            slot.text
                .as_ref()
                .is_some_and(|text| !text.occupant.is_live_in(tree))
        }) {
            return true;
        }
        delta
            .spawned
            .iter()
            .chain(&delta.dirty_parents)
            .chain(&delta.reordered)
            .chain(&delta.parts_changed)
            .copied()
            .any(|node| is_descendant_of(tree, node, self.root.node()))
    }

    /// Samples after the initial layout (or a resize) so the paint carriers have their extents.
    /// The progress indicator's label and descriptive text come from the authored root.
    pub fn project_resource(&self, tree: &mut UiTree, mut sample: ResourceBarProjection) -> bool {
        let Some(PaintParts::Fills(fills, opacity)) = self.live_parts(tree) else {
            return false;
        };
        if !fills.iter().all(|part| part.is_live_in(tree)) {
            return false;
        }
        sample.current = unit(sample.current);
        sample.ghost_trail = unit(sample.ghost_trail).max(sample.current);
        sample.preview = unit(sample.preview);
        sample.shield = unit(sample.shield);
        let spans = [
            [0.0, sample.current],
            [0.0, sample.ghost_trail],
            sample.preview_span(),
            [0.0, sample.shield],
        ];
        let rtl = tree.resolved_layout_direction(self.root.node()) == Direction::Rtl;
        for (fill, fraction, limit) in [
            (fills[0], sample.current, sample.ghost_trail),
            (fills[1], sample.ghost_trail, 1.0),
        ] {
            if let Some(edge) = fill_edge(tree, fill.node()) {
                project_edge(tree, edge, fraction, limit, rtl);
            }
        }
        for ((&part, [start, end]), alpha) in fills.iter().zip(spans).zip([
            None,
            None,
            (opacity[0] == 0.0).then_some(0.45),
            (opacity[1] == 0.0).then_some(1.0),
        ]) {
            let start_x = if rtl { 1.0 - end } else { start };
            let width = tree.local_bounds(part.node()).unwrap_or_default().width;
            paint(
                tree,
                part,
                Affine2d::from_cols([end - start, 0.0], [0.0, 1.0], [start_x * width, 0.0]),
                alpha,
            );
        }
        let mut projection = Projection::default();
        projection.semantics.numeric = Some(SemanticsNumeric::new(
            f64::from(sample.current) * 100.0,
            0.0,
            100.0,
            0.0,
        ));
        self.projector.project_part(
            tree,
            &self.parts,
            self.spec.projections(),
            self.root.node(),
            None,
            projection,
        )
    }

    /// Positions marker carriers on the tape without changing their layout boxes.
    pub fn project_compass(
        &self,
        tree: &mut UiTree,
        markers: &[Option<CompassProjection>],
    ) -> bool {
        if COMPASS.tag != self.spec.tag {
            return false;
        }
        let Some(PaintParts::Slots(slots)) = self.live_parts(tree) else {
            return false;
        };
        let Some(tape) = tree.bounds(self.root.node()) else {
            return false;
        };
        let channel = self.projector.channel();
        for slot in slots {
            if !slot.carrier.is_live_in(tree) {
                continue;
            }
            let node = slot.carrier.node();
            let marker = markers.get(slot.index).copied().flatten();
            tree.set_aria_hidden(node, marker.is_none());
            let Some(marker) = marker else {
                sync_str_attr(tree, node, channel, "data-edge", None);
                sync_str_attr(tree, node, channel, "data-elevation", None);
                paint(tree, slot.carrier, Affine2d::IDENTITY, Some(0.0));
                continue;
            };
            // Cancel both a declarative stack offset and any authored translation.
            let bounds = tree.bounds(node).unwrap_or_default();
            let tx = tree.transform(node).unwrap_or_default().translate[0];
            let travel = tape.width - bounds.width;
            let x =
                tape.x - bounds.x + travel * 0.5 + (unit(marker.x()) - 0.5) * travel.max(0.0) - tx;
            let edge = match marker.edge() {
                Some(CompassEdge::Left) => Some("left"),
                Some(CompassEdge::Right) => Some("right"),
                None => None,
            };
            let elevation = match marker.elevation() {
                Elevation::Above => Some("above"),
                Elevation::Level => Some("level"),
                Elevation::Below => Some("below"),
            };
            sync_str_attr(tree, node, channel, "data-edge", edge);
            sync_str_attr(tree, node, channel, "data-elevation", elevation);
            paint(
                tree,
                slot.carrier,
                Affine2d::translation([x, 0.0]),
                Some(1.0),
            );
        }
        true
    }

    /// Rotates mounted threat indicators around their centers relative to camera forward.
    pub fn project_threats(
        &self,
        tree: &mut UiTree,
        ring: &ThreatRing,
        camera_forward: [f32; 3],
    ) -> bool {
        let mut projections = ring.projections(camera_forward);
        let mut next = 0;
        self.project_slots(tree, THREATS.tag, |tree, index, node| {
            if index >= ring.capacity() {
                return None;
            }
            let sample = projections.nth(index - next).flatten();
            next = index + 1;
            let sample = sample?;
            let bounds = tree.local_bounds(node)?;
            let center = [bounds.width * 0.5, bounds.height * 0.5];
            let [cx, cy] = center;
            let authored = tree.transform(node).unwrap_or_default().rotation;
            let (sin, cos) = (sample.bearing_rad() - authored).sin_cos();
            let offset = [cx - (cx * cos - cy * sin), cy - (cx * sin + cy * cos)];
            let rotation = Affine2d::from_cols([cos, sin], [-sin, cos], offset);
            Some((rotation, sample.alpha()))
        })
    }

    /// Creates a draw list with initial storage for a dedicated damage HUD at mount or rebind.
    ///
    /// Reserves for every bound slot addressed by `pool`, including the longest signed critical
    /// label and its transform, clipping, fill, outline, and shadow commands. Reuse the list with
    /// the host's paint and text caches, which warm their own storage separately.
    pub fn damage_draw_list(&self, pool: &DamageNumberPool) -> Option<DrawList> {
        if self.spec.tag != DAMAGE.tag {
            return None;
        }
        let PaintParts::Slots(slots) = self.paint_parts.as_ref()? else {
            return None;
        };
        let peak = slots.partition_point(|slot| slot.index < pool.capacity());
        let labels = slots[..peak]
            .iter()
            .filter(|slot| slot.text.is_some())
            .count();
        const SLOT_COMMANDS: usize = 7;
        let mut list =
            DrawList::with_reserved_floor(peak * SLOT_COMMANDS, labels * MAX_DAMAGE_GLYPHS);
        for _ in 0..peak {
            list.push_transform(Affine2d::IDENTITY.matrix());
        }
        list.clear();
        Some(list)
    }

    /// Projects pooled damage numbers into fixed-box slots using the core decorative text path.
    ///
    /// Updates transform, opacity, `data-critical`, and decorative fixed-box text (`amount` + `!`
    /// on critical hits) using stack-formatted inline `SmolStr`. Layout and shaping behavior
    /// follow the core's fixed-box eligibility and cache admission rules.
    pub fn project_damage(&self, tree: &mut UiTree, pool: &DamageNumberPool) -> bool {
        if DAMAGE.tag != self.spec.tag {
            return false;
        }
        let Some(PaintParts::Slots(slots)) = self.live_parts(tree) else {
            return false;
        };
        let channel = self.projector.channel();
        for slot in slots {
            if let Some(sample) = pool.project(slot.index) {
                let [tx, ty] = tree
                    .transform(slot.carrier.node())
                    .unwrap_or_default()
                    .translate;
                paint(
                    tree,
                    slot.carrier,
                    Affine2d::translation([sample.offset()[0] - tx, sample.offset()[1] - ty]),
                    Some(sample.alpha()),
                );
                let desired_critical = sample.event().critical().then_some("true");
                if slot.carrier.is_live_in(tree)
                    && tree.state_attr(slot.carrier.node(), "data-critical") != desired_critical
                {
                    let _ = tree.set_state_attr(
                        slot.carrier.node(),
                        channel,
                        "data-critical",
                        desired_critical,
                    );
                }
                if let Some(text) = &slot.text
                    && text.occupant.is_live_in(tree)
                {
                    let mut buf = [0u8; 23];
                    let formatted = format_damage_into(&mut buf, sample.event());
                    if !text.is_current(tree, formatted) {
                        text.write(tree, SmolStr::new_inline(formatted));
                    }
                }
            } else {
                paint(tree, slot.carrier, Affine2d::IDENTITY, Some(0.0));
                if slot.carrier.is_live_in(tree)
                    && tree
                        .state_attr(slot.carrier.node(), "data-critical")
                        .is_some()
                {
                    let _ =
                        tree.set_state_attr(slot.carrier.node(), channel, "data-critical", None);
                }
            }
        }
        true
    }

    /// Projects the newest entries into fixed-box rows without relayout, oldest visible entry first.
    ///
    /// `format_entry` writes UTF-8 bytes into a caller-supplied 64-byte stack buffer and returns
    /// the byte count. Rows up to 23 bytes store inline in `SmolStr` with zero heap allocations;
    /// longer rows (`24..=64` bytes) allocate heap storage only when a slot's text changes.
    /// If the formatted slice splits a multi-byte UTF-8 character, it is trimmed to the longest
    /// valid UTF-8 prefix (or cleared to `""` if no valid prefix exists).
    pub fn project_combat_feed<K, T>(
        &self,
        tree: &mut UiTree,
        feed: &CombatFeed<K, T>,
        lane: FeedLane,
        mut format_entry: impl FnMut(&FeedEntry<K, T>, &mut [u8; 64]) -> usize,
    ) -> bool {
        if COMBAT_FEED.tag != self.spec.tag {
            return false;
        }
        let Some(PaintParts::Slots(slots)) = self.live_parts(tree) else {
            return false;
        };
        let channel = self.projector.channel();
        let mut entries = feed.newest_entries(lane, slots.len());
        for slot in slots {
            if !slot.carrier.is_live_in(tree) {
                continue;
            }
            let entry = entries.next();
            let mut label = None;
            if let Some(entry) = entry
                && let Some(text) = &slot.text
                && text.occupant.is_live_in(tree)
            {
                let mut buf = [0u8; 64];
                let len = format_entry(entry, &mut buf).min(buf.len());
                let valid_len = match std::str::from_utf8(&buf[..len]) {
                    Ok(_) => len,
                    Err(err) => err.valid_up_to(),
                };
                let formatted = std::str::from_utf8(&buf[..valid_len]).unwrap_or("");
                let value = tree
                    .control_semantics(slot.carrier.node())
                    .and_then(|semantics| semantics.label.as_ref())
                    .filter(|label| label.as_str() == formatted)
                    .cloned()
                    .unwrap_or_else(|| SmolStr::new(formatted));
                if !text.is_current(tree, formatted) {
                    text.write(tree, value.clone());
                }
                label = Some(value);
            }
            project_feed_slot(tree, channel, slot.carrier, entry.is_some(), label);
        }
        true
    }

    /// Projects pooled world-space markers with offscreen edge pinning, behind-camera flags,
    /// and ray-depth occlusion fade without triggering Taffy relayout.
    pub fn project_world_markers(
        &self,
        tree: &mut UiTree,
        markers: &[Option<WorldMarkerProjection>],
    ) -> bool {
        if WORLD_MARKERS.tag != self.spec.tag {
            return false;
        }
        let Some(PaintParts::Slots(slots)) = self.live_parts(tree) else {
            return false;
        };
        let channel = self.projector.channel();
        let palette = self
            .marker_palette
            .filter(|part| part.is_live_in(tree))
            .and_then(|part| tree.style(part.node()));
        for slot in slots {
            if !slot.carrier.is_live_in(tree) {
                continue;
            }
            let node = slot.carrier.node();
            let marker = markers.get(slot.index).copied().flatten();
            let indicator = marker.and_then(|m| match m.placement() {
                WorldMarkerPlacement::Onscreen(_) => None,
                WorldMarkerPlacement::Offscreen(edge) => Some(edge),
            });
            sync_bool_attr(tree, node, channel, "data-offscreen", indicator.is_some());
            sync_bool_attr(
                tree,
                node,
                channel,
                "data-behind-camera",
                indicator.is_some_and(|edge| edge.behind_camera()),
            );
            sync_bool_attr(
                tree,
                node,
                channel,
                "data-occluded",
                marker.is_some_and(|m| m.occluded()),
            );
            tree.set_aria_hidden(node, marker.is_none());
            let Some(marker) = marker else {
                paint(tree, slot.carrier, Affine2d::IDENTITY, Some(0.0));
                continue;
            };
            if let Some(palette) = &palette
                && slot.marker.is_some()
            {
                MarkerPaint {
                    border: match indicator {
                        Some(edge) if edge.behind_camera() => palette.text_color,
                        Some(_) => palette.background,
                        None => tree.style(node).unwrap_or_default().text_color,
                    },
                    stroke: if marker.occluded() && self.high_contrast {
                        BorderStyle::Dashed
                    } else {
                        BorderStyle::Solid
                    },
                    shadow: indicator.and(palette.drop_shadow),
                }
                .apply(tree, slot);
            }
            let glyph = if indicator.is_some() { "→" } else { "◆" };
            if let Some(text) = &slot.text
                && text.occupant.is_live_in(tree)
                && !text.is_current(tree, glyph)
            {
                text.write(tree, SmolStr::new_static(glyph));
            }
            // Paint overrides the authored center and angle. The local deltas
            // leave the declarative pose intact for immediate hand-back.
            let bounds = tree.local_bounds(node).unwrap_or_default();
            let [cx, cy] = [bounds.width * 0.5, bounds.height * 0.5];
            let [x, y] = marker.position();
            let [tx, ty] = tree.transform(node).unwrap_or_default().translate;
            let transform = Affine2d::translation([x - cx - tx, y - cy - ty]);
            if let Some(text) = &slot.text
                && text.occupant.is_live_in(tree)
            {
                let glyph = text.occupant.node();
                let angle = indicator.map_or(0., |edge| edge.angle_rad())
                    - tree.transform(glyph).unwrap_or_default().rotation;
                let (sin, cos) = angle.sin_cos();
                let rect = tree.local_bounds(glyph).unwrap_or_default();
                let (gx, gy) = (rect.width * 0.5, rect.height * 0.5);
                tree.set_paint_transform(
                    glyph,
                    Some(Affine2d::from_cols(
                        [cos, sin],
                        [-sin, cos],
                        [gx - gx * cos + gy * sin, gy - gx * sin - gy * cos],
                    )),
                );
            }
            if let Some(label) = slot.label.filter(|label| label.is_live_in(tree)) {
                let rect = tree.local_bounds(label.node()).unwrap_or_default();
                let viewport = tree.local_bounds(self.root.node()).unwrap_or_default();
                let left = (x - rect.width * 0.5).clamp(0., (viewport.width - rect.width).max(0.));
                let gap = cy + 4.;
                let top = if y > viewport.height * 0.5 {
                    y - gap - rect.height
                } else {
                    y + gap
                };
                let top = top.clamp(0., (viewport.height - rect.height).max(0.));
                tree.set_paint_transform(
                    label.node(),
                    Some(Affine2d::translation([
                        left - x + cx - rect.x,
                        top - y + cy - rect.y,
                    ])),
                );
            }
            let opacity = if marker.occluded() && !self.high_contrast {
                0.35
            } else {
                1.0
            };
            paint(tree, slot.carrier, transform, Some(opacity));
        }
        true
    }

    fn live_parts(&self, tree: &UiTree) -> Option<&PaintParts> {
        self.paint_parts
            .as_ref()
            .filter(|_| self.root.is_live_in(tree))
    }

    fn project_slots(
        &self,
        tree: &mut UiTree,
        tag: &str,
        mut sample: impl FnMut(&UiTree, usize, NodeId) -> Option<(Affine2d, f32)>,
    ) -> bool {
        if tag != self.spec.tag {
            return false;
        }
        let Some(PaintParts::Slots(slots)) = self.live_parts(tree) else {
            return false;
        };
        for slot in slots {
            let (transform, opacity) =
                sample(tree, slot.index, slot.carrier.node()).unwrap_or((Affine2d::IDENTITY, 0.0));
            paint(tree, slot.carrier, transform, Some(opacity));
        }
        true
    }
}

fn sync_bool_attr(
    tree: &mut UiTree,
    node: NodeId,
    channel: fret_core::AttrChannel,
    key: &str,
    active: bool,
) {
    sync_str_attr(tree, node, channel, key, active.then_some("true"));
}

fn sync_str_attr(
    tree: &mut UiTree,
    node: NodeId,
    channel: fret_core::AttrChannel,
    key: &str,
    desired: Option<&str>,
) {
    if tree.state_attr(node, key) != desired {
        let _ = tree.set_state_attr(node, channel, key, desired);
    }
}

fn project_feed_slot(
    tree: &mut UiTree,
    channel: fret_core::AttrChannel,
    part: OccupantId,
    active: bool,
    label: Option<SmolStr>,
) {
    tree.set_aria_hidden(part.node(), !active);
    let (status, opacity) = if active {
        ("active", 1.0)
    } else {
        ("vacant", 0.0)
    };
    paint(tree, part, Affine2d::IDENTITY, Some(opacity));
    if tree.state_attr(part.node(), "data-state") != Some(status) {
        let _ = tree.set_state_attr(part.node(), channel, "data-state", Some(status));
    }
    tree.set_control_semantics(
        part.node(),
        (!active || label.is_some()).then_some(ControlSemantics::default().with(|semantics| {
            semantics.inert = !active;
            semantics.label = label;
        })),
    );
}

fn paint(tree: &mut UiTree, part: OccupantId, transform: Affine2d, opacity: Option<f32>) {
    if !part.is_live_in(tree) {
        return;
    }
    tree.set_paint_transform(part.node(), Some(transform));
    if let Some(opacity) = opacity
        && let Ok(mut node) = tree.node_mut(part.node())
    {
        let _ = node.set_opacity(opacity);
    }
}

// Every meter is authored at full layout width. Change only its logical paint scale.
fn meter_scale(tree: &mut UiTree, node: NodeId, fraction: f32) -> bool {
    let mut transform = tree.transform(node).unwrap_or_default();
    transform.scale[0] = unit(fraction);
    transform.origin = [
        if tree.resolved_layout_direction(node) == Direction::Rtl {
            1.0
        } else {
            0.0
        },
        0.5,
    ];
    tree.node_mut(node)
        .and_then(|mut part| part.set_transform(transform))
        .is_ok()
}

/// Retained casting progress. Publish status and formatted time separately through the skin.
#[derive(Debug)]
pub struct CastProgressMount {
    bar: OccupantId,
    fill: OccupantId,
}

impl CastProgressMount {
    /// Binds a live numeric progress bar to a distinct descendant fill node.
    pub fn bind(tree: &UiTree, bar: NodeId, fill: NodeId) -> Option<Self> {
        tree.authored_semantics(bar)?.numeric?;
        if bar == fill || !is_descendant_of(tree, fill, bar) {
            return None;
        }
        Some(Self {
            bar: tree.occupant_id(bar)?,
            fill: tree.occupant_id(fill)?,
        })
    }

    /// A terminal cast has no numeric semantics and must retain its authored appearance.
    pub fn project(&self, tree: &mut UiTree, fraction: f32) -> bool {
        if !self.bar.is_live_in(tree) || !self.fill.is_live_in(tree) {
            return false;
        }
        let Some(mut semantics) = tree.authored_semantics(self.bar.node()).cloned() else {
            return false;
        };
        let Some(numeric) = semantics.numeric.as_mut() else {
            return false;
        };
        *numeric = numeric.with_value(f64::from(unit(fraction)) * 100.0);
        meter_scale(tree, self.fill.node(), fraction)
            && tree
                .node_mut(self.bar.node())
                .and_then(|mut bar| bar.set_semantics(Some(semantics)))
                .is_ok()
    }
}

/// Prebound paint lanes for one keyed, retained AuraStripTimer. Rebind after structural
/// changes. The strip still publishes polarity, stacks and accessible copy structurally.
#[derive(Debug)]
pub struct AuraTimerMount<K> {
    key: K,
    timer: OccupantId,
    generation: SmolStr,
    sweep: OccupantId,
    digits: Box<[[OccupantId; 10]; 4]>,
    displayed: Option<u16>,
}

impl<K: PartialEq> AuraTimerMount<K> {
    const GENERATION: &str = "data-aura-timer-generation";

    /// Bind after layout. A successful bind revokes the previous writer for this timer only.
    pub fn bind(tree: &mut UiTree, timer: NodeId, key: K) -> Option<Self> {
        if tree.is_exiting_snapshot(timer) {
            return None;
        }
        let [row, sweep] = *tree.children(timer) else {
            return None;
        };
        if tree.key(row) != Some("aura-digits") || tree.key(sweep) != Some("aura-sweep") {
            return None;
        }
        let [a, b, c, _, d] = *tree.children(row) else {
            return None;
        };
        let column = |stack| {
            let nodes: [NodeId; 10] = tree.children(stack).try_into().ok()?;
            let mut ids = [tree.occupant_id(nodes[0])?; 10];
            for (slot, node) in ids.iter_mut().zip(nodes) {
                *slot = tree.occupant_id(node)?;
            }
            Some(ids)
        };
        let digits = Box::new([column(a)?, column(b)?, column(c)?, column(d)?]);
        let sweep = tree.occupant_id(sweep)?;
        let timer = tree.occupant_id(timer)?;
        // Keep the serial on the retained node, independent of the local aura key.
        let generation = smol_str::format_smolstr!("{}", fret_core::TransactionId::allocate().0);
        let channel = tree.intern_state_attr_channel("game.aura-timer");
        tree.set_state_attr(timer.node(), channel, Self::GENERATION, Some(&generation));
        Some(Self {
            key,
            timer,
            generation,
            sweep,
            digits,
            displayed: None,
        })
    }

    /// Displayed tenths, saturated at 999.9s. Publish updated localized badge copy
    /// through the strip only when this changes or the effect changes state.
    pub fn displayed_tenths(&self) -> Option<u16> {
        self.displayed
    }

    /// Reject stale credentials as a unit, before writing any part of the badge.
    pub fn project(
        &mut self,
        tree: &mut UiTree,
        sample: crate::combat::AuraProjection<'_, K>,
        duration: f32,
    ) -> bool {
        let Some(remaining) = sample.aura().remaining() else {
            return false;
        };
        if &self.key != sample.aura().key()
            || !duration.is_finite()
            || duration <= 0.0
            || !remaining.is_finite()
            || !self.timer.is_live_in(tree)
            || tree.is_exiting_snapshot(self.timer.node())
            || tree.state_attr(self.timer.node(), Self::GENERATION)
                != Some(self.generation.as_str())
            || !self.sweep.is_live_in(tree)
            || !self
                .digits
                .iter()
                .flatten()
                .all(|digit| digit.is_live_in(tree))
        {
            return false;
        }
        if !meter_scale(tree, self.sweep.node(), remaining / duration) {
            return false;
        }
        let tenths = (f64::from(remaining) * 10.0)
            .round_ties_even()
            .clamp(0.0, 9999.0) as u16;
        if self.displayed != Some(tenths) {
            for (digits, divisor) in self.digits.iter().zip([1000, 100, 10, 1]) {
                let select = |n: u16| {
                    (divisor <= 10 || n >= divisor)
                        .then(|| digits[usize::from(n / divisor % 10)].node())
                };
                let old = self.displayed.and_then(select);
                let new = select(tenths);
                if self.displayed.is_none() {
                    // A structural rebind can reuse stacks with a previous sample still visible.
                    for digit in digits {
                        if let Ok(mut node) = tree.node_mut(digit.node()) {
                            let _ =
                                node.set_opacity(if Some(digit.node()) == new { 1.0 } else { 0.0 });
                        }
                    }
                } else if old != new {
                    for (id, opacity) in [(old, 0.0), (new, 1.0)] {
                        if let Some(id) = id
                            && let Ok(mut node) = tree.node_mut(id)
                        {
                            let _ = node.set_opacity(opacity);
                        }
                    }
                }
            }
            self.displayed = Some(tenths);
        }
        true
    }
}

/// Explicit binding for hosts that resample a hold after advancing Base.
/// The default `HoldAction` already projects its fill during the control update.
/// Controlled holds render their own progress and have no controller fill part.
#[derive(Debug)]
pub struct HoldProgressMount {
    trigger: OccupantId,
    fill: OccupantId,
}

impl HoldProgressMount {
    /// Reattach after replacing the hold or switching back from controlled progress.
    pub fn attach(tree: &UiTree, mounted: &MountedBundle, root: NodeId) -> Option<Self> {
        if !mounted.owns_live_node(tree, root) {
            return None;
        }
        let child = |parent, name| {
            tree.children(parent)
                .iter()
                .copied()
                .find(|&node| mounted.part(node) == Some(name))
        };
        let trigger = child(root, "trigger")?;
        let fill = child(child(root, "progress")?, "hold_fill")?;
        tree.state_attr(trigger, "data-progress")?;
        Some(Self {
            trigger: tree.occupant_id(trigger)?,
            fill: tree.occupant_id(fill)?,
        })
    }

    /// Returns false when a part retired or the controller stopped publishing progress.
    pub fn project(&self, tree: &mut UiTree) -> bool {
        if !self.trigger.is_live_in(tree) || !self.fill.is_live_in(tree) {
            return false;
        }
        let Some(progress) = tree
            .state_attr(self.trigger.node(), "data-progress")
            .and_then(|value| value.parse::<f32>().ok())
        else {
            return false;
        };
        fret_base::BaseRuntime::project_hold_fill(tree, self.fill.node(), progress)
    }
}

/// Optional typed paths for an authored skin that reads resource ratios via `extern readonly`.
#[derive(Debug, Clone, Copy)]
pub struct ResourceBarPaths {
    store: StoreId,
    ratios: [PathKey<f64>; 4],
    damage: Option<DamagePaths>,
}

#[derive(Debug, Clone, Copy)]
struct DamagePaths {
    flash: PathKey<f64>,
    span: PathKey<[f32; 2]>,
}

impl ResourceBarPaths {
    /// Interns `<prefix>.current`, `.ghost_trail`, `.preview`, and `.shield`.
    pub fn bind(store: &mut DataStore, prefix: &str) -> Result<Self, StoreError> {
        Ok(Self {
            store: store.id(),
            ratios: [
                store.try_key(&format!("{prefix}.current"))?,
                store.try_key(&format!("{prefix}.ghost_trail"))?,
                store.try_key(&format!("{prefix}.preview"))?,
                store.try_key(&format!("{prefix}.shield"))?,
            ],
            damage: None,
        })
    }

    /// Also interns `<prefix>.hit_flash` (`Number`) and `<prefix>.last_damage_span`
    /// (`Vec2?` with coordinates ordered after, before).
    pub fn bind_with_damage(store: &mut DataStore, prefix: &str) -> Result<Self, StoreError> {
        let mut paths = Self::bind(store, prefix)?;
        paths.damage = Some(DamagePaths {
            flash: store.try_key(&format!("{prefix}.hit_flash"))?,
            span: store.try_key(&format!("{prefix}.last_damage_span"))?,
        });
        Ok(paths)
    }

    /// Publishes the bound paths before the host's next binding flush. Reports any changed value.
    pub fn publish(self, store: &mut DataStore, sample: ResourceBarProjection) -> bool {
        if self.store != store.id() {
            return false;
        }
        let mut changed = false;
        for (key, ratio) in self.ratios.into_iter().zip([
            sample.current,
            sample.ghost_trail,
            sample.preview,
            sample.shield,
        ]) {
            changed |= store.set_typed(key, f64::from(unit(ratio)));
        }
        if let Some(DamagePaths { flash, span }) = self.damage {
            changed |= store.set_typed(flash, f64::from(sample.hit_flash()));
            let span_value = sample
                .last_damage_span()
                .map_or(UiValue::Null, |(after, before)| {
                    UiValue::Vec2([after, before])
                });
            changed |= store.set(span.id(), span_value);
        }
        changed
    }
}
