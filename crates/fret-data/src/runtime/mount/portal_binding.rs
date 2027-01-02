//! Owns the opening credential and authored presentation policy for each portal.

use std::{collections::BTreeSet, sync::Arc};

use fret_core::{
    NodeId, PseudoState, SeatStamp, UiTree,
    behaviors::{
        BehindPolicy, CollisionPolicy, FallbackStrategy, FloatingSpec, Layer, LayerKind,
        MeasurementPolicy, OffscreenPolicy, OpenPresentation, OpeningId, PlacementAdjustments,
        PlacementPipeline, PlacementPolicy, PlacementSide, PlacementSize, PlacementStep,
        PlacementTarget, PortalClip, PortalModal, PortalSpace, PortalSpec, PresentationSource,
        PresentationUpdate, ReferenceVisibilityPolicy,
    },
    layout::{AnchorPlacement, ViewportMetrics},
};
use fret_loader::{
    blake3_64,
    schema::{AnchorFallbackKeyword, AnchorVisibilityKeyword},
};
use smallvec::SmallVec;

use super::{
    BundleError, DataStore, MountedBundle, mount_error, overlay, rom, sandbox_interaction_error,
    style::PixelUnits, tree_error,
};

#[derive(Default)]
pub(super) enum PortalBinding {
    #[default]
    Parked,
    Closed,
    SeatRetired,
    Controlled(Option<Box<AnchorPlacementOverrides>>),
    Open {
        opening: OpeningId,
        policy: Box<PortalSpec>,
    },
}

/// Authored placement fields that must be merged with a controller's layer defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnchorPlacementOverrides {
    gap: Option<f32>,
    cross_offset: Option<f32>,
    margin: Option<f32>,
    size: Option<PlacementSize>,
    fallback: Option<AnchorFallbackKeyword>,
    limit_shift: Option<bool>,
    collision: Option<CollisionPolicy>,
    projection: (BehindPolicy, OffscreenPolicy),
}

impl AnchorPlacementOverrides {
    /// Applies only the authored options, retaining the controller's other layer defaults.
    pub fn apply(self, layer: &mut Layer, spec: &mut FloatingSpec) {
        let Self {
            gap,
            cross_offset,
            margin,
            size,
            fallback,
            limit_shift,
            collision,
            projection: (behind, offscreen),
        } = self;
        let base = layer.placement.unwrap_or_default();
        let mut steps = SmallVec::<[PlacementStep; 4]>::new();
        if gap.is_some() || cross_offset.is_some() {
            steps.push(PlacementStep::Offset {
                main: gap.unwrap_or_else(|| {
                    layer
                        .placement
                        .filter(|base| base.gap.is_finite())
                        .map_or(0.0, |base| base.gap)
                }),
                cross: cross_offset.unwrap_or(0.0),
            });
        }
        let flip = match fallback {
            Some(AnchorFallbackKeyword::Flip) => Some(FallbackStrategy::OppositeOnly),
            Some(AnchorFallbackKeyword::BestFit) => Some(FallbackStrategy::BestFit),
            Some(AnchorFallbackKeyword::None) => None,
            None if matches!(
                collision,
                Some(CollisionPolicy::Flip | CollisionPolicy::FlipShift)
            ) =>
            {
                Some(FallbackStrategy::OppositeOnly)
            }
            None => None,
        };
        if let Some(fallback) = flip {
            steps.push(PlacementStep::Flip {
                cross_axis: true,
                fallback,
            });
        }
        let horizontal_main = matches!(
            spec.policy()
                .placement
                .map_or(base.side, |placement| placement.resolve_side_align(false).0),
            PlacementSide::Left | PlacementSide::Right
        );
        let slide = [PlacementAdjustments::SLIDE_X, PlacementAdjustments::SLIDE_Y];
        let (along_edge, normal_to_edge) = match collision {
            Some(CollisionPolicy::Shift | CollisionPolicy::FlipShift) => (true, false),
            None if limit_shift == Some(true) && layer.placement.is_some() => {
                let [x, y] = slide.map(|flag| base.adjustments.contains(flag));
                if horizontal_main { (y, x) } else { (x, y) }
            }
            _ => (false, false),
        };
        if collision.is_some() || along_edge || normal_to_edge {
            steps.push(PlacementStep::Shift {
                padding: 0.0,
                along_edge,
                normal_to_edge,
                limit_to_anchor: limit_shift == Some(true),
            });
        }
        if let Some(base) = &mut layer.placement {
            if fallback.is_some() || collision.is_some() {
                base.adjustments
                    .remove(PlacementAdjustments::FLIP_X | PlacementAdjustments::FLIP_Y);
            }
            if collision.is_some() {
                base.adjustments
                    .remove(PlacementAdjustments::SLIDE_X | PlacementAdjustments::SLIDE_Y);
            }
            if size.is_some() {
                base.adjustments
                    .remove(PlacementAdjustments::RESIZE_X | PlacementAdjustments::RESIZE_Y);
            }
        }
        if let Some(size) = size {
            layer.placement_size = PlacementSize::empty();
            steps.push(PlacementStep::Size(size));
            *spec =
                spec.with_measurement(if (size - PlacementSize::MATCH_ANCHOR_WIDTH).is_empty() {
                    MeasurementPolicy::SinglePass
                } else {
                    MeasurementPolicy::FitAvailable
                });
        }
        let pipeline = PlacementPipeline::try_from_steps(&steps).unwrap_or_default();
        *spec = spec.with_pipeline(
            margin
                .and_then(|margin| pipeline.try_with_margin(margin).ok())
                .unwrap_or(pipeline)
                .with_anchor_projection(behind, offscreen),
        );
    }
}

fn portal_layer(node: NodeId, spec: &PortalSpec) -> Layer {
    let kind = spec.kind().unwrap_or(LayerKind::Persistent);
    Layer::new(node, kind).with(|layer| {
        layer.initial_focus = spec.initial_focus();
        layer.dismiss_on_escape = spec.dismiss_on_escape().unwrap_or(kind == LayerKind::Modal);
        layer.dismiss_on_backdrop = spec.dismiss_on_backdrop().unwrap_or(false);
        layer.dismiss_on_blur = spec.dismiss_on_blur().unwrap_or(false);
        layer.dismiss_on_wheel = spec.dismiss_on_wheel().unwrap_or(false);
    })
}

fn portal_request(tree: &UiTree, node: NodeId, spec: &PortalSpec) -> OpenPresentation<'static> {
    let mut request =
        OpenPresentation::portal_overlay(spec.host(), portal_layer(node, spec), spec.seat())
            .with_floating(spec.floating());
    if let Some(context) = spec.command() {
        request = request.with_source(PresentationSource::CommandContext(Arc::clone(context)));
    }
    request = request.with_parent_opening(
        spec.anchor()
            .and_then(|anchor| tree.containing_opening(spec.host().surface(), anchor.node())),
    );
    let parented = request.parent_opening().is_some();
    request.with_layer(|layer| {
        layer.safe_corridor = tree
            .declarative_portal_safe_corridor(node)
            .unwrap_or(layer.kind == LayerKind::Menu && parented)
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    Host,
    Anchor,
}

#[derive(Clone, Copy)]
struct PortalTargets {
    host: Option<usize>,
    anchor: Option<usize>,
    anchored: bool,
}

pub(super) const PLACEMENT_LENGTHS: [&str; 3] = [
    "@anchor_to:gap",
    "@anchor_to:cross_offset",
    "@anchor_to:margin",
];

#[derive(Clone, Copy)]
pub(super) struct PortalScope {
    pub(super) mount: Option<NodeId>,
    pub(super) command: Option<NodeId>,
    pub(super) surface: NodeId,
}

impl MountedBundle {
    pub(super) fn admit_portal_rebind(
        &self,
        staging: &mut UiTree,
        store: &DataStore,
        scope: impl Fn(usize) -> PortalScope,
        keeps_host_opening: impl Fn(usize) -> bool,
    ) -> Result<(), BundleError> {
        for &index in &self.bundle.lifecycle.structure.portal_sites {
            let targets = self.portal_targets(index, staging, store)?;
            let portal = scope(index);
            let opens = staging
                .layer_surface(self.bundle.nodes[index].node)
                .is_some()
                && !keeps_host_opening(index);
            if targets
                .host
                .into_iter()
                .chain(targets.anchor)
                .any(|target| {
                    let target = scope(target);
                    target.mount != portal.mount
                        || opens
                            && (target.command != portal.command
                                || target.surface != portal.surface)
                })
            {
                return Err(portal_error());
            }
        }
        Ok(())
    }

    /// Returns the current resolved declaration, including for controller-owned portals.
    pub fn portal_spec(
        &self,
        node: NodeId,
        tree: &UiTree,
        store: &DataStore,
    ) -> Option<PortalSpec> {
        (self.is_live_node(node) && self.check_owner(tree, store).is_ok())
            .then(|| tree.declarative_portal_spec(node).cloned())
            .flatten()
    }

    pub(super) fn foreign_portal_opening(&self, node: NodeId, tree: &UiTree) -> bool {
        let owned = self.bundle.lifecycle.tables.portal_bindings.get(&node);
        tree.layer_surface(node).is_some()
            && !matches!(owned, Some(PortalBinding::Open { opening, .. })
                if tree.retained_opening_id(node) == Some(*opening))
    }

    pub(super) fn validate_portal_topology(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        let portals = self
            .bundle
            .lifecycle
            .structure
            .portal_sites
            .iter()
            .copied()
            .collect::<BTreeSet<_>>();
        let mut dependencies = overlay::Dependencies::new();
        for &index in &self.bundle.lifecycle.structure.portal_sites {
            let targets = self.portal_targets(index, tree, store)?;
            let upstream = dependencies.entry(index).or_default();
            for target in targets.host.into_iter().chain(targets.anchor) {
                upstream.extend(
                    std::iter::successors(Some(target), |&node| self.bundle.nodes[node].parent)
                        .filter(|node| portals.contains(node)),
                );
            }
        }
        if overlay::cyclic(&dependencies) {
            return Err(portal_error());
        }
        Ok(())
    }

    pub(super) fn refresh_portals(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        for &index in &self.bundle.lifecycle.structure.portal_sites {
            let node = &self.bundle.nodes[index];
            let id = node.node;
            if tree.kind(id).is_none() || tree.is_exiting_snapshot(id) || node.exiting {
                continue;
            }
            let controller = self.portal_controller(index);
            let stamp = self.live_portal_seat_stamp(tree, index);
            let targets = self.portal_targets(index, tree, store)?;
            let (policy, placement) = match stamp {
                Some(stamp) => self
                    .resolve_portal_spec(index, targets, stamp, controller.is_some(), tree, store)?
                    .map_or((None, None), |(policy, placement)| {
                        (Some(policy), placement)
                    }),
                None => (None, None),
            };
            let safe_corridor = self.portal_bool(index, "safe_corridor", tree, store);
            tree.publish_declarative_portal_with_corridor(
                self.bundle.root,
                id,
                controller.is_some(),
                policy.clone(),
                safe_corridor,
            );
            if controller.is_some() {
                if let Some(PortalBinding::Open { opening, .. }) =
                    self.bundle.lifecycle.tables.portal_bindings.get(&id)
                {
                    let _ = tree.close_presentation(*opening);
                }
                if tree.layer_surface(id).is_none() {
                    tree.park_layer(id).map_err(tree_error)?;
                }
                let state = self
                    .bundle
                    .lifecycle
                    .tables
                    .portal_bindings
                    .entry(id)
                    .or_default();
                if state.controlled_placement() != placement {
                    self.bundle
                        .lifecycle
                        .control_changes
                        .pending()
                        .changed_properties
                        .insert(id);
                }
                match (state, placement) {
                    (PortalBinding::Controlled(Some(previous)), Some(placement)) => {
                        **previous = placement
                    }
                    (state, placement) => {
                        *state = PortalBinding::Controlled(placement.map(Box::new))
                    }
                }
                continue;
            }
            if self.controlled_portal_placement(id).is_some() {
                self.bundle
                    .lifecycle
                    .control_changes
                    .pending()
                    .changed_properties
                    .insert(id);
                self.bundle.lifecycle.tables.portal_bindings.remove(&id);
            }
            if self.foreign_portal_opening(id, tree) {
                continue;
            }
            let authored_open = self.portal_bool(index, "open", tree, store).unwrap_or(true);
            self.bundle.lifecycle.tables.modal_barriers.remove(&id);
            if !node.visible || !authored_open {
                if let Some(PortalBinding::Open { opening, .. }) =
                    self.bundle.lifecycle.tables.portal_bindings.get(&id)
                    && tree.opening_id(id) == Some(*opening)
                {
                    if node.visible
                        && policy
                            .as_ref()
                            .is_some_and(|spec| is_modal_barrier(tree, id, spec))
                        && has_exiting_content(tree, id)
                    {
                        self.bundle
                            .lifecycle
                            .tables
                            .modal_barriers
                            .insert(id, *opening);
                        continue;
                    }
                    let _ = tree.retire_presentation(*opening);
                    continue;
                }
                tree.park_layer(id).map_err(tree_error)?;
                self.bundle.lifecycle.tables.portal_bindings.insert(
                    id,
                    if authored_open {
                        PortalBinding::Parked
                    } else {
                        PortalBinding::Closed
                    },
                );
                continue;
            }
            let prior = self.bundle.lifecycle.tables.portal_bindings.get(&id);
            let owned = match prior {
                Some(PortalBinding::SeatRetired) => continue,
                Some(PortalBinding::Open { opening, policy }) => {
                    if stamp != Some(policy.seat().stamp()) {
                        tree.park_layer(id).map_err(tree_error)?;
                        self.bundle
                            .lifecycle
                            .tables
                            .portal_bindings
                            .insert(id, PortalBinding::SeatRetired);
                        continue;
                    }
                    (tree.opening_id(id) == Some(*opening)).then_some((*opening, policy.as_ref()))
                }
                _ => None,
            };
            let Some(policy) = policy else {
                tree.park_layer(id).map_err(tree_error)?;
                self.bundle
                    .lifecycle
                    .tables
                    .portal_bindings
                    .insert(id, PortalBinding::Parked);
                continue;
            };
            if matches!(prior, Some(PortalBinding::Open { policy: previous, .. })
                if previous.anchor() == policy.anchor()
                    && previous.floating().and_then(|spec| spec.reference_visibility())
                        == Some(ReferenceVisibilityPolicy::Retire)
                    && policy.floating().and_then(|spec| spec.reference_visibility())
                        == Some(ReferenceVisibilityPolicy::Retire))
                && tree.retained_opening_id(id).is_none()
            {
                continue;
            }
            let mut request = portal_request(tree, id, &policy);
            if policy.floating().is_some() {
                request = request.with_layer(|layer| layer.arrow = self.portal_arrow(tree, index));
            }
            let opening = if let Some((opening, prior)) = owned {
                let parent = tree
                    .presentation_layer(opening)
                    .and_then(|layer| tree.opening_id(layer.parent_layer?));
                let same_parent = parent
                    == tree
                        .resolved_presentation_parent(&request)
                        .map_err(tree_error)?;
                if policy == *prior
                    && same_parent
                    && tree.presentation_layer(opening).is_some_and(|prior| {
                        prior.arrow == request.layer().arrow
                            && prior.safe_corridor == request.layer().safe_corridor
                    })
                {
                    continue;
                } else if policy.host() == prior.host()
                    && policy.seat() == prior.seat()
                    && policy.kind() == prior.kind()
                    && policy.command() == prior.command()
                    && same_parent
                {
                    let mut layer = request.layer();
                    if let Some(previous) = tree.presentation_layer(opening) {
                        layer.parent_layer = previous.parent_layer;
                        layer.anchor = previous.anchor;
                    }
                    tree.update_presentation(
                        opening,
                        PresentationUpdate::default().with(|update| {
                            update.layer = Some(layer);
                            update.floating = Some(request.floating());
                        }),
                    )
                    .map_err(tree_error)?;
                    opening
                } else {
                    tree.replace_presentation(opening, request)
                        .map_err(sandbox_interaction_error)?
                }
            } else {
                if tree.layer_surface(id).is_some() {
                    // The owned opening can still be retained while its input route is inactive.
                    continue;
                }
                tree.open_presentation(request)
                    .map_err(sandbox_interaction_error)?
            };
            match self
                .bundle
                .lifecycle
                .tables
                .portal_bindings
                .entry(id)
                .or_default()
            {
                PortalBinding::Open {
                    opening: recorded,
                    policy: previous,
                } => {
                    *recorded = opening;
                    **previous = policy;
                }
                state => {
                    *state = PortalBinding::Open {
                        opening,
                        policy: Box::new(policy),
                    };
                }
            }
        }
        Ok(())
    }

    /// Explicit placement fields for a controller-owned portal root.
    pub fn controlled_portal_placement(&self, node: NodeId) -> Option<AnchorPlacementOverrides> {
        self.bundle
            .lifecycle
            .tables
            .portal_bindings
            .get(&node)?
            .controlled_placement()
    }

    // Run before projecting the portal's properties or its children. The open
    // expression stays live even while the rest of the subtree is frozen.
    pub(super) fn settle_portal_presence(
        &mut self,
        index: usize,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        let node = &self.bundle.nodes[index];
        let id = node.node;
        let Some(PortalBinding::Open { opening, policy }) =
            self.bundle.lifecycle.tables.portal_bindings.get(&id)
        else {
            return Ok(());
        };
        let opening = *opening;
        if node.exiting
            || tree.retained_opening_id(id) != Some(opening)
            || self.live_portal_seat_stamp(tree, index) != Some(policy.seat().stamp())
        {
            return Ok(());
        }
        let open = self.portal_bool(index, "open", tree, store).unwrap_or(true);
        // Project child presence before deciding whether the live modal can retire.
        if !open && is_modal_barrier(tree, id, policy) {
            return Ok(());
        }
        if !open && tree.opening_id(id) == Some(opening) {
            let _ = tree.retire_presentation(opening);
        } else if open && tree.pseudo_state(id).contains(PseudoState::EXITING) {
            // A cascading exit can keep painting after its host or opener closes.
            let opener = tree
                .scope_tree()
                .presentation_scope(id)
                .and_then(|scope| scope.logical_opener);
            if !policy.host().is_live(tree)
                || opener.into_iter().chain(policy.anchor()).any(|endpoint| {
                    !endpoint.is_live_in(tree) || !tree.is_available(endpoint.node())
                })
            {
                return Ok(());
            }
            let reopened = tree.reopen_presentation(opening).map_err(tree_error)?;
            if let Some(PortalBinding::Open { opening, .. }) =
                self.bundle.lifecycle.tables.portal_bindings.get_mut(&id)
            {
                *opening = reopened;
            }
        }
        Ok(())
    }

    pub(super) fn cancel_portal_exit(&mut self, tree: &mut UiTree, node: NodeId) {
        PortalBinding::cancel_exit(
            self.bundle.lifecycle.tables.portal_bindings.get_mut(&node),
            tree,
            node,
        );
    }

    fn live_portal_seat_stamp(&self, tree: &UiTree, index: usize) -> Option<SeatStamp> {
        let (seat, generation) = if let Some(role) = self.bundle.nodes[index].input_role.as_deref()
        {
            let seat = self
                .host
                .inputs
                .input_roles
                .iter()
                .find_map(|(name, seat)| (name == role).then_some(*seat))?;
            (seat, *self.host.inputs.role_generations.get(role)?)
        } else {
            (
                self.host.inputs.presentation_seat,
                self.host.inputs.presentation_seat_generation,
            )
        };
        let stamp = tree.seat_stamp(seat);
        (tree.input_seat_generation(seat) == generation).then_some(stamp)
    }

    fn portal_targets(
        &self,
        index: usize,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<PortalTargets, BundleError> {
        let node = &self.bundle.nodes[index];
        let host_ref = self
            .directive(node, index, "@portal:to", tree, store)
            .ok_or_else(portal_error)?;
        let host = self.portal_target(node.node, host_ref, Endpoint::Host, tree)?;
        let anchor_prop = self
            .directive_property(node, "@anchor_to:")
            .or_else(|| self.directive_property(node, "@anchor_to:target"));
        let anchor = if let Some(prop) = anchor_prop {
            let name = self
                .evaluate_directive(prop, index, tree, store, |value| value.as_u64())
                .ok_or_else(portal_error)?;
            self.portal_target(
                node.node,
                (node.prop_instance(prop), name),
                Endpoint::Anchor,
                tree,
            )?
        } else {
            None
        };
        Ok(PortalTargets {
            host,
            anchor,
            anchored: anchor_prop.is_some(),
        })
    }

    fn portal_target(
        &self,
        root: NodeId,
        reference: (usize, u64),
        endpoint: Endpoint,
        tree: &UiTree,
    ) -> Result<Option<usize>, BundleError> {
        if let Some((index, target)) = self.find_handle(reference) {
            if endpoint == Endpoint::Host && !target.portal_host
                || tree.kind(target.node).is_some()
                    && !tree.same_interaction_mount(root, target.node)
            {
                return Err(portal_error());
            }
            return Ok(Some(index));
        }
        // The ROM still describes handles in currently unselected branches. Only a
        // declared endpoint may be absent, and a host must have a host directive.
        let (instance, hash) = reference;
        let frame = self.bundle.instances.get(instance).ok_or(rom::INVALID)?;
        let owner = self
            .bundle
            .rom
            .owners
            .get(&frame.owner)
            .ok_or(rom::INVALID)?;
        let declared = owner.records.iter().enumerate().any(|(index, record)| {
            self.bundle
                .program
                .string(record.handle)
                .is_some_and(|name| blake3_64(name.as_bytes()) == hash)
                && record.tag == rom::NODE
                && (endpoint == Endpoint::Anchor || self.declared_portal_host(owner, index))
        });
        if declared {
            Ok(None)
        } else {
            Err(portal_error())
        }
    }

    fn declared_portal_host<'a>(&'a self, mut owner: &'a rom::Owner, mut node: usize) -> bool {
        // Component calls can forward their single root handle.
        for _ in 0..128 {
            let direct = |record: &rom::Record| {
                record.tag == rom::DIRECTIVE_ATTACHMENT
                    && self.bundle.program.string(record.symbol) == Some("portal_host")
            };
            if owner.children(node).any(|(index, record)| {
                direct(record)
                    || record.tag == rom::NODE_BODY
                        && owner.children(index).any(|(index, record)| {
                            record.tag == rom::DIRECTIVE
                                && owner.children(index).any(|(_, record)| direct(record))
                        })
            }) {
                return true;
            }
            let Some(record) = owner
                .records
                .get(node)
                .filter(|record| record.flags & rom::NODE_COMPONENT != 0)
            else {
                break;
            };
            let Some(callee) = owner
                .payload(record)
                .first()
                .and_then(|&id| u16::try_from(id).ok())
                .and_then(|id| self.bundle.rom.owners.get(&id))
            else {
                break;
            };
            let mut roots = callee
                .children(0)
                .filter(|(_, record)| record.tag == rom::COMPONENT_BODY)
                .flat_map(|(body, _)| callee.children(body))
                .filter(|(_, record)| record.tag == rom::NODE);
            let Some((index, _)) = roots.next().filter(|_| roots.next().is_none()) else {
                break;
            };
            owner = callee;
            node = index;
        }
        false
    }

    fn resolve_portal_spec(
        &self,
        index: usize,
        targets: PortalTargets,
        stamp: SeatStamp,
        controlled: bool,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<Option<(PortalSpec, Option<AnchorPlacementOverrides>)>, BundleError> {
        let Some(host_index) = targets.host else {
            return Ok(None);
        };
        let host = &self.bundle.nodes[host_index];
        let surface = tree.interaction_root(host.node);
        let clip = match self
            .directive(host, host_index, "@portal_host:clip", tree, store)
            .map(|(_, hash)| hash)
        {
            Some(h) if h == blake3_64(b"panel") || h == blake3_64(b"host") => PortalClip::Panel,
            Some(h) if h == blake3_64(b"none") => PortalClip::None,
            _ => PortalClip::Surface,
        };
        let modal = match self
            .directive(host, host_index, "@portal_host:modal", tree, store)
            .map(|(_, hash)| hash)
        {
            Some(h) if h == blake3_64(b"local") || h == blake3_64(b"host") => PortalModal::Local,
            Some(h) if h == blake3_64(b"none") => PortalModal::None,
            _ => PortalModal::Surface,
        };
        let space = match self
            .directive(host, host_index, "@portal_host:space", tree, store)
            .map(|(_, hash)| hash)
        {
            Some(h) if h == blake3_64(b"local") => PortalSpace::Local,
            Some(h) if h == blake3_64(b"transformed") => PortalSpace::Transformed,
            Some(h) if h == blake3_64(b"world") => PortalSpace::World,
            _ => PortalSpace::Surface,
        };
        let Some(host) = tree
            .capture_portal_host(surface, host.node, clip, modal)
            .map(|host| host.with_space(space))
        else {
            return Ok(None);
        };
        let anchor = targets.anchor.and_then(|index| {
            let node = self.bundle.nodes[index].node;
            tree.is_available(node)
                .then(|| tree.occupant_id(node))
                .flatten()
        });
        if targets.anchored && anchor.is_none() {
            return Ok(None);
        }
        let command = anchor
            .and_then(|anchor| tree.context_menu_command_context(surface, anchor.node()))
            .filter(|context| context.seat() == stamp.seat);
        let (floating, placement) = if let Some(anchor) = anchor {
            let node = &self.bundle.nodes[index];
            let mut option = |key| {
                self.directive(node, index, key, tree, store)
                    .map(|(_, hash)| hash)
            };
            let placement = option("@anchor_to:placement").and_then(anchor_placement);
            let behind = behind_policy(option("@anchor_to:behind"));
            let offscreen = offscreen_policy(option("@anchor_to:offscreen"));
            let collision = option("@anchor_to:collision").map(collision_policy);
            let visibility = option("@anchor_to:hide_when_clipped")
                .and_then(AnchorVisibilityKeyword::from_hash)
                .map(reference_visibility);
            let size = option("@anchor_to:size")
                .and_then(|bits| u8::try_from(bits).ok())
                .and_then(PlacementSize::from_bits)
                .filter(|size| {
                    !size.contains(
                        PlacementSize::MATCH_ANCHOR_WIDTH | PlacementSize::MIN_ANCHOR_WIDTH,
                    )
                });
            let fallback = option("@anchor_to:fallback").and_then(AnchorFallbackKeyword::from_hash);
            let limit_shift = self
                .directive_property(node, "@anchor_to:limit_shift")
                .and_then(|prop| {
                    self.evaluate_directive(prop, index, tree, store, |value| value.as_bool())
                });
            let view = self.host.environment.map_or_else(
                || {
                    ViewportMetrics::new(
                        tree.placement_viewport(surface)
                            .map_or([0.0; 2], |view| [view.width, view.height]),
                    )
                },
                |env| env.viewport,
            );
            let units = PixelUnits {
                density: self.hud_density(Some(index), self.host.environment),
                view,
                basis: fret_core::layout::PercentBasis::MinEdge,
                bounds: view.size(),
            };
            let mut length = |key| {
                let prop = self.directive_property(node, key)?;
                self.evaluate_directive(prop, index, tree, store, |value| units.value_pixels(value))
            };
            let [gap, cross_offset, margin] = PLACEMENT_LENGTHS.map(&mut length);
            let margin = margin.map(|margin| margin.max(0.0));
            let overrides = (gap.is_some()
                || cross_offset.is_some()
                || margin.is_some()
                || size.is_some()
                || fallback.is_some()
                || limit_shift.is_some())
            .then_some(AnchorPlacementOverrides {
                gap,
                cross_offset,
                margin,
                size,
                fallback,
                limit_shift,
                collision,
                projection: (behind, offscreen),
            });
            let mut policy = PlacementPolicy::default().with(|options| {
                options.placement = placement;
                options.pipeline =
                    PlacementPipeline::default().with_anchor_projection(behind, offscreen);
            });
            if let Some(collision) = collision {
                policy = policy.with_collision(collision);
            }
            let mut floating =
                FloatingSpec::from_policy(PlacementTarget::Anchor(anchor.node()), policy)
                    .with_measurement(if controlled {
                        MeasurementPolicy::FitAvailable
                    } else {
                        MeasurementPolicy::SinglePass
                    })
                    .with_reference_visibility(
                        visibility.or_else(|| {
                            (!controlled).then_some(ReferenceVisibilityPolicy::Suspend)
                        }),
                    );
            if !controlled && let Some(overrides) = overrides {
                overrides.apply(
                    &mut Layer::new(node.node, LayerKind::Persistent),
                    &mut floating,
                );
            }
            (Some(floating), overrides)
        } else {
            (None, None)
        };
        let (kind, initial_focus) = self.portal_anatomy(index, tree, store);
        Ok(Some((
            PortalSpec::new(host, tree.capture_presentation_seat(stamp.seat))
                .with_anchor(anchor)
                .with_floating(floating)
                .with_kind(kind)
                .with_initial_focus(initial_focus)
                .with_dismiss_on_escape(self.portal_bool(index, "dismiss_on_escape", tree, store))
                .with_dismiss_on_backdrop(self.portal_bool(
                    index,
                    "dismiss_on_backdrop",
                    tree,
                    store,
                ))
                .with_dismiss_on_blur(self.portal_bool(index, "dismiss_on_blur", tree, store))
                .with_dismiss_on_wheel(self.portal_bool(index, "dismiss_on_wheel", tree, store))
                .with_command(command),
            placement,
        )))
    }

    fn portal_arrow(&self, tree: &UiTree, root: usize) -> Option<NodeId> {
        let portal = &self.bundle.nodes[root];
        let mut pending: SmallVec<[_; 8]> = tree.children(portal.node).iter().copied().collect();
        while let Some(child) = pending.pop() {
            let Some(index) = self.live_node_index(child) else {
                continue;
            };
            let part = &self.bundle.nodes[index];
            if part.instance != portal.instance
                || self
                    .bundle
                    .lifecycle
                    .tables
                    .portal_bindings
                    .contains_key(&child)
            {
                continue;
            }
            if part.part_name.as_deref() == Some("arrow") {
                return Some(child);
            }
            pending.extend_from_slice(tree.children(child));
        }
        None
    }

    fn portal_anatomy(
        &self,
        index: usize,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> (Option<LayerKind>, Option<NodeId>) {
        use fret_core::semantics::SemanticsRole;

        let node = &self.bundle.nodes[index];
        let explicit = self
            .directive(node, index, "layer", tree, store)
            .map(|(_, hash)| layer_kind(hash));
        let controller = self.portal_controller(index);
        let role = controller
            .and_then(|(_, spec)| {
                super::anatomy::projected_part_role(spec, node.part_name.as_deref()?)
            })
            .or_else(|| {
                tree.authored_semantics(node.node)
                    .map(|semantic| semantic.role)
                    .filter(|role| *role != SemanticsRole::Auto)
            })
            .or_else(|| self.standalone_portal_role(index));
        // The controller chooses the presentation kind for its own semantic part.
        // A dialog role alone can describe several kinds, including a popover.
        let inferred = match role.filter(|_| controller.is_none()) {
            Some(SemanticsRole::AlertDialog) => Some(LayerKind::Modal),
            Some(SemanticsRole::Dialog)
                if self.standalone_portal_role(index) == Some(SemanticsRole::Dialog)
                    && self.standalone_dialog_modal(index, tree, store) == Some(false) =>
            {
                Some(LayerKind::Popover)
            }
            Some(SemanticsRole::Dialog) => Some(LayerKind::Modal),
            _ => None,
        };
        let kind = explicit.or(inferred);
        let focus = (kind == Some(LayerKind::Modal) || role == Some(SemanticsRole::AlertDialog))
            .then(|| {
                let focus = controller
                    .and_then(|(_, spec)| spec.control_metadata().focus_owner.map(|part| part.0))
                    .filter(|&part| Some(part) != node.part_name.as_deref())
                    .or_else(|| {
                        (matches!(
                            role,
                            Some(SemanticsRole::Dialog | SemanticsRole::AlertDialog)
                        ) || explicit.is_some())
                        .then_some("safe_action")
                    })?;
                self.bundle.nodes.indexed().find_map(|(index, part)| {
                    (part.visible
                        && part.part_name.as_deref() == Some(focus)
                        && controller.map_or(part.instance == node.instance, |(owner, _)| {
                            self.layer_part_owner(index) == Some(owner)
                        })
                        && std::iter::successors(tree.parent(part.node), |&node| tree.parent(node))
                            .any(|id| id == node.node))
                    .then_some(part.node)
                })
            })
            .flatten();
        (kind, focus)
    }

    fn standalone_dialog_modal(
        &self,
        index: usize,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Option<bool> {
        let instance = self.bundle.nodes[index].instance;
        let root = std::iter::successors(Some(index), |&index| self.bundle.nodes[index].parent)
            .take_while(|&index| self.bundle.nodes[index].instance == instance)
            .last()?;
        self.portal_bool(root, "modal", tree, store)
    }

    pub(super) fn has_portal_exit(&self, tree: &UiTree) -> bool {
        self.bundle
            .lifecycle
            .tables
            .portal_bindings
            .keys()
            .any(|&id| tree.pseudo_state(id).contains(PseudoState::EXITING))
    }
}

impl PortalBinding {
    pub(super) fn controlled_placement(&self) -> Option<AnchorPlacementOverrides> {
        match self {
            Self::Controlled(placement) => placement.as_deref().copied(),
            _ => None,
        }
    }
}

impl PortalBinding {
    pub(super) fn cancel_exit(binding: Option<&mut Self>, tree: &mut UiTree, root: NodeId) {
        if tree.layer_surface(root).is_none() {
            tree.cancel_exit(root);
        } else if let Some(Self::Open { opening, .. }) = binding
            && tree.retained_opening_id(root) == Some(*opening)
            && tree.pseudo_state(root).contains(PseudoState::EXITING)
        {
            if let Ok(reopened) = tree.reopen_presentation(*opening) {
                *opening = reopened;
            } else {
                let _ = tree.close_layer(root);
            }
        }
    }
}

fn portal_error() -> BundleError {
    mount_error("E310", "invalid lexical portal host or anchor")
}

fn layer_kind(hash: u64) -> LayerKind {
    match hash {
        hash if hash == blake3_64(b"modal") => LayerKind::Modal,
        hash if hash == blake3_64(b"popover") => LayerKind::Popover,
        hash if hash == blake3_64(b"tooltip") => LayerKind::Tooltip,
        hash if hash == blake3_64(b"hover_card") => LayerKind::HoverCard,
        hash if hash == blake3_64(b"menu") => LayerKind::Menu,
        _ => LayerKind::Persistent,
    }
}

fn anchor_placement(hash: u64) -> Option<AnchorPlacement> {
    const PLACEMENTS: [(&[u8], AnchorPlacement); 23] = [
        (b"top_start", AnchorPlacement::TopStart),
        (b"top", AnchorPlacement::Top),
        (b"top_end", AnchorPlacement::TopEnd),
        (b"bottom_start", AnchorPlacement::BottomStart),
        (b"bottom", AnchorPlacement::Bottom),
        (b"bottom_end", AnchorPlacement::BottomEnd),
        (b"left_start", AnchorPlacement::LeftStart),
        (b"left", AnchorPlacement::Left),
        (b"left_end", AnchorPlacement::LeftEnd),
        (b"right_start", AnchorPlacement::RightStart),
        (b"right", AnchorPlacement::Right),
        (b"right_end", AnchorPlacement::RightEnd),
        (b"start_start", AnchorPlacement::StartStart),
        (b"start_top", AnchorPlacement::StartStart),
        (b"start", AnchorPlacement::Start),
        (b"start_end", AnchorPlacement::StartEnd),
        (b"start_bottom", AnchorPlacement::StartEnd),
        (b"end_start", AnchorPlacement::EndStart),
        (b"end_top", AnchorPlacement::EndStart),
        (b"end", AnchorPlacement::End),
        (b"end_end", AnchorPlacement::EndEnd),
        (b"end_bottom", AnchorPlacement::EndEnd),
        (b"center", AnchorPlacement::Center),
    ];
    PLACEMENTS
        .into_iter()
        .find_map(|(name, placement)| (hash == blake3_64(name)).then_some(placement))
}

fn reference_visibility(visibility: AnchorVisibilityKeyword) -> ReferenceVisibilityPolicy {
    match visibility {
        AnchorVisibilityKeyword::Keep => ReferenceVisibilityPolicy::Keep,
        AnchorVisibilityKeyword::Report => ReferenceVisibilityPolicy::Report,
        AnchorVisibilityKeyword::Suspend => ReferenceVisibilityPolicy::Suspend,
        AnchorVisibilityKeyword::Retire => ReferenceVisibilityPolicy::Retire,
    }
}

fn collision_policy(collision: u64) -> CollisionPolicy {
    match collision {
        hash if hash == blake3_64(b"flip_shift") => CollisionPolicy::FlipShift,
        hash if hash == blake3_64(b"flip") => CollisionPolicy::Flip,
        hash if hash == blake3_64(b"shift") => CollisionPolicy::Shift,
        hash if hash == blake3_64(b"clamp") => CollisionPolicy::Clamp,
        _ => CollisionPolicy::None,
    }
}

fn behind_policy(behind: Option<u64>) -> BehindPolicy {
    match behind {
        Some(h) if h == blake3_64(b"clamp") => BehindPolicy::Clamp,
        Some(h) if h == blake3_64(b"show") => BehindPolicy::Show,
        _ => BehindPolicy::Hide,
    }
}

fn offscreen_policy(offscreen: Option<u64>) -> OffscreenPolicy {
    match offscreen {
        Some(mode) if mode == blake3_64(b"hide") => OffscreenPolicy::Hide,
        Some(mode) if mode == blake3_64(b"clamp_rect") => OffscreenPolicy::ClampRect,
        Some(mode) if mode == blake3_64(b"clamp_ellipse") => OffscreenPolicy::ClampEllipse,
        _ => OffscreenPolicy::Visible,
    }
}

// An explicitly non-dismissible modal with no exit of its own can host a
// separately animated visual. Snapshots themselves never regain interaction.
fn is_modal_barrier(tree: &UiTree, id: NodeId, policy: &PortalSpec) -> bool {
    policy.kind() == Some(LayerKind::Modal)
        && policy.dismiss_on_escape() == Some(false)
        && policy.dismiss_on_backdrop() == Some(false)
        && tree
            .authored_semantics(id)
            .and_then(|s| s.properties.as_ref())
            .and_then(|p| p.busy)
            == Some(true)
        && !tree.can_retain_exit(id)
}

fn has_exiting_content(tree: &UiTree, id: NodeId) -> bool {
    tree.children(id)
        .iter()
        .any(|&child| tree.is_exiting_snapshot(child) && tree.animation_running(child))
}

impl MountedBundle {
    pub(super) fn is_open_modal_barrier(&self, tree: &UiTree, id: NodeId) -> bool {
        matches!(self.bundle.lifecycle.tables.portal_bindings.get(&id), Some(PortalBinding::Open { policy, .. })
            if is_modal_barrier(tree, id, policy))
    }

    pub(super) fn settle_modal_barriers(&mut self, tree: &mut UiTree) {
        self.bundle
            .lifecycle
            .tables
            .modal_barriers
            .retain(|&id, opening| {
                if tree.opening_id(id) != Some(*opening) {
                    return false;
                }
                if has_exiting_content(tree, id) {
                    return true;
                }
                let _ = tree.retire_presentation(*opening);
                false
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::{NodeKind, SeatId};

    #[test]
    fn nested_menu_portal_defaults_to_a_corridor_and_honors_explicit_policy() {
        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, Default::default());
        let menu = tree
            .spawn_child(surface, NodeKind::Box, Default::default())
            .unwrap();
        let anchor = tree
            .spawn_child(menu, NodeKind::Box, Default::default())
            .unwrap();
        let panel = tree
            .spawn_child(surface, NodeKind::Box, Default::default())
            .unwrap();
        let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
        let parent = tree
            .open_presentation(OpenPresentation::surface(
                surface,
                Layer::new(menu, LayerKind::Menu),
            ))
            .unwrap();
        let spec = PortalSpec::new(
            tree.capture_portal_host(surface, surface, PortalClip::Surface, PortalModal::Local)
                .unwrap(),
            seat,
        )
        .with_anchor(tree.occupant_id(anchor))
        .with_kind(Some(LayerKind::Menu));
        for policy in [None, Some(true), Some(false)] {
            tree.publish_declarative_portal_with_corridor(
                surface,
                panel,
                false,
                Some(spec.clone()),
                policy,
            );
            let request = portal_request(&tree, panel, &spec);
            assert_eq!(request.parent_opening(), Some(parent));
            assert_eq!(request.layer().safe_corridor, policy.unwrap_or(true));
        }
    }
}
