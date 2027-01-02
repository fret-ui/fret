use std::{
    collections::{BTreeMap, BTreeSet},
    iter::successors,
    panic::{AssertUnwindSafe, catch_unwind},
    time::Duration,
};

use fret_core::{
    NodeId, UiTree,
    behaviors::LayerKind,
    layout::{ContainerTopology, Display},
    observe::{SnapshotNode, UiSnapshot},
    semantics::{SemanticsFlags, SemanticsRole},
};
use fret_data::store::EvaluationFaultCounts;
use fret_render::{Color, Rect};
use fret_tooling::oracle::{
    Measurements, OracleVerdict, TextContrastInput, TextContrastPaint, inspect_text_contrast,
};

use crate::{FretTester, TestError};

use super::super::{
    flush_clip::ZeroFlushClipOracle,
    helpers::{
        ancestor_placement_hidden, effective_node_opacity, effective_visible_rect,
        enclosing_layer_root, node_label, normalized_schedule, panic_message, point_hits_node,
        resolve_overlay_panel, settle_respecting_continuous,
    },
    single_focus::SingleFocusOracle,
    spurious_scroll::ZeroSpuriousScrollOracle,
    temporal::{OpacitySample, capture_overlay_opacity_sample},
};
use super::{
    InteractiveStorySweep, OverlayInstance, ScrollClipInstanceKey, ScrollClipReportKey,
    SweepDefect, SweepDefectKind, SweepState, TextContrastViolation, active_overlay_instances,
    controls::is_overlap_control_role, run_checked_action,
};

struct AuditStepMeta<'a> {
    step_index: usize,
    step_description: &'a str,
    trigger_identity: &'a str,
}

impl InteractiveStorySweep {
    /// Checks for overlays opened/replaced immediately at `t = 0ms` and also probes one `16ms`
    /// tick to catch delayed mounts. Returns `None` if an unrecoverable panic or pump error aborts.
    pub(super) fn detect_and_audit_overlays_after_action(
        &self,
        ui: &mut FretTester,
        step_index: usize,
        step_desc: &str,
        trigger_id: &str,
        state: &mut SweepState,
    ) -> Option<Vec<OverlayInstance>> {
        let mut all_opened = Vec::new();
        let immediate_after = active_overlay_instances(ui);
        let immediate_new: Vec<OverlayInstance> = immediate_after
            .difference(&state.active_overlays)
            .copied()
            .collect();

        if !immediate_new.is_empty() {
            all_opened.extend(immediate_new.iter().copied());
            if !self.audit_new_overlays(ui, step_index, step_desc, trigger_id, immediate_new, state)
            {
                return None;
            }
            return Some(all_opened);
        }

        // Update active set in case an existing overlay closed at t=0ms.
        state.active_overlays = immediate_after;

        // Probe one 16ms frame to catch delayed overlay mounts (e.g., async/deferred open).
        run_checked_action(
            step_index,
            step_desc,
            trigger_id,
            &mut state.defects,
            || ui.pump(Duration::from_millis(16)),
        )?;
        let delayed_after = active_overlay_instances(ui);
        let delayed_new: Vec<OverlayInstance> = delayed_after
            .difference(&state.active_overlays)
            .copied()
            .collect();
        if !delayed_new.is_empty() {
            all_opened.extend(delayed_new.iter().copied());
            if !self.audit_new_overlays(ui, step_index, step_desc, trigger_id, delayed_new, state) {
                return None;
            }
        } else {
            state.active_overlays = delayed_after;
        }
        Some(all_opened)
    }

    /// Samples every newly opened/replaced overlay across `[0, 16, 40, 120, settled]`, tracking
    /// mid-schedule secondary mounts, premature vanishes, and settle convergence failures.
    pub(super) fn audit_new_overlays(
        &self,
        ui: &mut FretTester,
        step_index: usize,
        step_desc: &str,
        trigger_id: &str,
        initial_new: Vec<OverlayInstance>,
        state: &mut SweepState,
    ) -> bool {
        let schedule = normalized_schedule(&self.config.temporal_samples_ms);
        let overlay_desc = format!("{step_desc} -> overlay");
        let mut pending_batches: Vec<Vec<OverlayInstance>> = vec![initial_new];

        while let Some(batch) = pending_batches.pop() {
            let mut tracked: Vec<(OverlayInstance, NodeId, Option<String>, Option<String>)> = batch
                .iter()
                .map(|&inst| {
                    let panel = resolve_overlay_panel(ui, inst.layer_root);
                    let key = ui
                        .tree
                        .key(panel)
                        .or_else(|| ui.tree.key(inst.layer_root))
                        .map(str::to_owned);
                    let label = node_label(&ui.tree, panel)
                        .or_else(|| node_label(&ui.tree, inst.layer_root));
                    state.active_overlays.insert(inst);
                    (inst, panel, key, label)
                })
                .collect();
            let mut per_overlay: BTreeMap<OverlayInstance, Vec<OpacitySample>> = BTreeMap::new();
            let mut vanished: BTreeSet<OverlayInstance> = BTreeSet::new();
            let mut prev_ms = 0u64;

            for &target_ms in &schedule {
                if target_ms > 0 {
                    let delta = target_ms.saturating_sub(prev_ms);
                    prev_ms = target_ms;
                    if run_checked_action(
                        step_index,
                        &overlay_desc,
                        trigger_id,
                        &mut state.defects,
                        || ui.pump(Duration::from_millis(delta)),
                    )
                    .is_none()
                    {
                        return false;
                    }
                }
                let current_active = active_overlay_instances(ui);
                let secondary_new: Vec<OverlayInstance> = current_active
                    .difference(&state.active_overlays)
                    .copied()
                    .collect();
                if !secondary_new.is_empty() {
                    for &sec in &secondary_new {
                        state.active_overlays.insert(sec);
                    }
                    pending_batches.push(secondary_new);
                }

                for (inst, panel, key, label) in &mut tracked {
                    if vanished.contains(inst) {
                        continue;
                    }
                    if !current_active.contains(inst) {
                        vanished.insert(*inst);
                        state.defects.push(SweepDefect {
                            step_index,
                            step_description: overlay_desc.clone(),
                            trigger_identity: trigger_id.to_owned(),
                            kind: SweepDefectKind::OverlayLifecycleViolation {
                                overlay: *panel,
                                layer_root: inst.layer_root,
                                key: key.clone(),
                                label: label.clone(),
                                phase: format!("t={target_ms}ms"),
                                reason: "overlay vanished or was replaced prematurely before completing enter schedule".into(),
                            },
                        });
                        continue;
                    }
                    let resolved = resolve_overlay_panel(ui, inst.layer_root);
                    *panel = resolved;
                    per_overlay
                        .entry(*inst)
                        .or_default()
                        .push(capture_overlay_opacity_sample(
                            ui,
                            inst.layer_root,
                            resolved,
                            target_ms,
                            false,
                        ));
                }
            }

            // Settle without swallowing errors or forging a fake settled sample.
            let settle_result = catch_unwind(AssertUnwindSafe(|| {
                settle_respecting_continuous(
                    ui,
                    self.config.max_settle_frames,
                    &self.config.allowed_continuous_wakes,
                )
            }));
            let settled_frame = match settle_result {
                Ok(Ok(frame)) => Some(frame),
                Ok(Err(TestError::Unsettled(frames))) => {
                    state.defects.push(SweepDefect {
                        step_index,
                        step_description: overlay_desc.clone(),
                        trigger_identity: trigger_id.to_owned(),
                        kind: SweepDefectKind::SettleFailure {
                            message: format!("overlay did not settle within {frames} frames"),
                        },
                    });
                    for (inst, panel, key, label) in &tracked {
                        if !vanished.contains(inst) {
                            state.defects.push(SweepDefect {
                                step_index,
                                step_description: overlay_desc.clone(),
                                trigger_identity: trigger_id.to_owned(),
                                kind: SweepDefectKind::OverlayLifecycleViolation {
                                    overlay: *panel,
                                    layer_root: inst.layer_root,
                                    key: key.clone(),
                                    label: label.clone(),
                                    phase: "settle".into(),
                                    reason: format!(
                                        "overlay failed to converge within {frames} frames"
                                    ),
                                },
                            });
                        }
                    }
                    None
                }
                Ok(Err(err)) => {
                    state.defects.push(SweepDefect {
                        step_index,
                        step_description: overlay_desc.clone(),
                        trigger_identity: trigger_id.to_owned(),
                        kind: SweepDefectKind::PumpError {
                            message: err.to_string(),
                        },
                    });
                    return false;
                }
                Err(payload) => {
                    state.defects.push(SweepDefect {
                        step_index,
                        step_description: overlay_desc.clone(),
                        trigger_identity: trigger_id.to_owned(),
                        kind: SweepDefectKind::ControllerPanic {
                            message: panic_message(payload),
                        },
                    });
                    return false;
                }
            };

            let current_active = active_overlay_instances(ui);
            let secondary_after_settle: Vec<OverlayInstance> = current_active
                .difference(&state.active_overlays)
                .copied()
                .collect();
            if !secondary_after_settle.is_empty() {
                for &sec in &secondary_after_settle {
                    state.active_overlays.insert(sec);
                }
                pending_batches.push(secondary_after_settle);
            }

            for (inst, panel, key, label) in tracked {
                if let Some(frame) = settled_frame
                    && !vanished.contains(&inst)
                {
                    if !current_active.contains(&inst) {
                        state.defects.push(SweepDefect {
                            step_index,
                            step_description: overlay_desc.clone(),
                            trigger_identity: trigger_id.to_owned(),
                            kind: SweepDefectKind::OverlayLifecycleViolation {
                                overlay: panel,
                                layer_root: inst.layer_root,
                                key: key.clone(),
                                label: label.clone(),
                                phase: "settled".into(),
                                reason:
                                    "overlay vanished during settle before reaching steady state"
                                        .into(),
                            },
                        });
                    } else {
                        let resolved = resolve_overlay_panel(ui, inst.layer_root);
                        let settled_ms =
                            u64::try_from(frame.elapsed.as_millis()).unwrap_or(u64::MAX);
                        per_overlay
                            .entry(inst)
                            .or_default()
                            .push(capture_overlay_opacity_sample(
                                ui,
                                inst.layer_root,
                                resolved,
                                settled_ms,
                                true,
                            ));
                    }
                }

                if let Some(samples) = per_overlay.remove(&inst) {
                    state.overlays_sampled += 1;
                    let min_opacity = samples
                        .iter()
                        .map(OpacitySample::effective_opacity)
                        .fold(1.0_f32, f32::min);
                    let has_translucent = samples.iter().any(|sample| {
                        !sample.is_painted()
                            || sample.effective_opacity() < self.config.min_overlay_opacity
                    });
                    if has_translucent {
                        state.defects.push(SweepDefect {
                            step_index,
                            step_description: overlay_desc.clone(),
                            trigger_identity: trigger_id.to_owned(),
                            kind: SweepDefectKind::TranslucentOverlayEnter {
                                overlay: panel,
                                layer_root: inst.layer_root,
                                key: key.or_else(|| {
                                    ui.tree
                                        .key(panel)
                                        .or_else(|| ui.tree.key(inst.layer_root))
                                        .map(str::to_owned)
                                }),
                                label: label.or_else(|| {
                                    node_label(&ui.tree, panel)
                                        .or_else(|| node_label(&ui.tree, inst.layer_root))
                                }),
                                min_opacity,
                                samples,
                            },
                        });
                    }
                }
            }
            state.active_overlays = current_active.clone();

            // Audit fractional-DPI scroll/clip invariants on EVERY newly opened overlay batch
            // (including nested overlays opened from inside another overlay, Tab-triggered
            // overlays, and mid-schedule secondary mounts), deduplicated per overlay instance.
            let fresh_live: Vec<OverlayInstance> = batch
                .iter()
                .copied()
                .filter(|inst| {
                    current_active.contains(inst)
                        && !state.audited_multiscale_overlays.contains(inst)
                })
                .collect();
            if !fresh_live.is_empty() {
                for inst in fresh_live {
                    state.audited_multiscale_overlays.insert(inst);
                }
                self.audit_scroll_and_clip_oracles(
                    ui,
                    step_index,
                    &overlay_desc,
                    trigger_id,
                    true,
                    state,
                );
            }
        }
        true
    }

    pub(super) fn audit_step_state(
        &self,
        ui: &mut FretTester,
        step_index: usize,
        step_description: &str,
        trigger_identity: &str,
        state: &mut SweepState,
    ) {
        let focus_oracle = SingleFocusOracle::new();
        let current_faults = ui.store.evaluation_faults();
        if current_faults != state.prev_faults {
            let delta = EvaluationFaultCounts::default().with(|options| {
                options.zero_divisor = current_faults
                    .zero_divisor
                    .saturating_sub(state.prev_faults.zero_divisor);
                options.integer_overflow = current_faults
                    .integer_overflow
                    .saturating_sub(state.prev_faults.integer_overflow);
                options.non_finite = current_faults
                    .non_finite
                    .saturating_sub(state.prev_faults.non_finite);
                options.inverted_clamp = current_faults
                    .inverted_clamp
                    .saturating_sub(state.prev_faults.inverted_clamp);
                options.animation_delay_out_of_range = current_faults
                    .animation_delay_out_of_range
                    .saturating_sub(state.prev_faults.animation_delay_out_of_range);
            });
            state.prev_faults = current_faults;
            state.defects.push(SweepDefect {
                step_index,
                step_description: step_description.to_owned(),
                trigger_identity: trigger_identity.to_owned(),
                kind: SweepDefectKind::EvaluationFault { counts: delta },
            });
        }

        let snapshot = ui.snapshot();
        let focus_report =
            focus_oracle.inspect_snapshot_with_high_contrast(ui, &snapshot, state.high_contrast);
        if !focus_report.is_clean() {
            state.defects.push(SweepDefect {
                step_index,
                step_description: step_description.to_owned(),
                trigger_identity: trigger_identity.to_owned(),
                kind: SweepDefectKind::DualFocus {
                    report: focus_report,
                },
            });
        }

        let overlaps = detect_control_overlaps(
            ui,
            &snapshot,
            self.config.overlap_tolerance_px,
            self.config.min_overlap_area_px2,
            self.config.min_overlap_ratio,
        );
        let mut active_pairs = BTreeSet::new();
        for overlap in overlaps {
            if let SweepDefectKind::SiblingControlOverlap {
                ref first_key,
                ref first_label,
                first_role,
                ref second_key,
                ref second_label,
                second_role,
                ..
            } = overlap
            {
                let mut pair = [
                    overlap_identity(first_key.as_deref(), first_label.as_deref(), first_role),
                    overlap_identity(second_key.as_deref(), second_label.as_deref(), second_role),
                ];
                pair.sort();
                active_pairs.insert(pair.clone());
                if !state.reported_overlap_pairs.insert(pair) {
                    continue;
                }
            }
            state.defects.push(SweepDefect {
                step_index,
                step_description: step_description.to_owned(),
                trigger_identity: trigger_identity.to_owned(),
                kind: overlap,
            });
        }
        state
            .reported_overlap_pairs
            .retain(|pair| active_pairs.contains(pair));

        if self.config.check_text_contrast {
            let fingerprint = ui.draw_list().fingerprint();
            if state.last_contrast_fingerprint != Some(fingerprint) {
                state.last_contrast_fingerprint = Some(fingerprint);
                let contrast_violations = inspect_surface_text_contrast(ui, state.high_contrast);
                for violation in contrast_violations {
                    let ratio_bits = violation.ratio().map(f32::to_bits);
                    let sig = (violation.text().to_owned(), ratio_bits);
                    if state.reported_contrast_nodes.get(&violation.node()) == Some(&sig) {
                        continue;
                    }
                    state.reported_contrast_nodes.insert(violation.node(), sig);
                    state.defects.push(SweepDefect {
                        step_index,
                        step_description: step_description.to_owned(),
                        trigger_identity: trigger_identity.to_owned(),
                        kind: SweepDefectKind::LowTextContrast { violation },
                    });
                }
            }
        }

        self.audit_scroll_and_clip_oracles(
            ui,
            step_index,
            step_description,
            trigger_identity,
            false,
            state,
        );
    }

    pub(super) fn audit_scroll_and_clip_oracles(
        &self,
        ui: &mut FretTester,
        step_index: usize,
        step_description: &str,
        trigger_identity: &str,
        multi_scale: bool,
        state: &mut SweepState,
    ) {
        let meta = AuditStepMeta {
            step_index,
            step_description,
            trigger_identity,
        };
        if self.config.check_spurious_scroll {
            let oracle =
                ZeroSpuriousScrollOracle::new().with_scales(self.config.scroll_clip_scales.clone());
            let result = if multi_scale {
                oracle.inspect(ui)
            } else {
                oracle.inspect_current_scale(ui)
            }
            .map(|report| report.violations);
            record_scroll_or_clip_result(
                &meta,
                multi_scale,
                result,
                &mut state.active_spurious_scroll,
                &mut state.reported_spurious_scroll,
                &mut state.defects,
                |violation| {
                    (
                        violation.overlay_context().to_owned(),
                        violation.container_path().to_owned(),
                        violation.scroll_path().to_owned(),
                        violation.axis().index() as u8,
                        violation.scale_factor().to_bits(),
                    )
                },
                |violation| SweepDefectKind::SpuriousScroll { violation },
            );
        }

        if self.config.check_flush_clip {
            let oracle =
                ZeroFlushClipOracle::new().with_scales(self.config.scroll_clip_scales.clone());
            let result = if multi_scale {
                oracle.inspect(ui)
            } else {
                Ok(oracle.inspect_current_scale(ui))
            }
            .map(|report| report.violations);
            record_scroll_or_clip_result(
                &meta,
                multi_scale,
                result,
                &mut state.active_flush_clip,
                &mut state.reported_flush_clip,
                &mut state.defects,
                |violation| {
                    (
                        violation.overlay_context().to_owned(),
                        violation.scroll_path().to_owned(),
                        violation.child_path().to_owned(),
                        violation.axis().index() as u8,
                        violation.scale_factor().to_bits(),
                    )
                },
                |violation| SweepDefectKind::FlushClip { violation },
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record_scroll_or_clip_result<V>(
    meta: &AuditStepMeta<'_>,
    multi_scale: bool,
    result: Result<Vec<V>, String>,
    active_set: &mut BTreeSet<ScrollClipInstanceKey>,
    reported_set: &mut BTreeSet<ScrollClipReportKey>,
    defects: &mut Vec<SweepDefect>,
    mut instance_key_of: impl FnMut(&V) -> ScrollClipInstanceKey,
    mut into_kind: impl FnMut(V) -> SweepDefectKind,
) {
    match result {
        Ok(violations) => {
            let mut current_active = BTreeSet::new();
            for violation in violations {
                let instance_key = instance_key_of(&violation);
                current_active.insert(instance_key.clone());
                // Suppress re-emitting an unchanged lingering defect on subsequent
                // unrelated steps, while recording fresh triggers/re-occurrences and
                // keeping distinct same-keyed widgets separate via full structural paths.
                if active_set.contains(&instance_key) {
                    continue;
                }
                let sig = (
                    meta.trigger_identity.to_owned(),
                    instance_key.0,
                    instance_key.1,
                    instance_key.2,
                    instance_key.3,
                    instance_key.4,
                );
                if !reported_set.insert(sig) {
                    continue;
                }
                defects.push(SweepDefect {
                    step_index: meta.step_index,
                    step_description: meta.step_description.to_owned(),
                    trigger_identity: meta.trigger_identity.to_owned(),
                    kind: into_kind(violation),
                });
            }
            if !multi_scale {
                *active_set = current_active;
            } else {
                active_set.extend(current_active);
            }
        }
        Err(message) => {
            defects.push(SweepDefect {
                step_index: meta.step_index,
                step_description: meta.step_description.to_owned(),
                trigger_identity: meta.trigger_identity.to_owned(),
                kind: SweepDefectKind::PumpError { message },
            });
        }
    }
}

fn detect_control_overlaps(
    ui: &FretTester,
    snapshot: &UiSnapshot,
    tolerance_px: f32,
    min_area_px2: f32,
    min_ratio: f32,
) -> Vec<SweepDefectKind> {
    let viewport = ui.viewport().size();

    // Group all visible interactive controls by their enclosing layer root so in-flow, Stack,
    // Absolute, and Sticky controls in the same layer are checked against clipped visible rects.
    let mut by_layer: BTreeMap<Option<NodeId>, Vec<(&SnapshotNode, Rect)>> = BTreeMap::new();
    for node in snapshot.nodes() {
        let sem = node.semantics();
        if !is_overlap_control_role(sem.role) {
            continue;
        }
        if sem.flags.intersects(
            SemanticsFlags::HIDDEN | SemanticsFlags::DEBUG_OVERLAY | SemanticsFlags::AGENT_HIDDEN,
        ) {
            continue;
        }
        if effective_node_opacity(&ui.tree, node.id()) <= 0.01 {
            continue;
        }
        let Some(parent) = ui.tree.parent(node.id()) else {
            continue;
        };
        if ui
            .tree
            .style(parent)
            .is_some_and(|s| matches!(s.display, Display::None))
        {
            continue;
        }
        let Some(visible) = effective_visible_rect(&ui.tree, node.id(), viewport) else {
            continue;
        };
        let layer = enclosing_layer_root(&ui.tree, node.id());
        by_layer.entry(layer).or_default().push((node, visible));
    }

    let mut issues = Vec::new();
    for (_, controls) in by_layer {
        if controls.len() < 2 {
            continue;
        }
        for i in 0..controls.len() {
            let (a, a_bounds) = controls[i];
            for &(b, b_bounds) in &controls[i + 1..] {
                let Some(overlap) = a_bounds.intersection(b_bounds) else {
                    continue;
                };
                if overlap.width <= tolerance_px || overlap.height <= tolerance_px {
                    continue;
                }
                let overlap_area = overlap.width * overlap.height;
                let a_area = a_bounds.width * a_bounds.height;
                let b_area = b_bounds.width * b_bounds.height;
                let smaller_area = a_area.min(b_area);
                if overlap_area < min_area_px2
                    || smaller_area <= 0.0
                    || (overlap_area / smaller_area) < min_ratio
                {
                    continue;
                }
                // Exempt genuine ancestor/descendant nested controls (e.g., action button inside row).
                if is_ancestor(&ui.tree, a.id(), b.id()) || is_ancestor(&ui.tree, b.id(), a.id()) {
                    continue;
                }
                // Exempt composite sub-parts belonging to the same single controller widget
                // (e.g., ComboBox input + trigger or dual-thumb RangeSlider thumbs), while still
                // catching overlapping peer items (Tabs, RadioButtons, Options) in a collection.
                if is_same_composite_widget(ui, a, b) {
                    continue;
                }
                // Exempt an intentional Stack full-surface backdrop overlaid by a small hittable
                // accessory button (<= 35% of backdrop area), while still catching peer collisions.
                if is_intentional_stack_accessory(ui, viewport, a.id(), a_bounds, b.id(), b_bounds)
                {
                    continue;
                }
                // Verify real occlusion / hit-test collision at the overlap center.
                let overlap_center = [
                    overlap.x + overlap.width * 0.5,
                    overlap.y + overlap.height * 0.5,
                ];
                let hit_conflict = point_hits_node(ui, overlap_center, a.id())
                    || point_hits_node(ui, overlap_center, b.id());
                if !hit_conflict {
                    continue;
                }

                issues.push(SweepDefectKind::SiblingControlOverlap {
                    first_key: a.key().map(str::to_owned),
                    first_label: a.semantics().label.as_deref().map(str::to_owned),
                    first_role: a.semantics().role,
                    first_bounds: a_bounds,
                    second_key: b.key().map(str::to_owned),
                    second_label: b.semantics().label.as_deref().map(str::to_owned),
                    second_role: b.semantics().role,
                    second_bounds: b_bounds,
                    overlap,
                });
            }
        }
    }
    issues
}

fn overlap_identity(key: Option<&str>, label: Option<&str>, role: SemanticsRole) -> String {
    if let Some(key) = key.filter(|k| !k.is_empty()) {
        key.to_owned()
    } else if let Some(label) = label.filter(|l| !l.is_empty()) {
        format!("{role:?}:{label:?}")
    } else {
        format!("{role:?}")
    }
}

fn is_ancestor(tree: &UiTree, ancestor: NodeId, descendant: NodeId) -> bool {
    successors(tree.parent(descendant), |&n| tree.parent(n)).any(|n| n == ancestor)
}

fn is_same_composite_widget(ui: &FretTester, a: &SnapshotNode, b: &SnapshotNode) -> bool {
    let (Some(oa), Some(ob)) = (ui.base.part_owner(a.id()), ui.base.part_owner(b.id())) else {
        return false;
    };
    if oa.control() != ob.control() {
        return false;
    }
    // Distinct parts of one composite control (e.g., input + clear/trigger button) OR two thumbs
    // of the same RangeSlider intentionally share a bounding box.
    oa.part() != ob.part()
        || (a.semantics().role == SemanticsRole::Slider
            && b.semantics().role == SemanticsRole::Slider)
}

fn lowest_common_ancestor_in_layer(tree: &UiTree, a: NodeId, b: NodeId) -> Option<NodeId> {
    let a_ancestors: BTreeSet<NodeId> = successors(tree.parent(a), |&n| {
        (!tree.layers().is_layer_root(n))
            .then(|| tree.parent(n))
            .flatten()
    })
    .collect();
    successors(tree.parent(b), |&n| {
        (!tree.layers().is_layer_root(n))
            .then(|| tree.parent(n))
            .flatten()
    })
    .find(|n| a_ancestors.contains(n))
}

fn is_intentional_stack_accessory(
    ui: &FretTester,
    viewport: [f32; 2],
    a: NodeId,
    a_bounds: Rect,
    b: NodeId,
    b_bounds: Rect,
) -> bool {
    let Some(lca) = lowest_common_ancestor_in_layer(&ui.tree, a, b) else {
        return false;
    };
    let is_stack = ui
        .tree
        .style(lca)
        .is_some_and(|s| s.topology == Some(ContainerTopology::Stack));
    if !is_stack {
        return false;
    }
    let Some(parent_bounds) =
        effective_visible_rect(&ui.tree, lca, viewport).or_else(|| ui.tree.visual_bounds(lca))
    else {
        return false;
    };
    let parent_area = parent_bounds.width * parent_bounds.height;
    if parent_area <= 0.0 {
        return false;
    }
    let a_area = a_bounds.width * a_bounds.height;
    let b_area = b_bounds.width * b_bounds.height;
    let (large_area, small_id, small_bounds, small_area) = if a_area >= b_area {
        (a_area, b, b_bounds, b_area)
    } else {
        (b_area, a, a_bounds, a_area)
    };
    if large_area < parent_area * 0.75 || small_area > large_area * 0.35 {
        return false;
    }
    let small_center = [
        small_bounds.x + small_bounds.width * 0.5,
        small_bounds.y + small_bounds.height * 0.5,
    ];
    point_hits_node(ui, small_center, small_id)
}

fn inspect_surface_text_contrast(
    ui: &mut FretTester,
    high_contrast: bool,
) -> Vec<TextContrastViolation> {
    let root = ui.root();
    let [w, h] = ui.viewport().size();
    let viewport_rect = Rect::new(0.0, 0.0, w, h);
    let scale = ui.scale_factor();
    let root_font_size = 16.0 * ui.environment().font_scale;
    let backdrop = ui
        .tree
        .style(root)
        .map(|style| style.background)
        .filter(|color| color.a >= 0.999)
        .unwrap_or(Color::WHITE);
    let modal_roots: Vec<NodeId> = ui
        .tree
        .surface_layers(root)
        .filter(|layer| layer.kind == LayerKind::Modal && ui.tree.is_painted(layer.root))
        .map(|layer| layer.root)
        .collect();

    let paint = {
        let (tree, text, draw) = ui.tree_text_and_draw_list();
        TextContrastPaint::capture(tree, root, text, draw, scale, viewport_rect, backdrop)
    };
    let empty_uris = BTreeMap::new();
    let mut violations = Vec::new();
    for id in ui.tree.node_ids() {
        if effective_node_opacity(&ui.tree, id) <= 0.01 || ancestor_placement_hidden(&ui.tree, id) {
            continue;
        }
        // Skip inert background text intentionally dimmed behind an active modal scrim.
        if !modal_roots.is_empty()
            && !successors(Some(id), |&n| ui.tree.parent(n)).any(|n| modal_roots.contains(&n))
        {
            continue;
        }
        let node_hc = high_contrast || ui.tree.theme_high_contrast(id);
        let Some(finding) = inspect_text_contrast(
            TextContrastInput::new(
                &ui.tree,
                id,
                &empty_uris,
                viewport_rect,
                &paint,
                root_font_size,
            )
            .with_high_contrast(node_hc),
        ) else {
            continue;
        };
        if finding.verdict() == OracleVerdict::Fail {
            let (ratio, min_ratio) = match finding.measurements() {
                Measurements::Contrast { ratio, min, .. } => (*ratio, *min),
                _ => (None, if node_hc { 7.0 } else { 4.5 }),
            };
            let text = ui
                .tree
                .text_content(id)
                .map(|t| t.as_str().to_owned())
                .unwrap_or_default();
            violations.push(TextContrastViolation {
                node: id,
                key: ui.tree.key(id).map(str::to_owned),
                text,
                ratio,
                min_ratio,
                bounds: finding.visual_bounds(),
            });
        }
    }
    violations
}
