//! Binds verified choreography records to the shared host-clock player.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak},
    time::Duration,
};

use fret_core::{
    ClockDomain, NodeId, OccupantId, PseudoState, TreeId, UiTree, WakeDemand,
    behaviors::wake::{ScopedWakeLease, WakeReason},
    behaviors::{MarkerEvent, MotionProperty},
    input::{ActionInterner, CueSpec, HapticKind},
};
use fret_loader::{
    NominalTypeKind, TY_ASSET_CUE_ID, TY_BOOL_ID, TY_DURATION_ID, TY_INT_ID, TY_NUMBER_ID,
    TY_U64_ID, resolve_choreography,
};
use rustc_hash::FxHashMap;
use slotmap::Key;
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    DataStore, SourceSpan, UiValue,
    motion::{
        AuthoredMarkerEvent, FINITE_EXIT_SECONDS, FINITE_MOTION_SECONDS,
        choreography::{
            AbiEdge, Candidate, Channel, Event, Generation, Handoff, Marker, Origin, Phase, Pose,
            Prepared, Program, Runtime, Track, TrackKind,
        },
    },
    sandbox::Checked,
};

use super::{
    BundleError, MountedBundle, motion,
    ports::{BranchProbe, ProbeValues},
    rom::{self, NO_REF},
    style::{self, Inputs},
    vm,
};

type Site = (u64, SmolStr);

#[derive(Default)]
pub(super) struct PreparedChoreography {
    updates: BTreeMap<Site, Prepared>,
    // Use complete old-to-new correspondence when streaming. The same reload
    // ordinal can now refer to a different instance after a sibling grows.
    streaming_sites: Option<BTreeMap<Site, Site>>,
}

pub(super) struct Declaration {
    site: Site,
    instance: usize,
    observer: u32,
    null_ordinal: Option<u64>,
    expression: [u32; 2],
    targets: BTreeMap<SmolStr, usize>,
    program: Arc<Program>,
    probe: BranchProbe,
}

#[derive(Default)]
pub(crate) struct Store(BTreeMap<(TreeId, NodeId), Playback>);

#[derive(Default)]
struct Playback {
    lifetime: Weak<()>,
    players: BTreeMap<Site, Player>,
    nodes: BTreeMap<Generation, OccupantId>,
    exits: BTreeSet<Generation>,
    wakes: [Option<(NodeId, ScopedWakeLease)>; 2],
}

struct Player {
    program: Arc<Program>,
    expression: [u32; 2],
    runtime: Runtime,
    clock: ClockDomain,
    playback_clock: ClockDomain,
}

impl Store {
    pub(crate) fn remove_tree(&mut self, tree: TreeId) {
        self.0.retain(|&(owner, _), _| owner != tree);
    }

    pub(crate) fn advance(&mut self, tree: &mut UiTree, actions: &ActionInterner, privacy: u64) {
        let id = tree.id();
        let reduced = tree.reduced_motion();
        self.0.retain(|&(owner, root), playback| {
            if owner != id {
                return true;
            }
            if playback.lifetime.strong_count() == 0 || tree.kind(root).is_none() {
                return false;
            }
            let mut output = Output {
                tree,
                actions,
                privacy,
                nodes: &playback.nodes,
                exits: &mut playback.exits,
            };
            for player in playback
                .players
                .values_mut()
                .filter(|player| player.runtime.busy())
            {
                let clock = player.playback_clock;
                let now = output.tree.motion_time_in(clock);
                player.runtime.mark_evicted(|id| output.exit_evicted(id));
                player
                    .runtime
                    .advance(now, reduced, |event| output.apply(event, clock));
            }
            playback.update_wake(tree, root);
            true
        });
    }
}

impl MountedBundle {
    pub(super) fn admit_live_choreography(
        &self,
        tree: &mut UiTree,
        store: &DataStore,
        environment: Option<crate::SurfaceEnvironment>,
    ) -> Result<(), BundleError> {
        let Some(playback) = store
            .bundle_choreography
            .0
            .get(&(self.host.tree, self.bundle.root))
        else {
            return Ok(());
        };
        let environment = environment.or(self.host.host_environment);
        for declaration in &self.bundle.choreography {
            let Some(player) = playback.players.get(&declaration.site) else {
                continue;
            };
            declaration.probe.with_values(
                self,
                store,
                &mut vm::Scratch::Live(tree),
                environment,
                |scratch, probe| -> Result<(), BundleError> {
                    let Some(tree) = scratch.live() else {
                        return Ok(());
                    };
                    let view = (environment, probe);
                    let Some(observed) = declaration.observe(self, tree, store, view) else {
                        return Ok(());
                    };
                    let mut targets = Targets::new(tree);
                    targets.include_live(declaration, self, store, view);
                    targets.prepare(&player.runtime, &declaration.program, &observed)?;
                    Ok(())
                },
            )?;
        }
        Ok(())
    }

    pub(super) fn admit_choreography(
        &self,
        previous: &Self,
        (tree, staging): (&mut UiTree, &mut UiTree),
        store: &DataStore,
        (replacement, streaming_instances): (bool, Option<&FxHashMap<u64, Option<usize>>>),
        (retained, exits): (impl Fn(usize) -> Option<NodeId>, impl Fn(NodeId) -> bool),
    ) -> Result<PreparedChoreography, BundleError> {
        let playback = store
            .bundle_choreography
            .0
            .get(&(previous.host.tree, previous.bundle.root));
        let mut prepared = PreparedChoreography {
            streaming_sites: streaming_instances.map(|_| BTreeMap::new()),
            ..Default::default()
        };
        let initial = Runtime::default();
        for declaration in &self.bundle.choreography {
            let prior = if let Some((instances, sites)) =
                streaming_instances.zip(prepared.streaming_sites.as_mut())
            {
                let identity = self.bundle.instances[declaration.instance]
                    .identity
                    .streaming;
                instances
                    .get(&identity)
                    .copied()
                    .flatten()
                    .and_then(|index| {
                        let site = (
                            previous.bundle.instances[index].identity.reload,
                            declaration.site.1.clone(),
                        );
                        let player = playback?.players.get(&site)?;
                        sites.insert(site, declaration.site.clone());
                        Some(player)
                    })
            } else {
                playback.and_then(|playback| playback.players.get(&declaration.site))
            };
            if !replacement && prior.is_none() {
                continue;
            }
            let runtime = prior
                .filter(|player| {
                    !replacement
                        || player.survives_reload(declaration, |target| {
                            playback.is_some_and(|playback| playback.exits.contains(&target))
                                || self.bundle.choreography.iter().any(|declaration| {
                                    declaration.targets.values().any(|&index| {
                                        retained(index)
                                            .is_some_and(|node| generation(node) == target)
                                    })
                                })
                        })
                })
                .map_or(&initial, |player| &player.runtime);
            let view = (self.host.environment, None);
            let Some(observed) = declaration.observe(self, staging, store, view) else {
                continue;
            };
            let mut targets = Targets::new(tree);
            if !replacement
                && let Some(prior) = previous
                    .bundle
                    .choreography
                    .iter()
                    .find(|prior| prior.site == declaration.site)
            {
                for (name, &index) in &prior.targets {
                    let node = &previous.bundle.nodes[index];
                    if !declaration.targets.contains_key(name) && exits(node.node) {
                        targets.insert(name, Some(node.node), None, false, node.visible);
                    }
                }
            }
            for (name, &index) in &declaration.targets {
                let node = retained(index);
                let was_visible = node.is_some_and(|node| {
                    previous
                        .node_index(node)
                        .is_some_and(|old| previous.bundle.nodes[old].visible)
                });
                targets.insert(
                    name,
                    node,
                    Some(index),
                    target_visible(self, staging, store, index, view),
                    was_visible,
                );
            }
            let next = targets.prepare(runtime, &declaration.program, &observed)?;
            if replacement {
                prepared.updates.insert(declaration.site.clone(), next);
            }
        }
        Ok(prepared)
    }

    pub(crate) fn set_instance_clock_domain(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        root_instance: crate::InstanceId,
        instance: crate::InstanceId,
        name: &str,
        clock: ClockDomain,
    ) -> bool {
        if self.check_owner(tree, store).is_err() {
            return false;
        }
        let Some(declaration) = self.bundle.choreography.iter().find(|declaration| {
            declaration.site.1 == name
                && self.scoped_instance_id(
                    root_instance,
                    self.bundle.instances[declaration.instance].state_scope,
                ) == Some(instance)
        }) else {
            return false;
        };
        let Some(player) = store
            .bundle_choreography
            .0
            .get_mut(&(self.host.tree, self.bundle.root))
            .and_then(|playback| playback.players.get_mut(&declaration.site))
        else {
            return false;
        };
        player.clock = clock;
        true
    }
    pub(super) fn link_choreography(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
    ) -> Result<(), BundleError> {
        let mut declarations = Vec::new();
        let mut channels = BTreeSet::new();
        for (instance, frame) in self.bundle.instances.indexed() {
            let owner = &self.bundle.rom.owners[&frame.owner];
            for (index, record) in owner
                .children(0)
                .filter(|(_, r)| r.tag == rom::COMPONENT_BODY)
                .flat_map(|(index, _)| owner.children(index))
                .filter(|(_, r)| r.tag == rom::CHOREO)
            {
                let &[observer, lo, hi] = owner.payload(record) else {
                    return Err(rom::INVALID.into());
                };
                let dag = self
                    .bundle
                    .program
                    .dag(observer)
                    .filter(|dag| dag.owner == owner.id)
                    .ok_or(rom::INVALID)?;
                let ty = dag.result_ty & !fret_loader::NULLABLE_TYPE_BIT;
                let count = if ty == TY_BOOL_ID {
                    2
                } else {
                    let count = self.bundle.program.child_count(ty).ok_or(rom::INVALID)?;
                    if self.bundle.program.nominal_kind(ty) != Some(NominalTypeKind::Enum)
                        || (0..count).any(|slot| self.bundle.program.child_type(ty, slot).is_some())
                    {
                        return Err(rom::INVALID.into());
                    }
                    usize::from(count)
                };
                let null_ordinal = (dag.result_ty != ty).then_some(count as u64);
                fret_loader::choreography_slots(count, null_ordinal.is_some())
                    .ok_or(rom::INVALID)?;
                let count = count + usize::from(null_ordinal.is_some());
                let mut edges = Vec::new();
                let mut coverage = Vec::new();
                let mut targets = BTreeMap::new();
                for (edge, item) in owner.children(index) {
                    if item.tag != rom::EDGE || edges.len() >= 16_384 {
                        return Err(rom::INVALID.into());
                    }
                    let mut items = owner.children(edge);
                    let side =
                        |item: &rom::Record| match (item.tag, item.flags, owner.payload(item)) {
                            (rom::EDGE_STATES, 0, slots) => Ok(Some(slots)),
                            (rom::EDGE_STATES, 1, []) => Ok(None),
                            _ => Err(rom::INVALID),
                        };
                    let from = side(items.next().ok_or(rom::INVALID)?.1)?;
                    let to = side(items.next().ok_or(rom::INVALID)?.1)?;
                    coverage.push((from, to));
                    let mut linked = AbiEdge::default();
                    let mut writers = BTreeSet::new();
                    let mut handoff = false;
                    for (record, item) in items {
                        let input = Inputs::app(
                            self,
                            store,
                            Some(instance),
                            frame.theme_parent,
                            Some(tree),
                        );
                        match item.tag {
                            rom::HANDOFF if !handoff => {
                                handoff = true;
                                linked.handoff = match (item.flags, owner.payload(item)) {
                                    (0, []) => Handoff::Immediate,
                                    (1, []) => Handoff::WaitExit,
                                    (2, &[at]) => Handoff::Overlap(
                                        self.choreography_time(at, owner.id, &input, tree)?,
                                    ),
                                    _ => return Err(rom::INVALID.into()),
                                };
                            }
                            rom::MOTION_CUE => {
                                let (0, &[cue, at, haptic, param]) =
                                    (item.flags, owner.payload(item))
                                else {
                                    return Err(rom::INVALID.into());
                                };
                                let cue = self.choreography_cue(
                                    [cue, haptic, param],
                                    owner.id,
                                    &input,
                                    tree,
                                )?;
                                linked.markers.push(Marker::new(
                                    None,
                                    self.choreography_time(at, owner.id, &input, tree)?,
                                    AuthoredMarkerEvent::Cue(cue),
                                    false,
                                ));
                            }
                            rom::MOTION_TARGET => {
                                let name = self
                                    .bundle
                                    .program
                                    .string(item.handle)
                                    .ok_or(rom::INVALID)?;
                                let target =
                                    frame.named_handle(name).and_then(|id| self.node_index(id));
                                if let Some(target) = target {
                                    targets.insert(SmolStr::new(name), target);
                                }
                                let input = Inputs::app(
                                    self,
                                    store,
                                    Some(instance),
                                    target.or(frame.theme_parent),
                                    Some(tree),
                                );
                                for (track, _) in owner
                                    .children(record)
                                    .filter(|(_, record)| record.tag == rom::TRACK)
                                {
                                    let track = owner
                                        .motion
                                        .get(&track)
                                        .filter(|track| track.choreography())
                                        .ok_or(rom::INVALID)?;
                                    let (animation, transitions) =
                                        motion::choreography_animation(track, &input, tree)?;
                                    let at = Duration::from_secs_f32(animation.delay);
                                    let duration = Duration::from_secs_f32(animation.duration);
                                    let phase = if track.exiting() {
                                        Phase::Exit
                                    } else {
                                        Phase::Enter
                                    };
                                    let mut samples = Vec::new();
                                    for track in &animation.tracks {
                                        let property = track.property();
                                        let stops = track
                                            .frames()
                                            .iter()
                                            .map(|(offset, value)| {
                                                Ok((
                                                    *offset,
                                                    property
                                                        .encode_sample(value)
                                                        .and_then(Pose::new)
                                                        .ok_or(rom::INVALID)?,
                                                ))
                                            })
                                            .collect::<Result<Vec<_>, fret_loader::LoadError>>()?;
                                        samples.push((property, stops));
                                    }
                                    for lane in transitions
                                        .iter()
                                        .copied()
                                        .chain(samples.iter().map(|(lane, _)| *lane))
                                    {
                                        if !writers.insert((name, phase, lane)) {
                                            return Err(rom::INVALID.into());
                                        }
                                    }
                                    let properties = if transitions.is_empty() {
                                        vec![TrackKind::Samples(samples)]
                                    } else {
                                        transitions
                                            .iter()
                                            .copied()
                                            .map(TrackKind::Transition)
                                            .collect()
                                    };
                                    for marker in animation.markers {
                                        let MarkerEvent::Emit(action) = marker.event() else {
                                            continue;
                                        };
                                        if let Some(name) = store.action_interner().resolve(*action)
                                        {
                                            linked.markers.push(Marker::new(
                                                Some(linked.tracks.len()),
                                                duration.mul_f32(marker.offset()),
                                                AuthoredMarkerEvent::Emit(Arc::from(name)),
                                                marker.offset() == 1.0,
                                            ));
                                        }
                                    }
                                    linked.tracks.extend(properties.into_iter().map(|kind| {
                                        Track {
                                            site: SmolStr::new(name),
                                            phase,
                                            at,
                                            duration,
                                            curve: animation.curve,
                                            kind,
                                        }
                                    }));
                                }
                            }
                            _ => return Err(rom::INVALID.into()),
                        }
                    }
                    edges.push(linked);
                }
                let matrix = resolve_choreography(count, coverage).ok_or(rom::INVALID)?;
                let program = Arc::new(Program::from_verified_edges(count, matrix, edges));
                for (name, property) in program.writers().collect::<BTreeSet<_>>() {
                    if let Some(&target) = targets.get(name)
                        && (!channels.insert((self.bundle.nodes[target].node, property))
                            || motion::spatial_lane(property)
                                && self.bundle.nodes[target].props.iter().any(|prop| {
                                    prop.directive.is_some_and(|index| {
                                        let owner = self.bundle.instances[prop.instance].owner;
                                        self.bundle.rom.owners[&owner]
                                            .motion
                                            .get(&index)
                                            .is_some_and(rom::MotionTrack::flip)
                                    })
                                }))
                    {
                        return Err(rom::INVALID.into());
                    }
                }
                let name = self
                    .bundle
                    .program
                    .string(record.symbol)
                    .ok_or(rom::INVALID)?;
                let mut inputs = SmallVec::<[_; 8]>::from_slice(&[(instance, observer)]);
                for &target in targets.values() {
                    inputs.extend(
                        std::iter::successors(Some(target), |&index| {
                            self.bundle.nodes[index].parent
                        })
                        .flat_map(|index| self.bundle.nodes[index].gates.iter())
                        .map(|gate| (gate.instance, gate.dag)),
                    );
                }
                let probe = BranchProbe::new(self, &inputs)?;
                declarations.push(Declaration {
                    site: (frame.identity.reload, name.into()),
                    instance,
                    observer,
                    null_ordinal,
                    expression: [lo, hi],
                    targets,
                    program,
                    probe,
                });
            }
        }
        self.bundle.choreography = declarations;
        Ok(())
    }

    fn choreography_cue(
        &self,
        [cue, haptic, param]: [u32; 3],
        owner: u16,
        input: &Inputs<'_>,
        tree: &mut UiTree,
    ) -> Result<CueSpec, BundleError> {
        let verify = |id, accepted: &[u16]| {
            self.bundle
                .program
                .dag(id)
                .is_some_and(|dag| dag.owner == owner && accepted.contains(&dag.result_ty))
        };
        if !verify(cue, &[TY_ASSET_CUE_ID])
            || (haptic != NO_REF && !verify(haptic, &[TY_U64_ID]))
            || (param != NO_REF && !verify(param, &[TY_NUMBER_ID, TY_INT_ID]))
        {
            return Err(rom::INVALID.into());
        }
        let cue = vm::evaluate_with(&self.bundle.program, cue, input, tree, |result, _| {
            self.bundle.program.cue_id(result.value().as_asset()?)
        })
        .ok()
        .flatten()
        .ok_or(rom::INVALID)?;
        let haptic = if haptic == NO_REF {
            HapticKind::None
        } else {
            use HapticKind as H;
            vm::evaluate_with(&self.bundle.program, haptic, input, tree, |value, _| {
                style::enum_value(
                    value.value(),
                    &[
                        ("none", H::None),
                        ("light", H::Light),
                        ("medium", H::Medium),
                        ("heavy", H::Heavy),
                        ("selection", H::Selection),
                        ("success", H::Success),
                        ("warning", H::Warning),
                        ("error", H::Error),
                    ],
                )
            })
            .map_err(|_| rom::INVALID)?
            .ok_or(rom::INVALID)?
        };
        let param = if param == NO_REF {
            None
        } else {
            Some(
                vm::evaluate_with(&self.bundle.program, param, input, tree, |result, _| {
                    style::number(result.value())
                })
                .ok()
                .flatten()
                .ok_or(rom::INVALID)?,
            )
        };
        Ok(CueSpec::new(cue).with_haptic(haptic).with_param(param))
    }

    fn choreography_time(
        &self,
        dag: u32,
        owner: u16,
        input: &Inputs<'_>,
        tree: &mut UiTree,
    ) -> Result<Duration, BundleError> {
        if dag == NO_REF {
            return Ok(Duration::ZERO);
        }
        self.bundle
            .program
            .dag(dag)
            .filter(|dag| dag.owner == owner && dag.result_ty == TY_DURATION_ID)
            .ok_or(rom::INVALID)?;
        let ms = vm::evaluate_with(&self.bundle.program, dag, input, tree, |value, _| {
            value.value().as_f64()
        })
        .ok()
        .flatten()
        .ok_or(rom::INVALID)?;
        Duration::try_from_secs_f64(ms / 1000.0)
            .ok()
            .filter(|duration| duration.as_secs_f64() <= FINITE_MOTION_SECONDS as f64)
            .ok_or_else(|| rom::INVALID.into())
    }

    pub(super) fn update_choreography(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        previous: Option<(&super::MountedImage, bool)>,
    ) -> Result<(), BundleError> {
        self.update_choreography_with(tree, store, previous, None)
    }

    pub(super) fn update_choreography_with(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        previous: Option<(&super::MountedImage, bool)>,
        prepared: Option<PreparedChoreography>,
    ) -> Result<(), BundleError> {
        let key = (tree.id(), self.bundle.root);
        if self.bundle.choreography.is_empty() && !store.bundle_choreography.0.contains_key(&key) {
            return Ok(());
        }
        let mut playback = std::mem::take(store.bundle_choreography.0.entry(key).or_default());
        playback.lifetime = Arc::downgrade(&self.host.lifetime);
        let result = playback.update(self, tree, store, previous, prepared);
        if playback.players.is_empty() {
            store.bundle_choreography.0.remove(&key);
        } else if let Some(slot) = store.bundle_choreography.0.get_mut(&key) {
            *slot = playback;
        }
        result
    }

    pub(super) fn forget_choreography(&self, store: &mut DataStore) {
        store
            .bundle_choreography
            .0
            .remove(&(self.host.tree, self.bundle.root));
    }

    pub(super) fn holds_choreography_exit(&self, store: &DataStore, node: NodeId) -> bool {
        store
            .bundle_choreography
            .holds_exit(self.host.tree, self.bundle.root, node)
    }

    pub(super) fn choreography_targets(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.bundle.choreography.iter().flat_map(|declaration| {
            declaration
                .targets
                .values()
                .map(|&index| self.bundle.nodes[index].node)
        })
    }
}

impl Store {
    pub(super) fn holds_exit(&self, tree: TreeId, mount: NodeId, node: NodeId) -> bool {
        self.0
            .get(&(tree, mount))
            .is_some_and(|playback| playback.exits.contains(&generation(node)))
    }
}

fn generation(node: NodeId) -> Generation {
    Generation::Live(node.data().as_ffi())
}

impl Declaration {
    fn observe(
        &self,
        mount: &MountedBundle,
        tree: &mut UiTree,
        store: &DataStore,
        (environment, probe): (Option<crate::SurfaceEnvironment>, Option<&ProbeValues>),
    ) -> Option<UiValue> {
        let frame = &mount.bundle.instances[self.instance];
        let input = Inputs::app(
            mount,
            store,
            Some(self.instance),
            frame.theme_parent,
            Some(tree),
        )
        .with_structure_inputs(environment, probe);
        let ordinal = vm::evaluate_with(
            &mount.bundle.program,
            self.observer,
            &input,
            tree,
            |value, tree| {
                let value = value.value();
                if self.null_ordinal.is_some() && value.is_null().ok()? {
                    return self.null_ordinal;
                }
                value
                    .as_bool()
                    .map(u64::from)
                    .or_else(|| value.to_owned_value(tree).ok()?.as_u64())
            },
        )
        .ok()??;
        ordinal_value(ordinal)
    }
}

impl Player {
    fn survives_reload(&self, next: &Declaration, contains: impl Fn(Generation) -> bool) -> bool {
        next.expression == self.expression
            && self.runtime.matches_reload(&self.program, &next.program)
            && self.runtime.bound_generations().all(contains)
    }
}

fn target_visible(
    mount: &MountedBundle,
    tree: &mut UiTree,
    store: &DataStore,
    index: usize,
    (environment, probe): (Option<crate::SurfaceEnvironment>, Option<&ProbeValues>),
) -> bool {
    std::iter::successors(Some(index), |&index| mount.bundle.nodes[index].parent).all(|index| {
        let gates = &mount.bundle.nodes[index].gates;
        gates.is_empty() || {
            let inputs = Inputs::app(mount, store, None, Some(index), Some(tree))
                .with_structure_inputs(environment, probe);
            style::gates_pass_in(gates, inputs, &mut vm::Scratch::Live(tree))
        }
    })
}

impl Playback {
    fn update_wake(&mut self, tree: &UiTree, root: NodeId) {
        let now = tree.frame_monotonic_ns();
        let demand = self
            .players
            .values()
            .fold(WakeDemand::Parked, |demand, player| {
                demand.combine(player.runtime.wake(player.playback_clock, now))
            });
        if demand == WakeDemand::Parked {
            self.wakes = [None, None];
            return;
        }
        let interaction = tree.interaction_root(root);
        let owner = tree.occupant_id(root);
        let surfaces = [Some(root), (root != interaction).then_some(interaction)];
        for (slot, surface) in self.wakes.iter_mut().zip(surfaces) {
            if slot.as_ref().is_some_and(|(registered, wake)| {
                Some(*registered) == surface && wake.update(demand, None)
            }) {
                continue;
            }
            *slot = surface.zip(owner).and_then(|(surface, owner)| {
                tree.register_scoped_wake(
                    surface,
                    owner,
                    WakeReason::Custom("choreography"),
                    demand,
                    None,
                )
                .map(|wake| (surface, wake))
            });
        }
    }

    fn update(
        &mut self,
        mount: &mut MountedBundle,
        tree: &mut UiTree,
        store: &DataStore,
        previous: Option<(&super::MountedImage, bool)>,
        mut prepared: Option<PreparedChoreography>,
    ) -> Result<(), BundleError> {
        let reduced = tree.reduced_motion();
        let privacy = store.privacy_generation();
        let (source, seat) = tree.motion_origin();
        let origin = Origin {
            node: mount.bundle.root,
            source,
            seat,
            privacy_generation: privacy,
        };
        if let Some(occupant) = tree.occupant_id(mount.bundle.root) {
            self.nodes.insert(generation(mount.bundle.root), occupant);
        }
        let mut targets = SmallVec::<[Generation; 8]>::new();
        for declaration in &mount.bundle.choreography {
            for &index in declaration.targets.values() {
                let id = mount.bundle.nodes[index].node;
                if let Some(occupant) = tree.occupant_id(id) {
                    let target = generation(id);
                    self.nodes.insert(target, occupant);
                    if !targets.contains(&target) {
                        targets.push(target);
                    }
                }
            }
        }
        if let Some((_, true)) = previous {
            let mut output = Output {
                tree,
                actions: store.action_interner(),
                privacy,
                nodes: &self.nodes,
                exits: &mut self.exits,
            };
            let streaming_sites = prepared
                .as_mut()
                .and_then(|plan| plan.streaming_sites.take());
            self.players.retain(|site, player| {
                let next_site = match &streaming_sites {
                    Some(sites) => sites.get(site),
                    None => Some(site),
                };
                let reuse = next_site
                    .and_then(|site| {
                        mount
                            .bundle
                            .choreography
                            .iter()
                            .find(|decl| &decl.site == site)
                    })
                    .is_some_and(|decl| {
                        player.survives_reload(decl, |generation| {
                            targets.contains(&generation) || output.exits.contains(&generation)
                        })
                    });
                if !reuse {
                    player
                        .runtime
                        .cancel(|event| output.apply(event, player.playback_clock));
                }
                reuse
            });
            if let Some(mut sites) = streaming_sites {
                self.players = crate::collect_btree_map(
                    std::mem::take(&mut self.players)
                        .into_iter()
                        .filter_map(|(site, player)| Some((sites.remove(&site)?, player))),
                );
            }
        }
        for declaration in &mount.bundle.choreography {
            let next = if let Some(prepared) = &mut prepared {
                let Some(mut next) = prepared.updates.remove(&declaration.site) else {
                    continue;
                };
                next.rebind(|index| generation(mount.bundle.nodes[index].node));
                next
            } else {
                let view = (mount.host.environment, None);
                let Some(observed) = declaration.observe(mount, tree, store, view) else {
                    continue;
                };
                let mut candidates = Targets::new(tree);
                if let Some((previous, false)) = previous
                    && let Some(prior) = previous
                        .choreography
                        .iter()
                        .find(|prior| prior.site == declaration.site)
                {
                    for (name, &index) in &prior.targets {
                        let node = &previous.nodes[index];
                        if !declaration.targets.contains_key(name)
                            && candidates.tree.kind(node.node).is_some()
                        {
                            candidates.insert(name, Some(node.node), None, false, node.visible);
                        }
                    }
                }
                candidates.include_live(declaration, mount, store, view);
                let initial = Runtime::default();
                let runtime = self
                    .players
                    .get(&declaration.site)
                    .map_or(&initial, |player| &player.runtime);
                candidates.prepare(runtime, &declaration.program, &observed)?
            };
            let player = self
                .players
                .entry(declaration.site.clone())
                .or_insert_with(|| Player {
                    program: Arc::clone(&declaration.program),
                    expression: declaration.expression,
                    runtime: Runtime::default(),
                    clock: ClockDomain::Real,
                    playback_clock: ClockDomain::Real,
                });
            let changes_state = next.changes_state();
            if changes_state {
                for (generation, phase, _) in next.writers() {
                    if phase == Phase::Enter
                        && self.exits.remove(&generation)
                        && let Some(id) = self.nodes.get(&generation)
                    {
                        tree.set_pseudo_state(
                            id.node(),
                            PseudoState::EXITING | PseudoState::ENDING,
                            false,
                        );
                        tree.resume_motion_samples(id.node());
                    }
                }
                for generation in next.retiring() {
                    if let Some(id) = self.nodes.get(&generation) {
                        self.exits.insert(generation);
                        tree.freeze_motion_samples(id.node());
                        tree.set_pseudo_state(
                            id.node(),
                            PseudoState::EXITING | PseudoState::ENDING,
                            true,
                        );
                    }
                }
            }
            let mut output = Output {
                tree,
                actions: store.action_interner(),
                privacy,
                nodes: &self.nodes,
                exits: &mut self.exits,
            };
            let now = output.tree.motion_time_in(player.clock);
            let previous_now = output.tree.motion_time_in(player.playback_clock);
            let clock = if changes_state {
                player.clock
            } else {
                player.playback_clock
            };
            let mut next = next;
            next.mark_evicted(|id| output.exit_evicted(id));
            let accepted =
                player
                    .runtime
                    .commit(next, (now, previous_now), origin, reduced, |event| {
                        output.apply(event, clock)
                    });
            if accepted && changes_state {
                player.playback_clock = player.clock;
            }
            player.program = declaration.program.clone();
        }
        self.nodes.retain(|id, _| {
            targets.contains(id)
                || *id == generation(mount.bundle.root)
                || self
                    .players
                    .values()
                    .any(|p| p.runtime.generations().any(|target| target == *id))
        });
        self.update_wake(tree, mount.bundle.root);
        Ok(())
    }
}

fn ordinal_value(mut ordinal: u64) -> Option<UiValue> {
    let mut bytes = [0u8; 20];
    let mut start = bytes.len();
    loop {
        start -= 1;
        bytes[start] = b'0' + (ordinal % 10) as u8;
        ordinal /= 10;
        if ordinal == 0 {
            break;
        }
    }
    std::str::from_utf8(&bytes[start..]).ok().map(UiValue::from)
}

struct TargetSite<'a> {
    name: &'a str,
    generation: Generation,
    node: Option<NodeId>,
    visible: bool,
    was_visible: bool,
}

struct Targets<'a> {
    tree: &'a mut UiTree,
    sites: SmallVec<[TargetSite<'a>; 8]>,
}

impl<'a> Targets<'a> {
    fn new(tree: &'a mut UiTree) -> Self {
        Self {
            tree,
            sites: SmallVec::new(),
        }
    }

    fn insert(
        &mut self,
        name: &'a str,
        node: Option<NodeId>,
        staged: Option<usize>,
        visible: bool,
        was_visible: bool,
    ) {
        let generation = if let Some(node) = node {
            generation(node)
        } else if let Some(index) = staged {
            Generation::Staged(index)
        } else {
            return;
        };
        self.sites.push(TargetSite {
            name,
            generation,
            node,
            visible,
            was_visible,
        });
    }

    fn include_live(
        &mut self,
        declaration: &'a Declaration,
        mount: &MountedBundle,
        store: &DataStore,
        view: (Option<crate::SurfaceEnvironment>, Option<&ProbeValues>),
    ) {
        for (name, &index) in &declaration.targets {
            let retained = &mount.bundle.nodes[index];
            if self.tree.kind(retained.node).is_some() {
                let visible = target_visible(mount, self.tree, store, index, view);
                self.insert(name, Some(retained.node), None, visible, retained.visible);
            }
        }
    }

    fn node(&self, generation: Generation) -> Option<NodeId> {
        self.sites
            .iter()
            .find(|site| site.generation == generation)?
            .node
    }

    fn prepare(
        &mut self,
        runtime: &Runtime,
        program: &Program,
        observed: &UiValue,
    ) -> Result<Prepared, BundleError> {
        let next = runtime
            .prepare(
                program,
                observed,
                Duration::from_secs(FINITE_EXIT_SECONDS),
                self,
            )
            .map_err(|_| super::mount_error("E205", "invalid choreography schedule"))?;
        if next.writers().any(|(generation, _, property)| {
            self.node(generation)
                .is_some_and(|node| self.tree.motion_sample_leased(node, property))
        }) {
            return Err(super::mount_error(
                "E205",
                "choreography channel already has an exclusive writer",
            ));
        }
        Ok(next)
    }
}

impl Candidate for Targets<'_> {
    fn generation(&mut self, site: &str, phase: Phase) -> Option<Generation> {
        let site = self.sites.iter().find(|target| target.name == site)?;
        match phase {
            Phase::Enter if site.visible => Some(site.generation),
            Phase::Exit
                if !site.visible && site.was_visible && self.tree.bounds(site.node?).is_some() =>
            {
                Some(site.generation)
            }
            _ => None,
        }
    }

    fn channel(
        &mut self,
        generation: Generation,
        _: Phase,
        property: MotionProperty,
    ) -> Checked<Channel> {
        let current = self
            .node(generation)
            .and_then(|id| self.tree.motion_sample(id, property))
            .and_then(Pose::new)
            .or_else(|| Pose::new(property.default_sample()))
            .ok_or_else(|| {
                crate::blueprint::invalid(SourceSpan::default(), "non-finite choreography sample")
            })?;
        Ok(Channel {
            current,
            resting: current,
        })
    }
}

struct Output<'a> {
    tree: &'a mut UiTree,
    actions: &'a ActionInterner,
    privacy: u64,
    nodes: &'a BTreeMap<Generation, OccupantId>,
    exits: &'a mut BTreeSet<Generation>,
}

impl Output<'_> {
    // Once core releases a presentation, its choreography must release the
    // matching generation too, without affecting unrelated players.
    fn exit_evicted(&self, generation: Generation) -> bool {
        self.exits.contains(&generation)
            && self
                .live(generation)
                .is_none_or(|node| !self.tree.is_exiting_snapshot(node))
    }

    fn live(&self, generation: Generation) -> Option<NodeId> {
        self.nodes
            .get(&generation)
            .filter(|id| id.is_live_in(self.tree))
            .map(|id| id.node())
    }

    fn apply(&mut self, event: Event<'_>, clock: ClockDomain) -> bool {
        match event {
            Event::Paint {
                generation,
                property,
                pose,
                ..
            } => {
                if let Some(id) = self.live(generation) {
                    self.tree
                        .set_motion_sample(id, property, Some(pose.lanes()));
                }
            }
            Event::Release {
                phase: Phase::Enter,
                generation,
                property,
                ..
            } => {
                if let Some(id) = self.live(generation) {
                    self.tree.set_motion_sample(id, property, None);
                }
            }
            Event::ReleaseExit { generation, .. } => {
                if self.exits.remove(&generation)
                    && let Some(id) = self.live(generation)
                {
                    let _ = self.tree.remove_subtree(id);
                }
            }
            Event::Marker {
                origin,
                target,
                event,
                crossing,
                ..
            } if origin.privacy_generation == self.privacy => {
                let id = target
                    .and_then(|target| self.nodes.get(&target))
                    .map_or(origin.node, |node| node.node());
                let marker = match event {
                    AuthoredMarkerEvent::Cue(spec) => MarkerEvent::Cue(spec.clone()),
                    AuthoredMarkerEvent::Emit(name) => {
                        let Some(action) = self.actions.lookup(name) else {
                            return true;
                        };
                        MarkerEvent::Emit(action)
                    }
                };
                return self.tree.emit_motion_marker_at(
                    id,
                    (origin.source, origin.seat),
                    &marker,
                    self.tree.motion_subframe_offset_s(clock, crossing),
                );
            }
            _ => (),
        }
        true
    }
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use super::*;
    use crate::runtime::{BundleMountOptions, FretBundle};

    #[test]
    fn linking_checks_spatial_writers_against_resolved_forwarded_flip_nodes()
    -> Result<(), BundleError> {
        for (leaf, outer) in [
            ("frame &item", "Wrapper() @flip(duration: 100ms)"),
            ("frame &item @flip(duration: 100ms)", "Wrapper()"),
        ] {
            let source = format!(
                r#"@fret(1)
extern readonly active: Bool
component Leaf() {{
    col {{ {leaf}; frame &other }}
    choreography flow(active) {{ from true -> false {{ &other {{ transition .x duration: 120ms }} }} }}
}}
component Wrapper() {{ Leaf() }}
export component Main() {{ {outer} }}"#
            );
            let (mut tree, mut store) = (UiTree::new(), DataStore::new());
            let paths = [store.path("active")];
            assert!(store.set(paths[0], true.into()));
            let mut mount = FretBundle::compile_single_module(&source)?.mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&paths),
            )?;
            let frame = &mount.bundle.instances[mount.bundle.choreography[0].instance];
            let other = mount
                .node_index(frame.named_handle("other").ok_or(rom::INVALID)?)
                .ok_or(rom::INVALID)?;
            // Model a separately verified caller forwarding its FLIP to this resolved target.
            let prop = mount
                .bundle
                .nodes
                .iter()
                .flat_map(|n| &n.props)
                .find(|prop| {
                    prop.directive.is_some_and(|index| {
                        let owner = mount.bundle.instances[prop.instance].owner;
                        mount.bundle.rom.owners[&owner]
                            .motion
                            .get(&index)
                            .is_some_and(rom::MotionTrack::flip)
                    })
                })
                .cloned()
                .ok_or(rom::INVALID)?;
            mount.bundle.nodes[other].props.push(prop);
            assert!(mount.link_choreography(&mut tree, &store).is_err());
        }
        Ok(())
    }

    #[test]
    fn streaming_reload_keeps_the_playback_and_configured_clocks() -> Result<(), BundleError> {
        let source = r#"@fret(1)
extern readonly running: Bool
keyframes fade { from { opacity: 0 } to { opacity: 1 } }
component Panel() {
    choreography flow(running) {
        from false -> true { &item { play fade duration: 200ms curve: .linear } }
    }
    frame &item(w: 20px, h: 20px)
}
export component Main() {
    col {
        col { text("Prose") }
        Panel()
    }
}
"#;
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let paths = [store.path("running")];
        assert!(store.set(paths[0], false.into()));
        let options = BundleMountOptions::default().with_extern_paths(&paths);
        let mut mount = FretBundle::compile_single_module(source)?
            .mount("Main", &mut tree, &mut store, options)?;
        let owner = (mount.host.tree, mount.bundle.root);
        let root = mount.root_instance();
        let declaration = &mount.bundle.choreography[0];
        let site = declaration.site.clone();
        let instance = mount
            .scoped_instance_id(
                root,
                mount.bundle.instances[declaration.instance].state_scope,
            )
            .ok_or(rom::INVALID)?;
        assert!(mount.set_instance_clock_domain(
            &tree,
            &mut store,
            root,
            instance,
            "flow",
            ClockDomain::Sim
        ));
        assert!(store.set(paths[0], true.into()));
        mount.flush(&mut tree, &mut store)?;
        assert!(mount.set_instance_clock_domain(
            &tree,
            &mut store,
            root,
            instance,
            "flow",
            ClockDomain::Real
        ));
        let revised = source.replace(r#"text("Prose")"#, r#"text("Prose"); text("More")"#);
        let next = FretBundle::compile_single_module(&revised)?;
        mount.reload_streaming(&next, "Main", &mut tree, &mut store, options)?;

        let next_site = &mount.bundle.choreography[0].site;
        assert_ne!(&site, next_site);
        let playback = &store.bundle_choreography.0[&owner];
        assert_eq!(playback.players.len(), 1);
        let player = &playback.players[next_site];
        assert!(player.runtime.busy());
        assert_eq!(player.playback_clock, ClockDomain::Sim);
        assert_eq!(player.clock, ClockDomain::Real);
        Ok(())
    }
}
