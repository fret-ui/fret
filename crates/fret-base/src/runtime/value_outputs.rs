use fret_core::{NodeId, UiTree};
use fret_data::{
    BlueprintError, PathPrivacy, UiBlueprint, WriterAuthority,
    frame::{EditSettlement, SettlementOutcome},
    patch::{
        ControllerCandidate, ControllerProjections, MountAdmission, MountDelta, MountPublication,
        ResidentMountCandidate,
    },
    runtime::MountedBundle,
};
use smallvec::SmallVec;

use super::carousel::{CAN_NEXT, CAN_PREV, Carousel, PAGE_COUNT, SPEC as CAROUSEL};
use super::collection::{
    COMBOBOX, COMMAND_PALETTE, LOCAL_CHIP_ITEMS, SELECTED_LABELS, SelectedLabels,
};
use super::layers::{HOVER_CARD, LOCK_PROGRESS, LOCKED, STACK_DEPTH, TOOLTIP};
use super::menus::{RADIAL_MENU, SELECTED_INDEX, SELECTED_ITEM};
use super::slot_transfer::{DRAGGING, SPEC as SLOT_TRANSFER};
use super::toasts::{SLOT_TONES, TOAST_VIEWPORT};
use super::tree_view::{TreeViewPoolMounts, TreeViewPoolReload, TreeViewPoolReloads};
use super::typewriter::{PROGRESS, REVEALED_CHARS, REVEALING, SPEC as TYPEWRITER, Typewriter};
use super::{BaseRuntime, ControlId, DataStore, InstanceId, UiValue};
use crate::controls::rating::RatingDomain;
use crate::{
    CONTROL_SPECS, ValuePort,
    controls::{Behavior, Feedback},
    port::ReadPort,
};

#[cfg(test)]
thread_local! {
    static CANDIDATE_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl BaseRuntime {
    pub(super) fn retained_controller_output(
        &self,
        instance: InstanceId,
        node: NodeId,
        name: &str,
    ) -> Option<UiValue> {
        let id = self.mount_control(instance, node)?;
        let control = self.state(id)?;
        if matches!(name, SELECTED_ITEM | SELECTED_INDEX)
            && let Behavior::Menus(menu) = &control.behavior
            && !control.secret
        {
            let outputs = menu.radial_outputs.as_ref()?;
            return (if name == SELECTED_ITEM {
                outputs.item
            } else {
                outputs.index
            })
            .then(|| outputs.value(name));
        }
        if name == SLOT_TONES && !control.secret {
            return Some(self.toast_deck(id)?.slot_tones.clone());
        }
        if name == SELECTED_LABELS && !control.secret {
            return Some(
                self.collection(id)?
                    .selected_labels
                    .as_ref()?
                    .value()
                    .clone(),
            );
        }
        if matches!(name, PAGE_COUNT | CAN_PREV | CAN_NEXT) && !control.secret {
            return self.carousel(id)?.scalar_output(control, name);
        }
        if control.spec.tag == COMMAND_PALETTE.tag && !control.secret {
            return self.collection(id)?.palette_output_value(name);
        }
        if matches!(name, LOCKED | LOCK_PROGRESS | STACK_DEPTH)
            && !control.secret
            && let Behavior::Layers(layers) = &control.behavior
        {
            return layers.retained_hover_output(name);
        }
        if matches!(name, REVEALED_CHARS | PROGRESS | REVEALING)
            && !control.secret
            && let Behavior::Typewriter(tw) = &control.behavior
        {
            return tw.retained_output(name);
        }
        if name == DRAGGING
            && !control.secret
            && let Behavior::SlotTransfer(st) = &control.behavior
        {
            return st.retained_output(name);
        }
        (control.spec.value_port()?.name() == name && !control.secret)
            .then(|| control.accepted_value().clone())
    }

    /// Admits a reload and its affected peers together. The kit sees the final candidate
    /// during admission and receives committed deltas only after a successful publication.
    pub fn reload_with_mount_admission<'mount>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &'mount mut MountedBundle,
        blueprint: UiBlueprint,
        peers: impl IntoIterator<Item = &'mount mut MountedBundle>,
        admission: &mut dyn MountAdmission,
    ) -> Result<(), BlueprintError> {
        self.check_owner(tree, store)?;
        let mut peers = peers.into_iter().collect::<SmallVec<[_; 4]>>();
        let mut publication = BasePublication::new(self);
        publication.admission = Some(admission);
        store.reload_mount_group_with(
            tree,
            mount,
            blueprint,
            peers.iter_mut().map(|peer| &mut **peer),
            &mut publication,
        )?;
        publication.committed = true;
        for instance in std::iter::once(mount.root_instance())
            .chain(peers.iter().map(|peer| peer.root_instance()))
        {
            publication
                .controls
                .settle_ime_announcements_for_mount(tree, instance);
        }
        let admission = publication
            .admission
            .take()
            .expect("installed admission hook");
        for instance in std::mem::take(&mut publication.admitted) {
            if let Some(mount) = std::iter::once(&*mount)
                .chain(peers.iter().map(|peer| &**peer))
                .find(|mount| mount.root_instance() == instance)
            {
                let delta = publication.take_delta(mount).unwrap_or_default();
                admission.commit(tree, store, mount, &delta);
                publication
                    .controls_for_mut(mount)
                    .recycle_mount_delta(instance, delta);
            }
        }
        Ok(())
    }

    pub(super) fn queue_value_output(&mut self, id: ControlId) {
        let control = &self.controls[id];
        // has_value_output tracks the primary port (expanded), independently of slot_tones.
        if let Some(instance) = control.mount_instance
            && (control.has_value_output
                || matches!(&control.behavior, Behavior::Menus(menu) if menu.radial_outputs.as_ref().is_some_and(|outputs| outputs.pending))
                || self
                    .toast_deck(id)
                    .is_some_and(|deck| deck.slot_tones_pending)
                || self.collection(id).is_some_and(|collection| {
                    collection.selected_labels.is_some() || collection.has_palette_outputs()
                })
                || self
                    .carousel(id)
                    .is_some_and(|carousel| carousel.has_meta_outputs())
                || matches!(&control.behavior, Behavior::Layers(layers) if layers.hover_outputs_pending)
                || matches!(&control.behavior, Behavior::Typewriter(tw) if tw.outputs_pending)
                || matches!(&control.behavior, Behavior::SlotTransfer(st) if st.outputs_pending))
        {
            self.pending_value_outputs
                .entry(instance)
                .or_default()
                .insert(id);
        }
    }

    pub(super) fn clear_pending_value_outputs(&mut self, instance: InstanceId) {
        if let Some(pending) = self.pending_value_outputs.get_mut(&instance) {
            for id in pending.drain() {
                if let Some(control) = self.controls.get_mut(id) {
                    match &mut control.behavior {
                        Behavior::Feedback(feedback) => {
                            if let Feedback::Toast(deck) = feedback.as_mut() {
                                deck.slot_tones_pending = false;
                            }
                        }
                        Behavior::Menus(menu) => {
                            if let Some(outputs) = &mut menu.radial_outputs {
                                outputs.pending = false;
                            }
                        }
                        Behavior::Carousel(carousel) => {
                            carousel.meta_outputs_pending = false;
                        }
                        Behavior::Collection(collection) => {
                            collection.palette_outputs_pending = false;
                        }
                        Behavior::Layers(layers) => {
                            layers.hover_outputs_pending = false;
                        }
                        Behavior::Typewriter(tw) => {
                            tw.outputs_pending = false;
                        }
                        Behavior::SlotTransfer(st) => {
                            st.outputs_pending = false;
                        }
                        Behavior::Toggle(_)
                        | Behavior::Tabs(_)
                        | Behavior::DragNumber(_)
                        | Behavior::Choices(_)
                        | Behavior::Form(_)
                        | Behavior::Rating(_)
                        | Behavior::Range(_)
                        | Behavior::Disclosure(_)
                        | Behavior::TreeView(_)
                        | Behavior::Sortable(_)
                        | Behavior::InputCapture(_) => {}
                    }
                }
            }
        }
    }

    pub(super) fn take_mount_delta(&mut self, instance: InstanceId) -> MountDelta {
        let delta = self
            .mount_controls
            .get_mut(&instance)
            .map_or(&mut self.scratch.unowned_delta, |mounted| {
                &mut mounted.delta
            });
        std::mem::take(delta)
    }

    pub(super) fn recycle_mount_delta(&mut self, instance: InstanceId, delta: MountDelta) {
        if let Some(mounted) = self.mount_controls.get_mut(&instance) {
            mounted.delta = delta;
        } else {
            self.scratch.unowned_delta = delta;
        }
    }

    pub(super) fn stage_value_outputs(
        &mut self,
        tree: &UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        instance: InstanceId,
        settlements: &[EditSettlement],
    ) {
        if self.active_mount_controls(instance).is_none() {
            return;
        }
        let mut pending = std::mem::take(&mut self.scratch.value_output);
        let mut seen = std::mem::take(&mut self.scratch.value_output_seen);
        let mut collect = |id| {
            if seen.insert(id) {
                pending.push(id);
            }
        };
        for &id in self
            .pending_value_outputs
            .get(&instance)
            .into_iter()
            .flatten()
        {
            collect(id);
        }
        let mut typewriter_props_dirty: SmallVec<[ControlId; 4]> = SmallVec::new();
        let mut cascade_closed_hover: SmallVec<[ControlId; 4]> = SmallVec::new();
        mount.visit_pending_control_bindings(
            store,
            |node, property| {
                self.mount_control(instance, node).is_some_and(|id| {
                    let tag = self.controls[id].spec.tag;
                    if tag == TYPEWRITER.tag
                        && matches!(property, "text" | "reduced-motion")
                        && (mount.has_controller_output(node, REVEALED_CHARS)
                            || mount.has_controller_output(node, PROGRESS)
                            || mount.has_controller_output(node, REVEALING))
                    {
                        if !typewriter_props_dirty.contains(&id) {
                            typewriter_props_dirty.push(id);
                        }
                        return true;
                    }
                    self.controls[id].has_value_output
                        || tag == COMBOBOX.tag
                            && mount.has_controller_output(node, SELECTED_LABELS)
                        || tag == CAROUSEL.tag
                            && (mount.has_controller_output(node, PAGE_COUNT)
                                || mount.has_controller_output(node, CAN_PREV)
                                || mount.has_controller_output(node, CAN_NEXT))
                        || tag == COMMAND_PALETTE.tag
                            && (mount.has_controller_output(node, "open")
                                || mount.has_controller_output(node, "query"))
                        || matches!(
                            &self.controls[id].behavior,
                            Behavior::Layers(layers)
                                if (layers.hover_kind()
                                    && matches!(property, "open" | "lock-delay" | "lock-delay-ms")
                                    && (mount.has_controller_output(node, LOCKED)
                                        || mount.has_controller_output(node, LOCK_PROGRESS)
                                        || mount.has_controller_output(node, STACK_DEPTH)))
                                    || (property == "open"
                                        && layers.content_node().is_some_and(|content| {
                                            tree.layers().open_child_layers(content) > 0
                                        }))
                        )
                        || tag == SLOT_TRANSFER.tag
                            && property == "enabled"
                            && mount.has_controller_output(node, DRAGGING)
                })
            },
            |node| {
                if let Some(id) = self.mount_control(instance, node) {
                    collect(id);
                }
            },
        );
        for settlement in settlements {
            if let Some(id) = self.mount_control(instance, settlement.occupant().node()) {
                collect(id);
            }
        }
        for id in pending.drain(..) {
            seen.remove(&id);
            let Some(control) = self.controls.get(id).filter(|control| {
                control.mount_instance == Some(instance) && tree.occupant_id(control.root).is_some()
            }) else {
                continue;
            };
            if let Behavior::Menus(menu) = &control.behavior
                && let Some(outputs) = menu
                    .radial_outputs
                    .as_ref()
                    .filter(|outputs| outputs.pending)
            {
                let secret = control.secret || control.port.is_secret(store);
                for (name, subscribed) in [
                    (SELECTED_ITEM, outputs.item),
                    (SELECTED_INDEX, outputs.index),
                ] {
                    if subscribed {
                        let value = if secret {
                            UiValue::Null
                        } else {
                            outputs.value(name)
                        };
                        mount.publish_controller_output(store, control.root, name, &value);
                    }
                }
            }
            if let Some(deck) = self.toast_deck(id)
                && deck.slot_tones_pending
                && mount.has_controller_output(control.root, SLOT_TONES)
                && !control.secret
                && !control.port.is_secret(store)
            {
                mount.publish_controller_output(store, control.root, SLOT_TONES, &deck.slot_tones);
            }
            if let Behavior::Layers(layers) = &control.behavior {
                let want_locked =
                    layers.hover_kind() && mount.has_controller_output(control.root, LOCKED);
                let want_progress =
                    layers.hover_kind() && mount.has_controller_output(control.root, LOCK_PROGRESS);
                let want_depth =
                    layers.hover_kind() && mount.has_controller_output(control.root, STACK_DEPTH);
                let has_open_children = layers
                    .content_node()
                    .is_some_and(|content| tree.layers().open_child_layers(content) > 0);
                if want_locked || want_progress || want_depth || has_open_children {
                    let secret = control.secret || control.port.is_secret(store);
                    let projected_open = mount
                        .projected_property(tree, store, control.root, "open")
                        .and_then(|value| value.as_bool());
                    if want_locked || want_progress || want_depth {
                        let (locked, progress, depth) =
                            if secret || cascade_closed_hover.contains(&id) {
                                (false, 0.0, 0)
                            } else {
                                let (mut locked, mut progress, mut depth) =
                                    layers.hover_outputs(tree);
                                let lock_delay_zero = match mount
                                    .projected_property(tree, store, control.root, "lock-delay")
                                    .or_else(|| {
                                        mount.projected_property(
                                            tree,
                                            store,
                                            control.root,
                                            "lock-delay-ms",
                                        )
                                    }) {
                                    Some(value) => crate::controls::props::scalar(&value)
                                        .is_some_and(|ms| ms.is_finite() && ms == 0.0),
                                    None => layers.lock_delay_is_zero(),
                                };
                                match projected_open {
                                    Some(false) => {
                                        locked = false;
                                        progress = 0.0;
                                        depth = 0;
                                    }
                                    Some(true) if lock_delay_zero => {
                                        locked = true;
                                        progress = 1.0;
                                        depth = depth.max(1);
                                    }
                                    _ => {}
                                }
                                (locked, progress, depth)
                            };
                        if want_locked {
                            mount.publish_controller_output(
                                store,
                                control.root,
                                LOCKED,
                                &UiValue::Bool(locked),
                            );
                        }
                        if want_progress {
                            mount.publish_controller_output(
                                store,
                                control.root,
                                LOCK_PROGRESS,
                                &UiValue::F64(progress),
                            );
                        }
                        if want_depth {
                            mount.publish_controller_output(
                                store,
                                control.root,
                                STACK_DEPTH,
                                &UiValue::I64(depth),
                            );
                        }
                    }
                    if has_open_children
                        && projected_open == Some(false)
                        && let Some(parent_content) = layers.content_node()
                    {
                        for child_content in
                            tree.layers_removed_with(|node| node == parent_content)
                        {
                            if child_content == parent_content {
                                continue;
                            }
                            let Some(owner) = self.part_owner(child_content) else {
                                continue;
                            };
                            let Some(child) = self.controls.get(owner.control).filter(|c| {
                                c.mount_instance == Some(instance)
                                    && matches!(&c.behavior, Behavior::Layers(l) if l.hover_kind())
                            }) else {
                                continue;
                            };
                            if !cascade_closed_hover.contains(&owner.control) {
                                cascade_closed_hover.push(owner.control);
                            }
                            if mount.has_controller_output(child.root, LOCKED) {
                                mount.publish_controller_output(
                                    store,
                                    child.root,
                                    LOCKED,
                                    &UiValue::Bool(false),
                                );
                            }
                            if mount.has_controller_output(child.root, LOCK_PROGRESS) {
                                mount.publish_controller_output(
                                    store,
                                    child.root,
                                    LOCK_PROGRESS,
                                    &UiValue::F64(0.0),
                                );
                            }
                            if mount.has_controller_output(child.root, STACK_DEPTH) {
                                mount.publish_controller_output(
                                    store,
                                    child.root,
                                    STACK_DEPTH,
                                    &UiValue::I64(0),
                                );
                            }
                        }
                    }
                }
            }
            if let Behavior::Typewriter(tw) = &control.behavior {
                let props_dirty = typewriter_props_dirty.contains(&id);
                if tw.outputs_pending || props_dirty {
                    let want_chars = mount.has_controller_output(control.root, REVEALED_CHARS);
                    let want_progress = mount.has_controller_output(control.root, PROGRESS);
                    let want_revealing = mount.has_controller_output(control.root, REVEALING);
                    if want_chars || want_progress || want_revealing {
                        let secret = control.secret || control.port.is_secret(store);
                        let (revealed, progress, revealing) = if secret {
                            (0, 0.0, false)
                        } else if props_dirty {
                            let authored_text =
                                mount.projected_property(tree, store, control.root, "text");
                            let authored_reduced = mount
                                .projected_property(tree, store, control.root, "reduced-motion")
                                .and_then(|value| value.as_bool());
                            let part_text = Typewriter::part_text(tree, control);
                            tw.outputs_for_props(
                                tree,
                                authored_text.as_ref().and_then(UiValue::as_str),
                                part_text,
                                authored_reduced,
                            )
                        } else {
                            tw.outputs(tree)
                        };
                        if want_chars {
                            mount.publish_controller_output(
                                store,
                                control.root,
                                REVEALED_CHARS,
                                &UiValue::I64(revealed),
                            );
                        }
                        if want_progress {
                            mount.publish_controller_output(
                                store,
                                control.root,
                                PROGRESS,
                                &UiValue::F64(progress),
                            );
                        }
                        if want_revealing {
                            mount.publish_controller_output(
                                store,
                                control.root,
                                REVEALING,
                                &UiValue::Bool(revealing),
                            );
                        }
                    }
                }
                continue;
            }
            if let Behavior::SlotTransfer(st) = &control.behavior {
                if mount.has_controller_output(control.root, DRAGGING) {
                    let secret = control.secret || control.port.is_secret(store);
                    let dragging = if secret
                        || mount
                            .projected_property(tree, store, control.root, "enabled")
                            .and_then(|value| value.as_bool())
                            == Some(false)
                    {
                        false
                    } else {
                        st.is_dragging(tree, control)
                    };
                    mount.publish_controller_output(
                        store,
                        control.root,
                        DRAGGING,
                        &UiValue::Bool(dragging),
                    );
                }
                continue;
            }
            if control.spec.tag == COMMAND_PALETTE.tag
                && let Some(collection) = self.collection(id)
            {
                let want_open = mount.has_controller_output(control.root, "open");
                let want_query = mount.has_controller_output(control.root, "query");
                let authored_open = (want_open || want_query)
                    .then(|| {
                        mount
                            .projected_property(tree, store, control.root, "open")
                            .and_then(|value| value.as_bool())
                    })
                    .flatten();
                if want_open {
                    let open_secret = control.secret
                        || collection
                            .palette_open_port()
                            .is_some_and(|port| port.is_secret(store));
                    let open_value = if open_secret {
                        UiValue::Null
                    } else {
                        let next = match authored_open {
                            Some(value) if Some(value) != collection.palette_observed_open() => {
                                value
                            }
                            _ => collection.palette_open(),
                        };
                        UiValue::Bool(next)
                    };
                    mount.publish_controller_output(store, control.root, "open", &open_value);
                }
                if want_query {
                    let query_secret = control.secret
                        || collection.palette_query_binding().is_some_and(|binding| {
                            let base = store
                                .vector_projection(binding.path())
                                .map_or(binding.path(), |(base, _)| base);
                            store.privacy(base) == Some(PathPrivacy::Secret)
                        });
                    let query_value = if query_secret {
                        UiValue::Null
                    } else if collection.will_clear_palette_query_on_close(tree, authored_open) {
                        UiValue::from("")
                    } else {
                        let has_in_flight = collection
                            .palette_input()
                            .is_some_and(|input| tree.pending_text_edits(input).next().is_some());
                        let authored = mount
                            .projected_property(tree, store, control.root, "query")
                            .and_then(|value| value.as_str().map(smol_str::SmolStr::new));
                        let next = match authored {
                            Some(value)
                                if !has_in_flight
                                    && !collection.palette_input_value_conflict()
                                    && collection.palette_bound_query() != Some(value.as_str()) =>
                            {
                                value
                            }
                            _ => smol_str::SmolStr::new(collection.filter_query()),
                        };
                        UiValue::from(next)
                    };
                    mount.publish_controller_output(store, control.root, "query", &query_value);
                }
                continue;
            }
            let selected_labels = control.spec.tag == COMBOBOX.tag
                && mount.has_controller_output(control.root, SELECTED_LABELS);
            let carousel_meta = control.spec.tag == CAROUSEL.tag
                && (mount.has_controller_output(control.root, PAGE_COUNT)
                    || mount.has_controller_output(control.root, CAN_PREV)
                    || mount.has_controller_output(control.root, CAN_NEXT));
            let Some(port) = control
                .spec
                .value_port()
                .filter(|_| control.has_value_output || selected_labels || carousel_meta)
            else {
                continue;
            };
            let value = if control.secret || control.port.is_secret(store) {
                UiValue::Null
            } else {
                let applied = control.draft.as_ref().is_some_and(|draft| {
                    settlements.iter().any(|receipt| {
                        receipt.tx().0 == draft.key.tx()
                            && receipt.occupant() == draft.control_occupant
                            && matches!(receipt.outcome(), SettlementOutcome::Applied { .. })
                    })
                });
                let authored = match &control.port {
                    ValuePort::Local(_) if control.local_edited => None,
                    ValuePort::Local(_) => port
                        .default_prop()
                        .and_then(|name| mount.projected_property(tree, store, control.root, name)),
                    _ => mount.projected_property(tree, store, control.root, port.name()),
                };
                if let Behavior::Rating(rating) = &control.behavior {
                    let domain = RatingDomain::read(|name| {
                        mount
                            .projected_property(tree, store, control.root, name)
                            .unwrap_or_default()
                    });
                    let value = authored
                        .as_ref()
                        .filter(|value| {
                            applied || domain != rating.domain || **value != control.observed
                        })
                        .unwrap_or_else(|| control.accepted_value());
                    let accepted = UiValue::F64(domain.value(value));
                    mount.publish_controller_sample(
                        store,
                        control.root,
                        port.name(),
                        &accepted,
                        authored,
                    );
                    continue;
                } else {
                    authored
                        .filter(|value| applied || *value != control.observed)
                        .unwrap_or_else(|| control.accepted_value().clone())
                }
            };
            if selected_labels {
                let property = |name| mount.projected_property(tree, store, control.root, name);
                let source = if property("multiple") == Some(UiValue::Bool(true)) {
                    property(LOCAL_CHIP_ITEMS).unwrap_or_default()
                } else {
                    UiValue::Null
                };
                let previous = self
                    .collection(id)
                    .and_then(|collection| collection.selected_labels.as_deref());
                let labels = SelectedLabels::sample(previous, &source, &value);
                mount.publish_controller_output(store, control.root, SELECTED_LABELS, &labels);
            }
            if carousel_meta
                && let Behavior::Carousel(carousel) = &control.behavior
            {
                let secret = control.secret || control.port.is_secret(store);
                let (pages, can_prev, can_next) = if secret {
                    (0, false, false)
                } else {
                    let port_writable =
                        control.port.writer_authority(store) != WriterAuthority::ReadOnly;
                    carousel.scalar_outputs_for_props(
                        control,
                        crate::controls::props::TypedProps::new(&|key| {
                            mount
                                .projected_property(tree, store, control.root, key)
                                .unwrap_or_default()
                        }),
                        &value,
                        port_writable,
                    )
                };
                if mount.has_controller_output(control.root, PAGE_COUNT) {
                    mount.publish_controller_output(
                        store,
                        control.root,
                        PAGE_COUNT,
                        &UiValue::I64(pages),
                    );
                }
                if mount.has_controller_output(control.root, CAN_PREV) {
                    mount.publish_controller_output(
                        store,
                        control.root,
                        CAN_PREV,
                        &UiValue::Bool(can_prev),
                    );
                }
                if mount.has_controller_output(control.root, CAN_NEXT) {
                    mount.publish_controller_output(
                        store,
                        control.root,
                        CAN_NEXT,
                        &UiValue::Bool(can_next),
                    );
                }
            }
            if control.has_value_output {
                mount.publish_controller_output(store, control.root, port.name(), &value);
            }
        }
        self.scratch.value_output = pending;
        self.scratch.value_output_seen = seen;
    }

    fn relative_lengths_pending(
        &self,
        tree: &UiTree,
        instance: InstanceId,
        surface: NodeId,
    ) -> bool {
        self.mount_controls.get(&instance).is_some_and(|mounted| {
            !mounted.relative_lengths.is_empty()
                && mounted.view != self.controller_view(tree, surface)
        })
    }

    pub(super) fn stage_candidate_value(
        &self,
        tree: &UiTree,
        view: Option<fret_core::layout::ViewportMetrics>,
        store: &mut DataStore,
        instance: InstanceId,
        candidate: &ControllerCandidate<'_>,
        edits: &mut ControllerProjections<'_>,
    ) {
        // Tabs has already restored any previous panel's child lifecycle.
        let tag = candidate.tag();
        if matches!(tag, "row" | "col" | "frame" | "stack" | "text") {
            return;
        }
        #[cfg(test)]
        CANDIDATE_SCANS.set(CANDIDATE_SCANS.get() + 1);
        let Some(spec) = CONTROL_SPECS.iter().find(|spec| spec.tag == tag) else {
            return;
        };
        if spec.tag == RADIAL_MENU.tag
            && (candidate.has_output(SELECTED_ITEM) || candidate.has_output(SELECTED_INDEX))
        {
            // A reload may copy native samples before the new item bindings are known.
            // Match the surviving occupant first, even when several items share a key.
            let selected = candidate
                .previous()
                .filter(|_| !candidate.resets_session())
                .and_then(|node| self.mount_control(instance, node))
                .and_then(|id| self.state(id))
                .filter(|control| !control.secret && !control.port.is_secret(store))
                .and_then(|control| {
                    let Behavior::Menus(menu) = &control.behavior else {
                        return None;
                    };
                    menu.primary_radial_aim(tree, control)
                })
                .and_then(|(node, key)| {
                    let (index, part) = candidate
                        .bundle_parts()
                        .filter(|part| part.is_part("item"))
                        .enumerate()
                        .find(|(_, part)| part.previous() == Some(node))?;
                    if !part.is_available() {
                        return None;
                    }
                    let value = ["item-key", "key"]
                        .into_iter()
                        .find_map(|name| {
                            part.property(store, name)
                                .filter(|value| value.as_str().is_some())
                        })
                        .or_else(|| part.key().map(UiValue::from))?;
                    (value.as_str() == Some(key)).then_some((value, index))
                });
            if candidate.has_output(SELECTED_INDEX) {
                edits.value(
                    SELECTED_INDEX,
                    selected
                        .as_ref()
                        .map_or(UiValue::Null, |(_, index)| UiValue::I64(*index as i64)),
                );
            }
            if candidate.has_output(SELECTED_ITEM) {
                edits.value(
                    SELECTED_ITEM,
                    selected.map_or(UiValue::Null, |(value, _)| value),
                );
            }
        }
        if spec.tag == TOAST_VIEWPORT.tag && candidate.has_output(SLOT_TONES) {
            let deck = candidate
                .previous()
                .and_then(|node| self.mount_control(instance, node))
                .filter(|&id| self.state(id).is_some_and(|control| !control.secret))
                .and_then(|id| self.toast_deck(id));
            let tones = candidate
                .bundle_parts()
                .filter(|part| part.is_part("item"))
                .map(|item| {
                    let tone = item.previous().and_then(|node| deck?.slot_tone(node));
                    UiValue::from(tone.unwrap_or("neutral"))
                })
                .collect();
            edits.value(SLOT_TONES, UiValue::List(tones));
        }
        if (spec.tag == TOOLTIP.tag || spec.tag == HOVER_CARD.tag)
            && (candidate.has_output(LOCKED)
                || candidate.has_output(LOCK_PROGRESS)
                || candidate.has_output(STACK_DEPTH))
        {
            let secret = candidate
                .read_binding("open")
                .or_else(|| candidate.write_binding("open").map(|binding| binding.path()))
                .is_some_and(|path| {
                    let base = store.vector_projection(path).map_or(path, |(base, _)| base);
                    store.privacy(base) == Some(PathPrivacy::Secret)
                });
            let (locked, progress, depth) = if secret {
                (false, 0.0, 0)
            } else {
                let (mut locked, mut progress, mut depth) = candidate
                    .previous()
                    .filter(|_| !candidate.resets_session())
                    .and_then(|node| self.mount_control(instance, node))
                    .and_then(|id| self.state(id))
                    .filter(|control| !control.secret && !control.port.is_secret(store))
                    .and_then(|control| match &control.behavior {
                        Behavior::Layers(layers) => Some(layers.hover_outputs(tree)),
                        _ => None,
                    })
                    .unwrap_or((false, 0.0, 0));
                let open = candidate
                    .property(store, "open")
                    .and_then(|value| value.as_bool())
                    .or_else(|| {
                        candidate
                            .property(store, "default-open")
                            .and_then(|value| value.as_bool())
                    });
                let lock_delay_zero = candidate
                    .property(store, "lock-delay")
                    .or_else(|| candidate.property(store, "lock-delay-ms"))
                    .and_then(|value| crate::controls::props::scalar(&value))
                    .is_some_and(|ms| ms.is_finite() && ms == 0.0);
                match open {
                    Some(false) => {
                        locked = false;
                        progress = 0.0;
                        depth = 0;
                    }
                    Some(true) if lock_delay_zero => {
                        locked = true;
                        progress = 1.0;
                        depth = depth.max(1);
                    }
                    _ => {}
                }
                (locked, progress, depth)
            };
            if candidate.has_output(LOCKED) {
                edits.value(LOCKED, UiValue::Bool(locked));
            }
            if candidate.has_output(LOCK_PROGRESS) {
                edits.value(LOCK_PROGRESS, UiValue::F64(progress));
            }
            if candidate.has_output(STACK_DEPTH) {
                edits.value(STACK_DEPTH, UiValue::I64(depth));
            }
        }
        if spec.tag == TYPEWRITER.tag
            && (candidate.has_output(REVEALED_CHARS)
                || candidate.has_output(PROGRESS)
                || candidate.has_output(REVEALING))
        {
            let prev_tw = candidate
                .previous()
                .filter(|_| !candidate.resets_session())
                .and_then(|node| self.mount_control(instance, node))
                .and_then(|id| self.state(id))
                .filter(|control| !control.secret && !control.port.is_secret(store))
                .and_then(|control| match &control.behavior {
                    Behavior::Typewriter(tw) => Some(tw.as_ref()),
                    _ => None,
                });
            let authored_text = candidate.property(store, "text");
            let part_text = candidate
                .bundle_parts()
                .find(|part| part.is_part("text"))
                .and_then(|part| part.text_content());
            let authored_reduced =
                candidate.property(store, "reduced-motion") == Some(UiValue::Bool(true));
            let (revealed, progress, revealing) = Typewriter::candidate_outputs(
                prev_tw,
                tree,
                authored_text.as_ref().and_then(UiValue::as_str),
                part_text,
                authored_reduced,
            );
            if candidate.has_output(REVEALED_CHARS) {
                edits.value(REVEALED_CHARS, UiValue::I64(revealed));
            }
            if candidate.has_output(PROGRESS) {
                edits.value(PROGRESS, UiValue::F64(progress));
            }
            if candidate.has_output(REVEALING) {
                edits.value(REVEALING, UiValue::Bool(revealing));
            }
            return;
        }
        if spec.tag == SLOT_TRANSFER.tag && candidate.has_output(DRAGGING) {
            let enabled = candidate
                .property(store, "enabled")
                .and_then(|value| value.as_bool())
                .unwrap_or(true);
            let dragging = enabled
                && candidate
                    .previous()
                    .filter(|_| !candidate.resets_session())
                    .and_then(|node| self.mount_control(instance, node))
                    .and_then(|id| self.state(id))
                    .filter(|control| !control.secret && !control.port.is_secret(store))
                    .is_some_and(|control| match &control.behavior {
                        Behavior::SlotTransfer(st) => st.is_dragging(tree, control),
                        _ => false,
                    });
            edits.value(DRAGGING, UiValue::Bool(dragging));
            return;
        }
        if spec.tag == COMMAND_PALETTE.tag
            && (candidate.has_output("open") || candidate.has_output("query"))
        {
            let previous_collection = candidate
                .previous()
                .filter(|_| !candidate.resets_session())
                .and_then(|node| self.mount_control(instance, node))
                .and_then(|id| self.collection(id));
            if candidate.has_output("open") {
                let open = candidate
                    .property(store, "open")
                    .and_then(|value| value.as_bool())
                    .or_else(|| {
                        previous_collection
                            .filter(|collection| collection.palette_observed_open().is_none())
                            .map(|collection| collection.palette_open())
                    })
                    .or_else(|| {
                        candidate
                            .property(store, "default-open")
                            .and_then(|value| value.as_bool())
                    })
                    .unwrap_or(false);
                edits.value("open", UiValue::Bool(open));
            }
            if candidate.has_output("query") {
                let query = if let Some(authored) = candidate
                    .property(store, "query")
                    .and_then(|value| value.as_str().map(smol_str::SmolStr::new))
                {
                    previous_collection
                        .filter(|collection| {
                            collection.palette_bound_query() == Some(authored.as_str())
                        })
                        .map_or(authored, |collection| {
                            smol_str::SmolStr::new(collection.filter_query())
                        })
                } else if let Some(collection) = previous_collection
                    .filter(|collection| collection.palette_bound_query().is_none())
                {
                    smol_str::SmolStr::new(collection.filter_query())
                } else {
                    candidate
                        .property(store, "default-query")
                        .and_then(|value| value.as_str().map(smol_str::SmolStr::new))
                        .unwrap_or_default()
                };
                edits.value("query", UiValue::from(query));
            }
            return;
        }
        let selected_labels = spec.tag == COMBOBOX.tag && candidate.has_output(SELECTED_LABELS);
        let carousel_meta = spec.tag == CAROUSEL.tag
            && (candidate.has_output(PAGE_COUNT)
                || candidate.has_output(CAN_PREV)
                || candidate.has_output(CAN_NEXT));
        let Some(port) = spec
            .value_port()
            .filter(|port| candidate.has_output(port.name()) || selected_labels || carousel_meta)
        else {
            return;
        };
        let previous = candidate
            .previous()
            .and_then(|node| self.mount_control(instance, node))
            .and_then(|id| self.state(id));
        let domain = (spec.kind == crate::ControlKind::Rating).then(|| {
            RatingDomain::read(|name| candidate.property(store, name).unwrap_or_default())
        });
        let value = if let Some(value) = candidate.property(store, port.name()) {
            let read = candidate.read_binding(port.name());
            let write = candidate.write_binding(port.name());
            let same_read = |previous: &ReadPort| match previous {
                ReadPort::Literal => read.is_none(),
                ReadPort::Binding(previous) => read == Some(*previous),
            };
            previous
                .filter(|control| {
                    control.observed == value
                        && !matches!(&control.behavior, Behavior::Rating(rating) if Some(rating.domain) != domain)
                        && match &control.port {
                            ValuePort::Local(_) => false,
                            ValuePort::Controlled { read, .. }
                            | ValuePort::AuthoredControlled { read, .. } => {
                                same_read(read) && write.is_none()
                            }
                            ValuePort::TwoWay {
                                read,
                                write: previous,
                            } => same_read(read) && write == Some(*previous),
                        }
                })
                .map_or(value, |control| control.accepted_value().clone())
        } else if let Some(previous) = previous.filter(|control| {
            control.value_state.local_edited && matches!(control.port, ValuePort::Local(_))
        }) {
            previous.accepted_value().clone()
        } else if let Some(default) = port
            .default_prop()
            .and_then(|name| candidate.property(store, name))
        {
            default
        } else {
            let mut behavior = Behavior::new(spec.kind);
            let properties = candidate.evaluated_properties(store);
            behavior.configure(
                |key| {
                    properties
                        .iter()
                        .rfind(|(name, _)| *name == key)
                        .map_or(UiValue::Null, |(_, value)| value.clone())
                },
                self.timed.now(tree),
                view,
            );
            behavior.default_value()
        };
        let value = match domain {
            Some(domain) => UiValue::F64(domain.value(&value)),
            None => value,
        };
        if selected_labels {
            let source = if candidate.property(store, "multiple") == Some(UiValue::Bool(true)) {
                candidate
                    .property(store, LOCAL_CHIP_ITEMS)
                    .unwrap_or_default()
            } else {
                UiValue::Null
            };
            let retained = candidate
                .previous()
                .and_then(|node| self.mount_control(instance, node))
                .and_then(|id| self.collection(id))
                .and_then(|collection| collection.selected_labels.as_deref());
            edits.value(
                SELECTED_LABELS,
                SelectedLabels::sample(retained, &source, &value),
            );
        }
        if carousel_meta {
            let mut slides = 0usize;
            let mut has_track = false;
            for part in candidate.bundle_parts() {
                if part.is_part("slide") {
                    slides += 1;
                } else if part.is_part("carousel_track") {
                    has_track = true;
                }
            }
            let disabled = candidate.property(store, "disabled") == Some(UiValue::Bool(true));
            let readonly = candidate.property(store, "read-only") == Some(UiValue::Bool(true));
            let read_secret = candidate
                .read_binding(port.name())
                .or_else(|| {
                    candidate
                        .write_binding(port.name())
                        .map(|binding| binding.path())
                })
                .is_some_and(|path| {
                    let base = store.vector_projection(path).map_or(path, |(base, _)| base);
                    store.privacy(base) == Some(PathPrivacy::Secret)
                });
            let port_writable = if read_secret || readonly {
                false
            } else if let Some(write) = candidate.write_binding(port.name()) {
                store.writer_authority(write.path()) != WriterAuthority::ReadOnly
            } else if candidate.has_active_property(port.name()) {
                let has_input = candidate.property(store, port.name()).is_some();
                has_input
                    && port
                        .request_action()
                        .is_some_and(|request| candidate.has_authored_event(request))
            } else {
                true
            };
            let writable = port_writable && !disabled;
            let properties = candidate.evaluated_properties(store);
            let measured_can_loop = has_track
                .then(|| {
                    previous.and_then(|control| {
                        let Behavior::Carousel(carousel) = &control.behavior else {
                            return None;
                        };
                        carousel.measured_can_loop_if_matching(
                            slides,
                            crate::controls::props::TypedProps::new(&|key| {
                                properties
                                    .iter()
                                    .rfind(|(name, _)| *name == key)
                                    .map_or(UiValue::Null, |(_, value)| value.clone())
                            })
                            .with_view(view),
                        )
                    })
                })
                .flatten();
            let (pages, can_prev, can_next) = Carousel::candidate_outputs(
                slides,
                crate::controls::props::TypedProps::new(&|key| {
                    properties
                        .iter()
                        .rfind(|(name, _)| *name == key)
                        .map_or(UiValue::Null, |(_, value)| value.clone())
                })
                .with_view(view),
                &value,
                writable,
                measured_can_loop,
            );
            if candidate.has_output(PAGE_COUNT) {
                edits.value(PAGE_COUNT, UiValue::I64(pages));
            }
            if candidate.has_output(CAN_PREV) {
                edits.value(CAN_PREV, UiValue::Bool(can_prev));
            }
            if candidate.has_output(CAN_NEXT) {
                edits.value(CAN_NEXT, UiValue::Bool(can_next));
            }
        }
        if candidate.has_output(port.name()) {
            edits.value(port.name(), value);
        }
    }
}

type Retry = std::sync::Arc<std::sync::OnceLock<MountDelta>>;
pub(super) type StagedDeltas = SmallVec<[(InstanceId, MountDelta, Retry); 4]>;

/// Stages controller projections without consuming pending work or changing a controller.
pub(crate) struct BasePublication<'a> {
    controls: &'a mut BaseRuntime,
    additional: Option<(InstanceId, &'a mut BaseRuntime)>,
    admission: Option<&'a mut dyn MountAdmission>,
    admitted: SmallVec<[InstanceId; 4]>,
    validated_protocols: SmallVec<[InstanceId; 4]>,
    deltas: StagedDeltas,
    resident_reloads: SmallVec<[(InstanceId, TreeViewPoolReloads); 2]>,
    replacement_pools: SmallVec<[(InstanceId, TreeViewPoolMounts); 2]>,
    candidate_tree_views: SmallVec<[InstanceId; 2]>,
    attach_bundle: bool,
    committed: bool,
    share_snapshot: bool,
}

impl<'a> BasePublication<'a> {
    pub(crate) fn new(controls: &'a mut BaseRuntime) -> Self {
        let deltas = std::mem::take(&mut controls.publication_deltas);
        Self {
            controls,
            additional: None,
            admission: None,
            admitted: SmallVec::new(),
            validated_protocols: Default::default(),
            deltas,
            resident_reloads: SmallVec::new(),
            replacement_pools: SmallVec::new(),
            candidate_tree_views: SmallVec::new(),
            attach_bundle: false,
            committed: false,
            share_snapshot: true,
        }
    }

    pub(super) fn internal(controls: &'a mut BaseRuntime) -> Self {
        let mut publication = Self::new(controls);
        publication.share_snapshot = false;
        publication
    }

    pub(super) fn for_bundle_reload(controls: &'a mut BaseRuntime, mount: &MountedBundle) -> Self {
        let attach = !controls.mount_controls.contains_key(&mount.root_instance());
        let mut publication = Self::internal(controls);
        publication.attach_bundle = attach;
        publication
    }

    pub(crate) fn with_additional(
        mut self,
        additional: Option<(InstanceId, &'a mut BaseRuntime)>,
    ) -> Self {
        self.additional = additional;
        self
    }

    // The staged viewport precedes layout. Drop clears it even on admission failure.
    pub(crate) fn set_frame_view(
        &mut self,
        view: Option<(NodeId, fret_core::layout::ViewportMetrics)>,
    ) {
        self.controls.frame_view = view;
        if let Some((_, controls)) = &mut self.additional {
            controls.frame_view = view;
        }
    }

    fn controls_for(&self, mount: &MountedBundle) -> &BaseRuntime {
        self.additional
            .as_ref()
            .filter(|(instance, _)| *instance == mount.root_instance())
            .map_or(&*self.controls, |(_, controls)| &**controls)
    }

    fn controls_for_mut(&mut self, mount: &MountedBundle) -> &mut BaseRuntime {
        match &mut self.additional {
            Some((instance, controls)) if *instance == mount.root_instance() => controls,
            _ => self.controls,
        }
    }

    pub(crate) fn take_delta(&mut self, mount: &MountedBundle) -> Option<MountDelta> {
        let index = self
            .deltas
            .iter()
            .position(|(instance, _, _)| *instance == mount.root_instance())?;
        let (_, mut delta, _retry) = self.deltas.remove(index);
        if self.committed && self.share_snapshot {
            mount.publish_attached_delta(&mut delta);
        }
        (delta != MountDelta::default()).then_some(delta)
    }

    pub(crate) fn reconcile_retired_bundle(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
    ) {
        self.controls_for_mut(mount)
            .reconcile_retired_bundle(tree, store, mount);
    }

    pub(crate) fn refresh_motion_preferences(&mut self, tree: &mut UiTree) {
        self.controls.refresh_tab_motion(tree);
        super::carousel::Carousel::refresh_timers(self.controls, tree);
        super::typewriter::Typewriter::refresh_timers(self.controls, tree);
        if let Some((_, controls)) = &mut self.additional {
            controls.refresh_tab_motion(tree);
            super::carousel::Carousel::refresh_timers(controls, tree);
            super::typewriter::Typewriter::refresh_timers(controls, tree);
        }
    }

    pub(crate) fn finish_flush<'mount>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mounts: impl Iterator<Item = &'mount MountedBundle>,
        settle_ime: bool,
        mut receive: impl FnMut(&mut UiTree, &DataStore, &MountedBundle, &MountDelta),
    ) {
        self.committed = true;
        self.controls.floating.refresh(tree);
        if let Some((_, controls)) = &mut self.additional {
            controls.floating.refresh(tree);
        }
        for mount in mounts {
            let instance = mount.root_instance();
            if self.validated_protocols.contains(&instance) {
                self.controls_for_mut(mount)
                    .record_protocol_admission(mount);
            }
            if settle_ime {
                self.controls_for_mut(mount)
                    .settle_ime_announcements_for_mount(tree, instance);
            }
            if let Some(delta) = self.take_delta(mount) {
                let controls = self.controls_for_mut(mount);
                controls.settle_published_tree_skins(tree, store, mount);
                controls.settle_published_palette_editors(tree, store, mount);
                receive(tree, store, mount, &delta);
                self.controls_for_mut(mount)
                    .recycle_mount_delta(instance, delta);
            }
        }
    }
}

impl Drop for BasePublication<'_> {
    fn drop(&mut self) {
        self.set_frame_view(None);
        // Admission receives only source mounts. A successful batch still
        // commits every binary peer, even if no callback requested its delta.
        while let Some((instance, delta, retry)) = self.deltas.pop() {
            if !self.committed {
                let _ = retry.set(delta);
            } else if delta != MountDelta::default() {
                let controls = match &mut self.additional {
                    Some((owner, controls)) if *owner == instance => &mut **controls,
                    _ => &mut *self.controls,
                };
                controls.recycle_mount_delta(instance, delta);
            }
        }
        self.controls.publication_deltas = std::mem::take(&mut self.deltas);
    }
}

impl MountPublication for BasePublication<'_> {
    fn validate_candidate(
        &mut self,
        current: &MountedBundle,
        candidate: &MountedBundle,
    ) -> Result<(), fret_data::runtime::BundleError> {
        let controls = self.controls_for(current);
        candidate.validate_protocols(&controls.protocols)?;
        if !controls.protocols.is_empty() {
            self.validated_protocols.push(current.root_instance());
        }
        Ok(())
    }

    fn allows_deferred_display_staging(&self) -> bool {
        self.admission.is_none()
            && self.controls.protocols.is_empty()
            && self
                .additional
                .as_ref()
                .is_none_or(|(_, c)| c.protocols.is_empty())
    }
    fn defer_reload_children(&self, controller: u8, role: &str) -> bool {
        controller == crate::controls::tabs::SPEC.wire_id() && role == crate::registry::PANEL.0
    }

    fn retained_output(&self, mount: &MountedBundle, node: NodeId, name: &str) -> Option<UiValue> {
        self.controls_for(mount)
            .retained_controller_output(mount.root_instance(), node, name)
    }

    fn admission(&mut self, mount: &MountedBundle) -> Option<&mut dyn MountAdmission> {
        let hook = self.admission.as_mut()?;
        let instance = mount.root_instance();
        if !self.admitted.contains(&instance) {
            self.admitted.push(instance);
        }
        Some(&mut **hook)
    }

    fn pending(&self, tree: &UiTree, store: &DataStore, mount: &MountedBundle) -> bool {
        let controls = self.controls_for(mount);
        if controls.relative_lengths_pending(
            tree,
            mount.root_instance(),
            mount.presenting_surface(),
        ) {
            return true;
        }
        if controls.radial_bindings_pending(tree, store, mount) {
            return true;
        }
        if mount.module().is_none() {
            return self.attach_bundle
                && mount
                    .control_candidates()
                    .any(|node| super::mounted_spec(mount, node).is_some())
                || controls.bundle_tabs_pending(store, mount);
        }
        if controls.tabs.tabs_count == 0 && controls.index.tree_views.is_empty() {
            return false;
        }
        let instance = mount.root_instance();
        if controls.active.pending_bindings.iter().any(|&id| {
            let control = &controls.controls[id];
            control.mount_instance == Some(instance)
                && matches!(control.behavior, Behavior::Tabs(_))
        }) {
            return true;
        }
        let mut pending = false;
        mount.visit_pending_control_bindings(
            store,
            |node, property| {
                controls
                    .mount_control(instance, node)
                    .or_else(|| controls.part_owner(node).map(|owner| owner.control))
                    .is_some_and(|id| {
                        controls.control_owned_by(id, instance)
                            && (matches!(controls.controls[id].behavior, Behavior::Tabs(_))
                                || (controls.index.tree_views.contains(&id)
                                    && ((controls.controls[id].root == node
                                        && matches!(
                                            property,
                                            "row-template"
                                                | "row-height"
                                                | "row-overscan"
                                                | "row-capacity"
                                        ))
                                        || property == "part")))
                    })
            },
            |_| pending = true,
        );
        pending
    }

    fn stage(
        &mut self,
        tree: &UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        settlements: &[EditSettlement],
    ) {
        self.controls_for_mut(mount).stage_value_outputs(
            tree,
            store,
            mount,
            mount.root_instance(),
            settlements,
        );
    }

    fn prepare(
        &mut self,
        tree: &UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        candidate: ControllerCandidate<'_>,
        edits: &mut ControllerProjections<'_>,
    ) {
        if candidate.tag() == super::tree_view::TREE_VIEW.tag
            && !self.candidate_tree_views.contains(&mount.root_instance())
        {
            self.candidate_tree_views.push(mount.root_instance());
        }
        let controls = self.controls_for(mount);
        controls.stage_tabs_candidate(
            store,
            mount.root_instance(),
            &candidate,
            || candidate.owned_parts(tree, mount),
            edits,
        );
        controls.stage_candidate_value(
            tree,
            controls.controller_view(tree, mount.presenting_surface()),
            store,
            mount.root_instance(),
            &candidate,
            edits,
        );
    }

    fn has_resident_mounts(&self, mount: &MountedBundle, _reloading: bool) -> bool {
        let controls = self.controls_for(mount);
        self.candidate_tree_views.contains(&mount.root_instance())
            || controls
                .index
                .tree_views
                .iter()
                .any(|&id| controls.control_owned_by(id, mount.root_instance()))
    }

    fn prepare_resident_mounts(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
        candidate: &ResidentMountCandidate<'_>,
    ) -> Result<SmallVec<[NodeId; 4]>, BlueprintError> {
        let instance = mount.root_instance();
        self.resident_reloads
            .retain(|(owner, _)| *owner != instance);
        self.replacement_pools
            .retain(|(owner, _)| *owner != instance);
        let plans = self
            .controls_for(mount)
            .prepare_tree_view_pool_reloads(tree, store, mount, candidate)?;
        if candidate.has_tree() {
            let replacements = self
                .controls_for(mount)
                .prepare_tree_view_pool_mounts(tree, store, mount, candidate, &plans)?;
            if !replacements.is_empty() {
                self.replacement_pools
                    .push((mount.root_instance(), replacements));
            }
        }
        let closing = plans
            .iter()
            .flat_map(TreeViewPoolReload::closing_layers)
            .collect();
        if !plans.is_empty() {
            self.resident_reloads.push((mount.root_instance(), plans));
        }
        Ok(closing)
    }

    fn try_publish_resident_mounts(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &MountedBundle,
    ) -> Result<(), BlueprintError> {
        if let Some(index) = self
            .resident_reloads
            .iter()
            .position(|(instance, _)| *instance == mount.root_instance())
        {
            let (_, plans) = self.resident_reloads.swap_remove(index);
            self.controls_for_mut(mount)
                .publish_tree_view_pool_reloads(tree, store, plans)?;
        }
        Ok(())
    }

    fn try_commit(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &mut MountedBundle,
        presence: &[NodeId],
        settlements: &[EditSettlement],
    ) -> Result<(), BlueprintError> {
        if self.attach_bundle && mount.root() != NodeId::default() {
            self.controls_for_mut(mount).attach_controls(
                tree,
                store,
                mount,
                mount.control_candidates(),
            );
            mount.checkpoint_controls();
        }
        let replacements = self
            .replacement_pools
            .iter()
            .position(|(instance, _)| *instance == mount.root_instance())
            .map(|index| self.replacement_pools.swap_remove(index).1);
        let controls = self.controls_for_mut(mount);
        let instance = mount.root_instance();
        controls.clear_pending_value_outputs(instance);
        controls.settle_published_edits(tree, store, mount, settlements);
        let mut delta = controls.take_mount_delta(instance);
        let retry = mount.stage_attached_delta_into(store, &mut delta);
        controls.sync_closing_controls(tree, store, mount, presence);
        controls.reconcile_source(tree, store, mount, &delta);
        controls.sync_layer_accessibility_preferences(tree, Some(store));
        if let Some(replacements) = replacements
            && let Err(error) =
                controls.publish_tree_view_pool_mounts(tree, store, mount, replacements)
        {
            let _ = retry.set(delta);
            return Err(error);
        }
        controls.retire_stale_edits(tree);
        controls.settle_logical_focus(tree);
        controls.sync_tabs_mount(mount, store, true);
        if mount.commit_resumed_bindings(tree, store) {
            let resumed_presence = mount.take_presence_changes();
            controls.sync_closing_controls(tree, store, mount, &resumed_presence);
            let resumed = mount.take_delta(store);
            controls.reconcile_source(tree, store, mount, &resumed);
            for (changed, resumed) in [
                (&mut delta.spawned, resumed.spawned),
                (&mut delta.props_changed, resumed.props_changed),
                (&mut delta.removed, resumed.removed),
                (&mut delta.sessions_reset, resumed.sessions_reset),
                (&mut delta.parts_changed, resumed.parts_changed),
                (&mut delta.reordered, resumed.reordered),
                (&mut delta.dirty_parents, resumed.dirty_parents),
            ] {
                changed.extend(resumed);
                changed.sort_unstable();
                changed.dedup();
            }
            delta
                .props_changed
                .retain(|node| !delta.spawned.contains(node) && !delta.removed.contains(node));
        }
        controls.flush_tree_view_selectors(tree, store, mount);
        // An idle mount must not hold the shared unowned buffer while its
        // changing peers are settling. Retain only its transaction handle.
        if delta == MountDelta::default() {
            controls.recycle_mount_delta(instance, std::mem::take(&mut delta));
        }
        self.deltas.push((instance, delta, retry));
        Ok(())
    }
}

#[cfg(test)]
mod text_publication_tests {
    use super::*;
    use fret_core::{ChangeSource, InputEvent, KeyCode, KeyStroke, TextValueOrigin};
    use fret_data::{MountId, parse_blueprint, patch::MountOptions};

    #[test]
    fn display_candidates_skip_value_spec_scans() {
        let (mut tree, mut store, mut base) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let source = |child: &str| {
            parse_blueprint(&format!(
                r#"@fret(1)
export component Main() {{ col {{ row {{ frame {{ stack {{ text("value") }} }} }}
    {child}
}} }}"#
            ))
            .unwrap()
        };
        let mut mount = base
            .mount(
                &mut tree,
                &mut store,
                source(""),
                "Main",
                MountOptions::default(),
            )
            .unwrap();
        CANDIDATE_SCANS.set(0);
        base.reload(&mut tree, &mut store, &mut mount, source("frame()"))
            .unwrap();
        assert_eq!(CANDIDATE_SCANS.get(), 0);
        base.reload(
            &mut tree,
            &mut store,
            &mut mount,
            source("toggle &switch { row @wire(headless::Toggle::Trigger) }"),
        )
        .unwrap();
        assert!(CANDIDATE_SCANS.get() > 0);
        assert!(base.control(mount.named_node("switch").unwrap()).is_some());
    }

    #[test]
    fn rejected_add_then_delete_retires_observed_controllers_and_parts() {
        let (mut tree, mut store, mut base) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let shown = store.path("shown");
        assert!(store.set(shown, false.into()));
        let mut mount = base
            .mount(
                &mut tree,
                &mut store,
                parse_blueprint(
                    r#"@fret(1)
extern readonly shown: Bool
export component Main() { col { if shown {
    base_button &button
    toggle &owner { row &trigger @wire(headless::Toggle::Trigger) as part trigger }
} } }
"#,
                )
                .unwrap(),
                "Main",
                MountOptions::default(),
            )
            .unwrap();
        assert!(store.set(shown, true.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        let [button, owner, trigger] =
            ["button", "owner", "trigger"].map(|name| mount.named_node(name).unwrap());
        let mut publication = BasePublication::new(&mut base);
        publication
            .replacement_pools
            .push((mount.root_instance(), Default::default()));
        super::super::tree_view::pool_reload::FAIL_POOL_PUBLISH.set(true);
        assert!(
            publication
                .try_commit(&mut tree, &mut store, &mut mount, &[], &[])
                .is_err()
        );
        drop(publication);
        let ids = [button, owner].map(|node| base.control(node).unwrap());
        assert_eq!(base.part_owner(trigger).unwrap().control, ids[1]);
        assert!(store.set(shown, false.into()));
        base.flush_with_mount_deltas(&mut tree, &mut store, &mut mount, |_, _, _, delta| {
            panic!("undelivered addition and removal must cancel: {delta:?}")
        })
        .unwrap();
        for (node, id) in [button, owner].into_iter().zip(ids) {
            assert!(base.control(node).is_none());
            assert!(base.state(id).is_none());
        }
        assert!(base.part_owner(trigger).is_none());
    }

    #[test]
    fn successful_admission_consumes_binary_peer_changes_without_kit_delivery() {
        use fret_data::runtime::{BundleMountOptions, FretBundle};
        struct Admission(Vec<InstanceId>);
        impl MountAdmission for Admission {
            fn prepare(
                &mut self,
                _: &UiTree,
                _: &mut DataStore,
                _: &MountedBundle,
                _: &ResidentMountCandidate<'_>,
            ) -> Result<(), BlueprintError> {
                Ok(())
            }
            fn commit(
                &mut self,
                _: &mut UiTree,
                _: &DataStore,
                mount: &MountedBundle,
                _: &MountDelta,
            ) {
                self.0.push(mount.root_instance());
            }
        }
        let (mut tree, mut store, mut base) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let shown = store.path("shown");
        assert!(store.set(shown, false.into()));
        let source = || {
            parse_blueprint("@fret(1)\nexport component Main() { col { text(\"source\") } }")
                .unwrap()
        };
        let mut mount = base
            .mount(
                &mut tree,
                &mut store,
                source(),
                "Main",
                MountOptions::default(),
            )
            .unwrap();
        let bundle = FretBundle::compile_single_module(r#"@fret(1)
extern readonly shown: Bool
export component Peer() { col { base_button &fixed(disabled: shown); if shown { base_button &added } } }
"#).unwrap();
        let mut peer = bundle
            .mount(
                "Peer",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_tags(crate::CONTROL_TAGS)
                    .with_extern_paths(&[shown])
                    .with(|o| o.capture_properties = true),
            )
            .unwrap();
        base.attach_bundle(&mut tree, &mut store, &peer).unwrap();
        peer.take_delta(&mut store);
        assert!(store.set(shown, true.into()));
        let mut admission = Admission(Vec::new());
        base.reload_with_mount_admission(
            &mut tree,
            &mut store,
            &mut mount,
            source(),
            [&mut peer],
            &mut admission,
        )
        .unwrap();
        assert_eq!(admission.0, [mount.root_instance()]);
        assert!(base.control(peer.named_node("added").unwrap()).is_some());
        assert_eq!(peer.take_delta(&mut store), MountDelta::default());
        base.flush_with_mount_deltas(&mut tree, &mut store, &mut peer, |_, _, _, delta| {
            panic!("binary peer replayed {delta:?}")
        })
        .unwrap();
    }

    #[test]
    fn idle_peer_returns_the_shared_delta_buffer_before_the_next_drain() {
        let (mut tree, mut store, mut base) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let changed = store.path("changed");
        assert!(store.set(changed, false.into()));
        let mut idle = base
            .mount(
                &mut tree,
                &mut store,
                parse_blueprint("@fret(1)\nexport component Idle() { row }").unwrap(),
                "Idle",
                MountOptions::default(),
            )
            .unwrap();
        let mut active = base
            .mount(
                &mut tree,
                &mut store,
                parse_blueprint(
                    r#"@fret(1)
extern readonly changed: Bool
export component Active() { row &target(disabled: changed) }
"#,
                )
                .unwrap(),
                "Active",
                MountOptions::default(),
            )
            .unwrap();
        let target = active.named_node("target").unwrap();
        let mut tick = |flag: bool| {
            assert!(store.set(changed, flag.into()));
            let mut publication = BasePublication::new(&mut base);
            store
                .publish_mounts_with(
                    &mut tree,
                    [&mut idle, &mut active],
                    None,
                    false,
                    &mut publication,
                )
                .unwrap();
            let mut deliveries = 0;
            publication.finish_flush(
                &mut tree,
                &mut store,
                [&idle, &active].into_iter(),
                true,
                |_, _, _, delta| {
                    assert_eq!(delta.props_changed, [target]);
                    deliveries += 1;
                },
            );
            assert_eq!(deliveries, 1);
        };
        for flag in [true, false, true, false] {
            tick(flag);
        }
        let stats = allocation_counter::measure(|| {
            for flag in [true, false].into_iter().cycle().take(32) {
                tick(flag);
            }
        });
        assert_eq!(stats.bytes_total, 0, "{stats:?}");
    }

    #[test]
    fn rejected_publication_returns_the_first_controller_delta_for_retry() {
        use fret_data::runtime::{BundleMountOptions, FretBundle};
        let bundle = FretBundle::compile_single_module(r#"@fret(1)
extern readonly shown: Bool
export component Main() { col { if shown { base_button &temporary }; base_button &persistent(disabled: shown) } }
"#).unwrap();
        let (mut tree, mut store, mut controls) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let shown = store.path("shown");
        assert!(store.set(shown, true.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_tags(crate::CONTROL_TAGS)
                    .with_extern_paths(&[shown])
                    .with(|o| o.capture_properties = true),
            )
            .unwrap();
        controls
            .attach_bundle(&mut tree, &mut store, &mount)
            .unwrap();
        let temporary = mount.named_node("temporary").unwrap();
        let persistent = mount.named_node("persistent").unwrap();
        assert!(store.set(shown, false.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        let mut publication = BasePublication::new(&mut controls);
        publication
            .replacement_pools
            .push((mount.root_instance(), Default::default()));
        super::super::tree_view::pool_reload::FAIL_POOL_PUBLISH.set(true);
        assert!(
            publication
                .try_commit(&mut tree, &mut store, &mut mount, &[], &[])
                .is_err()
        );
        drop(publication);
        let mut retry = BasePublication::new(&mut controls);
        retry
            .try_commit(&mut tree, &mut store, &mut mount, &[], &[])
            .unwrap();
        let delta = retry.take_delta(&mount).unwrap();
        assert!(delta.spawned.is_empty());
        assert!(delta.removed.contains(&temporary));
        assert!(delta.props_changed.contains(&persistent));
        assert_eq!(mount.take_delta(&mut store), MountDelta::default());
    }

    #[test]
    fn resumed_layer_closes_during_the_controller_commit() {
        use fret_data::patch::SubtreeBindings;
        let (mut tree, mut store, mut controls) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let open = store.path("opened");
        assert!(store.set(open, true.into()));
        let mut mount = controls
            .mount(
                &mut tree,
                &mut store,
                parse_blueprint(
                    r#"@fret(1)
extern readonly opened: Bool
export component Main() {
    col &section {
        popover &popup(open: opened) {
            button(w: 60px, h: 30px) @wire(headless::Popover::Trigger) as export part trigger
            row &panel(w: 120px, h: 40px) @wire(headless::Popover::Content) as export part content
        }
    }
}"#,
                )
                .unwrap(),
                "Main",
                MountOptions::default(),
            )
            .unwrap();
        let panel = mount.named_node("panel").unwrap();
        let section = mount.named_node("section").unwrap();
        tree.layout(fret_core::layout::LayoutPass::new(
            fret_core::layout::ViewportMetrics::new([320.0, 240.0]),
        ));
        controls.sync_overlay_layout(&mut tree, mount.root());
        assert!(tree.layers().contains(panel));
        assert!(mount.set_subtree_bindings(&mut store, section, SubtreeBindings::Suspend));
        assert!(store.set(open, false.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(tree.layers().contains(panel));
        assert!(mount.take_presence_changes().is_empty());
        assert!(mount.set_subtree_bindings(&mut store, section, SubtreeBindings::FollowVisibility));
        BasePublication::new(&mut controls)
            .try_commit(&mut tree, &mut store, &mut mount, &[], &[])
            .unwrap();
        assert!(!tree.layers().contains(panel));
        assert!(mount.take_presence_changes().is_empty());
    }

    struct FailingPublication<'a> {
        base: BasePublication<'a>,
        commits: usize,
        fail_pool: bool,
        editor: NodeId,
    }

    impl MountPublication for FailingPublication<'_> {
        fn try_commit(
            &mut self,
            tree: &mut UiTree,
            store: &mut DataStore,
            mount: &mut MountedBundle,
            presence: &[NodeId],
            receipts: &[EditSettlement],
        ) -> Result<(), BlueprintError> {
            self.commits += 1;
            if self.commits == 2 {
                return Err(BlueprintError::new(Default::default(), "second mount"));
            }
            let path = tree.text_value_binding(self.editor).unwrap().path();
            assert!(!receipts.is_empty());
            tree.apply_bound_editor_text(self.editor, "external", TextValueOrigin::new(path, 99));
            if self.fail_pool {
                self.base
                    .replacement_pools
                    .push((mount.root_instance(), Default::default()));
                super::super::tree_view::pool_reload::FAIL_POOL_PUBLISH.set(true);
            }
            self.base.try_commit(tree, store, mount, presence, receipts)
        }
    }

    #[test]
    fn failed_second_mount_or_pool_publish_keeps_native_editor_and_undo() {
        for fail_pool in [false, true] {
            let mut tree = UiTree::new();
            let mut store = DataStore::new();
            let mut controls = BaseRuntime::default();
            let mut mount = |name: &str| {
                controls
                    .mount(
                        &mut tree,
                        &mut store,
                        parse_blueprint(
                            r#"@fret(1)
export component Main(inout caption: String = state("seed")) {
    text_input &editor(value <=>? caption using .change)
}"#,
                        )
                        .unwrap(),
                        "Main",
                        MountOptions::default()
                            .with(|options| options.namespace = Some(MountId(name.into()))),
                    )
                    .unwrap()
            };
            let mut first = mount("one");
            let mut second = mount("two");
            let root = first.root();
            let editor = tree.children(root)[0];
            assert!(tree.set_focus_in(root, editor));
            assert!(tree.set_text_selection_utf16(editor, [4, 4]));
            assert!(tree.paste_text(root, "!", ChangeSource::Keyboard));
            let revision = tree.accepted_text_revision(editor);
            let doc = tree.text_edit(editor).unwrap().doc_revision();
            let proposals = tree.pending_text_edits(editor).collect::<Vec<_>>();
            assert_eq!(proposals.len(), 1);
            let mut controller = FailingPublication {
                base: BasePublication::new(&mut controls),
                commits: 0,
                fail_pool,
                editor,
            };
            let error = store
                .publish_mounts_with(
                    &mut tree,
                    [&mut first, &mut second],
                    None,
                    true,
                    &mut controller,
                )
                .unwrap_err();
            assert!(
                error.to_string().contains(if fail_pool {
                    "tree pool"
                } else {
                    "second mount"
                }),
                "{error}"
            );
            assert_eq!(controller.commits, if fail_pool { 1 } else { 2 });
            assert_eq!(tree.text_edit(editor).unwrap().draft(), "seed!");
            assert_eq!(tree.text_edit(editor).unwrap().doc_revision(), doc);
            assert_eq!(tree.accepted_text_revision(editor), revision);
            assert_eq!(
                tree.pending_text_edits(editor).collect::<Vec<_>>(),
                proposals
            );
            assert!(tree.last_text_settlement(editor).is_none());
            let stroke = KeyStroke::logical(
                KeyCode::Character("z".into()),
                tree.shortcut_platform().primary_modifiers(),
            );
            assert!(
                tree.dispatch(
                    root,
                    InputEvent::KeyDown {
                        stroke,
                        repeat: false
                    },
                    Default::default()
                )
                .consumed
            );
            assert_eq!(tree.text_edit(editor).unwrap().draft(), "seed");
        }
    }
}
