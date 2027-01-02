mod audits;
mod controls;
mod types;

use std::{
    collections::{BTreeMap, BTreeSet},
    panic::{AssertUnwindSafe, catch_unwind},
    time::Duration,
};

use fret_core::{
    KeyCode, NodeId, SeatId, WakeDemand, behaviors::LayerKind, semantics::SemanticsRole,
};
use fret_data::store::EvaluationFaultCounts;

use crate::{FretTester, Output, TestError};

use super::helpers::{
    SplitMix64, ancestor_placement_hidden, collect_wake_reasons, describe_wake_sources,
    panic_message, settle_respecting_continuous,
};

use self::controls::{discover_interactive_controls, exercise_control, select_candidate, send_key};

pub use self::types::{
    StoryControlInventory, StorySweepConfig, StorySweepReport, SweepDefect, SweepDefectKind,
    TextContrastViolation,
};

/// Pillar 4 harness: deterministic, seeded interactive walker exercising buttons, tabs, toggles,
/// sliders/spinbuttons, splitters, scroll views, text inputs, and popovers/pickers (including
/// controls inside opened overlays) while asserting all UX craft invariants.
#[derive(Debug, Clone)]
pub struct InteractiveStorySweep {
    config: StorySweepConfig,
}

impl Default for InteractiveStorySweep {
    fn default() -> Self {
        Self::new(StorySweepConfig::default())
    }
}

impl InteractiveStorySweep {
    /// Builds an interaction sweep using the supplied limits and checks.
    pub fn new(config: StorySweepConfig) -> Self {
        Self { config }
    }

    /// Walks the mounted story without a host action hook.
    pub fn sweep(&self, ui: &mut FretTester) -> StorySweepReport {
        self.sweep_with_hook(ui, |_, _| {})
    }

    /// Walks the mounted story, invoking `on_output` after each interactive action so story
    /// fixtures can apply emitted host actions (e.g., opening dialogs or updating search matches).
    pub fn sweep_with_hook(
        &self,
        ui: &mut FretTester,
        mut on_output: impl FnMut(&mut FretTester, Output),
    ) -> StorySweepReport {
        let mut rng = SplitMix64::new(self.config.seed);
        let mut state = SweepState {
            defects: Vec::new(),
            controls_exercised: Vec::new(),
            visited_identities: BTreeSet::new(),
            visited_nodes: BTreeSet::new(),
            discovered_all: BTreeSet::new(),
            reachable_all: BTreeSet::new(),
            attempted: Vec::new(),
            succeeded: Vec::new(),
            by_role: BTreeMap::new(),
            overlays_sampled: 0,
            steps_executed: 0,
            prev_faults: EvaluationFaultCounts::default(),
            active_overlays: BTreeSet::new(),
            last_contrast_fingerprint: None,
            reported_contrast_nodes: BTreeMap::new(),
            reported_overlap_pairs: BTreeSet::new(),
            reported_spurious_scroll: BTreeSet::new(),
            active_spurious_scroll: BTreeSet::new(),
            reported_flush_clip: BTreeSet::new(),
            active_flush_clip: BTreeSet::new(),
            audited_multiscale_overlays: BTreeSet::new(),
            high_contrast: self.config.high_contrast
                || ui.environment().high_contrast
                || ui.tree.theme_high_contrast(ui.root()),
        };

        // Step 0: audit initial mounted frame and any initially open overlay layers.
        let initial_overlays = active_overlay_instances(ui);
        if !initial_overlays.is_empty() {
            let new_vec: Vec<OverlayInstance> = initial_overlays.iter().copied().collect();
            self.audit_new_overlays(ui, 0, "initial-mount", "initial-mount", new_vec, &mut state);
        } else {
            state.active_overlays = initial_overlays;
        }
        self.audit_step_state(ui, 0, "initial-mount", "initial-mount", &mut state);
        self.audit_scroll_and_clip_oracles(
            ui,
            0,
            "initial-mount",
            "initial-mount",
            true,
            &mut state,
        );

        let mut aborted = false;
        for step in 1..=self.config.max_steps {
            let candidates = discover_interactive_controls(
                ui,
                &state.visited_nodes,
                &state.visited_identities,
                None,
                &mut state.discovered_all,
                &mut state.reachable_all,
            );
            let Some(target) = select_candidate(&candidates, &mut rng) else {
                break;
            };
            state.visited_nodes.insert(target.node);
            state.visited_identities.insert(target.identity.clone());
            state.attempted.push(target.description.clone());
            state.steps_executed += 1;

            let step_desc = target.description.clone();
            let trigger_id = target.trigger_key.clone();

            let Some(opened_this_step) = self.run_audited_step(
                ui,
                step,
                &step_desc,
                &trigger_id,
                Some(12),
                &mut state,
                &mut on_output,
                |ui| exercise_control(ui, &target),
                |hit, state| record_control_dispatch(hit, &step_desc, target.role, state),
            ) else {
                aborted = true;
                break;
            };

            // If an overlay opened during this step, exercise at least one interactive control
            // inside the overlay, send Tab, audit, and dismiss via Escape. Multi-scale scroll/clip
            // auditing for every newly opened overlay batch (including nested and Tab-triggered
            // overlays) runs inside `audit_new_overlays`.
            if !opened_this_step.is_empty() {
                let overlay_roots: BTreeSet<NodeId> =
                    opened_this_step.iter().map(|o| o.layer_root).collect();
                let interior_candidates = discover_interactive_controls(
                    ui,
                    &state.visited_nodes,
                    &state.visited_identities,
                    Some(&overlay_roots),
                    &mut state.discovered_all,
                    &mut state.reachable_all,
                );
                if let Some(inner) = select_candidate(&interior_candidates, &mut rng) {
                    state.visited_nodes.insert(inner.node);
                    state.visited_identities.insert(inner.identity.clone());
                    state.attempted.push(inner.description.clone());
                    let inner_desc = format!("{step_desc} -> {}", inner.description);
                    let inner_trigger = format!("{trigger_id} -> {}", inner.trigger_key);
                    if self
                        .run_audited_step(
                            ui,
                            step,
                            &inner_desc,
                            &inner_trigger,
                            None,
                            &mut state,
                            &mut on_output,
                            |ui| exercise_control(ui, &inner),
                            |hit, state| {
                                record_control_dispatch(hit, &inner_desc, inner.role, state)
                            },
                        )
                        .is_none()
                    {
                        aborted = true;
                        break;
                    }
                }

                let tab_desc = format!("{step_desc} -> Tab");
                let tab_trigger = format!("{trigger_id} -> Tab");
                if self
                    .run_audited_step(
                        ui,
                        step,
                        &tab_desc,
                        &tab_trigger,
                        None,
                        &mut state,
                        &mut on_output,
                        |ui| send_key(ui, KeyCode::Tab),
                        |(), _| {},
                    )
                    .is_none()
                {
                    aborted = true;
                    break;
                }

                let esc_desc = format!("{step_desc} -> Escape");
                let esc_trigger = format!("{trigger_id} -> Escape");
                if run_checked_action(step, &esc_desc, &esc_trigger, &mut state.defects, || {
                    send_key(ui, KeyCode::Escape);
                    let output = ui.take_output();
                    on_output(ui, output);
                    ui.pump(Duration::ZERO)
                })
                .is_none()
                {
                    aborted = true;
                    break;
                }
                if !self.settle_step(ui, step, &esc_desc, &esc_trigger, 45, &mut state) {
                    aborted = true;
                    break;
                }
                state.active_overlays = active_overlay_instances(ui);
            }
        }

        // Keyboard Tab sweep (3 hops) to catch focus-visible dual rings and Tab-triggered overlays.
        if !aborted {
            for hop in 1..=3 {
                let step_desc = format!("keyboard-tab-{hop}");
                let step_index = state.steps_executed + hop;
                if self
                    .run_audited_step(
                        ui,
                        step_index,
                        &step_desc,
                        &step_desc,
                        None,
                        &mut state,
                        &mut on_output,
                        |ui| send_key(ui, KeyCode::Tab),
                        |(), _| {},
                    )
                    .is_none()
                {
                    aborted = true;
                    break;
                }
            }
        }

        // Dismiss lingering overlays and clear PRIMARY focus before checking WakeDemand::Parked.
        let final_step = state.steps_executed + 4;
        if !aborted {
            let dismiss_ok = run_checked_action(
                final_step,
                "final-dismiss-and-blur",
                "final-dismiss-and-blur",
                &mut state.defects,
                || {
                    send_key(ui, KeyCode::Escape);
                    let output = ui.take_output();
                    on_output(ui, output);
                    ui.tree.clear_focus_for_seat(SeatId::PRIMARY);
                    ui.pump(Duration::ZERO)
                },
            );
            if dismiss_ok.is_none() {
                aborted = true;
            }
        }

        let mut observed_wake_reasons = Vec::new();
        let final_wake = if aborted {
            WakeDemand::ContinuousFrame
        } else if self.config.check_parked_wake {
            match settle_respecting_continuous(
                ui,
                self.config.max_settle_frames,
                &self.config.allowed_continuous_wakes,
            ) {
                Ok(frame) => {
                    observed_wake_reasons = collect_wake_reasons(ui);
                    frame.wake
                }
                Err(TestError::Unsettled(frames)) => {
                    observed_wake_reasons = collect_wake_reasons(ui);
                    let reasons = describe_wake_sources(ui);
                    state.defects.push(SweepDefect {
                        step_index: final_step,
                        step_description: "final-settle-wake".into(),
                        trigger_identity: "final-settle-wake".into(),
                        kind: SweepDefectKind::SettleFailure {
                            message: format!(
                                "final settle did not converge within {frames} frames (reasons={reasons:?})"
                            ),
                        },
                    });
                    WakeDemand::ContinuousFrame
                }
                Err(err) => {
                    state.defects.push(SweepDefect {
                        step_index: final_step,
                        step_description: "final-settle-wake".into(),
                        trigger_identity: "final-settle-wake".into(),
                        kind: SweepDefectKind::PumpError {
                            message: err.to_string(),
                        },
                    });
                    WakeDemand::ContinuousFrame
                }
            }
        } else {
            match run_checked_action(
                final_step,
                "final-pump",
                "final-pump",
                &mut state.defects,
                || ui.pump(Duration::from_millis(16)),
            ) {
                Some(frame) => {
                    observed_wake_reasons = collect_wake_reasons(ui);
                    frame.wake
                }
                None => WakeDemand::ContinuousFrame,
            }
        };

        // Enforce WakeDemand::Parked (never silently exempting residual WakeReason::Caret).
        if !aborted && self.config.check_parked_wake && final_wake != WakeDemand::Parked {
            let reasons = describe_wake_sources(ui);
            let allowed = !self.config.allowed_continuous_wakes.is_empty()
                && !observed_wake_reasons.is_empty()
                && observed_wake_reasons
                    .iter()
                    .all(|reason| self.config.allowed_continuous_wakes.contains(reason));
            if !allowed {
                state.defects.push(SweepDefect {
                    step_index: final_step,
                    step_description: "final-settle-wake".into(),
                    trigger_identity: "final-settle-wake".into(),
                    kind: SweepDefectKind::UnparkedWake {
                        wake: final_wake,
                        reasons,
                        wake_reasons: observed_wake_reasons.clone(),
                    },
                });
            }
        }

        let unreachable: Vec<String> = state
            .discovered_all
            .difference(&state.reachable_all)
            .cloned()
            .collect();
        let inventory = StoryControlInventory {
            discovered: state.discovered_all.into_iter().collect(),
            attempted: state.attempted,
            succeeded: state.succeeded,
            unreachable,
            by_role: state.by_role,
        };

        StorySweepReport {
            steps_executed: state.steps_executed,
            controls_exercised: state.controls_exercised,
            inventory,
            overlays_sampled: state.overlays_sampled,
            defects: state.defects,
            final_wake,
            observed_wake_reasons,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_audited_step<T>(
        &self,
        ui: &mut FretTester,
        step_index: usize,
        step_desc: &str,
        trigger_id: &str,
        settle_if_no_overlay: Option<usize>,
        state: &mut SweepState,
        on_output: &mut impl FnMut(&mut FretTester, Output),
        action: impl FnOnce(&mut FretTester) -> T,
        on_dispatched: impl FnOnce(T, &mut SweepState),
    ) -> Option<Vec<OverlayInstance>> {
        let outcome = run_checked_action(
            step_index,
            step_desc,
            trigger_id,
            &mut state.defects,
            || {
                let result = action(ui);
                let output = ui.take_output();
                on_output(ui, output);
                ui.pump(Duration::ZERO)?;
                Ok(result)
            },
        )?;
        on_dispatched(outcome, state);

        // Detect newly opened or replaced overlays immediately at t=0ms AND after a 16ms probe
        // so delayed overlay mounts (e.g., t=16ms) never slip past temporal auditing.
        let opened = self
            .detect_and_audit_overlays_after_action(ui, step_index, step_desc, trigger_id, state)?;

        if opened.is_empty()
            && let Some(max_frames) = settle_if_no_overlay
            && !self.settle_step(ui, step_index, step_desc, trigger_id, max_frames, state)
        {
            return None;
        }

        self.audit_step_state(ui, step_index, step_desc, trigger_id, state);
        Some(opened)
    }

    fn settle_step(
        &self,
        ui: &mut FretTester,
        step_index: usize,
        step_desc: &str,
        trigger_id: &str,
        max_frames: usize,
        state: &mut SweepState,
    ) -> bool {
        if !self.config.check_parked_wake {
            return run_checked_action(
                step_index,
                step_desc,
                trigger_id,
                &mut state.defects,
                || ui.pump(Duration::from_millis(16)),
            )
            .is_some();
        }
        // Bounded step settle: pump once and converge short micro-transitions without failing on
        // longer ambient animations until final settle, while NEVER swallowing pump errors/panics.
        let result = catch_unwind(AssertUnwindSafe(|| {
            match settle_respecting_continuous(
                ui,
                max_frames,
                &self.config.allowed_continuous_wakes,
            ) {
                Ok(_) | Err(TestError::Unsettled(_)) => Ok(()),
                Err(err) => Err(err),
            }
        }));
        match result {
            Ok(Ok(())) => true,
            Ok(Err(err)) => {
                state.defects.push(SweepDefect {
                    step_index,
                    step_description: step_desc.to_owned(),
                    trigger_identity: trigger_id.to_owned(),
                    kind: SweepDefectKind::PumpError {
                        message: err.to_string(),
                    },
                });
                false
            }
            Err(payload) => {
                state.defects.push(SweepDefect {
                    step_index,
                    step_description: step_desc.to_owned(),
                    trigger_identity: trigger_id.to_owned(),
                    kind: SweepDefectKind::ControllerPanic {
                        message: panic_message(payload),
                    },
                });
                false
            }
        }
    }
}

fn record_control_dispatch(
    dispatched: bool,
    step_desc: &str,
    role: SemanticsRole,
    state: &mut SweepState,
) {
    if dispatched {
        state.controls_exercised.push(step_desc.to_owned());
        state.succeeded.push(step_desc.to_owned());
        *state.by_role.entry(format!("{role:?}")).or_default() += 1;
    }
}

type ScrollClipInstanceKey = (String, String, String, u8, u32);
type ScrollClipReportKey = (String, String, String, String, u8, u32);

struct SweepState {
    defects: Vec<SweepDefect>,
    controls_exercised: Vec<String>,
    visited_identities: BTreeSet<String>,
    visited_nodes: BTreeSet<NodeId>,
    discovered_all: BTreeSet<String>,
    reachable_all: BTreeSet<String>,
    attempted: Vec<String>,
    succeeded: Vec<String>,
    by_role: BTreeMap<String, usize>,
    overlays_sampled: usize,
    steps_executed: usize,
    prev_faults: EvaluationFaultCounts,
    active_overlays: BTreeSet<OverlayInstance>,
    last_contrast_fingerprint: Option<u64>,
    reported_contrast_nodes: BTreeMap<NodeId, (String, Option<u32>)>,
    reported_overlap_pairs: BTreeSet<[String; 2]>,
    reported_spurious_scroll: BTreeSet<ScrollClipReportKey>,
    active_spurious_scroll: BTreeSet<ScrollClipInstanceKey>,
    reported_flush_clip: BTreeSet<ScrollClipReportKey>,
    active_flush_clip: BTreeSet<ScrollClipInstanceKey>,
    audited_multiscale_overlays: BTreeSet<OverlayInstance>,
    high_contrast: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct OverlayInstance {
    layer_root: NodeId,
    generation: u64,
}

fn run_checked_action<T>(
    step_index: usize,
    step_description: &str,
    trigger_identity: &str,
    defects: &mut Vec<SweepDefect>,
    action: impl FnOnce() -> Result<T, TestError>,
) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(action)) {
        Ok(Ok(value)) => Some(value),
        Ok(Err(TestError::Unsettled(frames))) => {
            defects.push(SweepDefect {
                step_index,
                step_description: step_description.to_owned(),
                trigger_identity: trigger_identity.to_owned(),
                kind: SweepDefectKind::SettleFailure {
                    message: format!("UI motion did not settle within {frames} frames"),
                },
            });
            None
        }
        Ok(Err(err)) => {
            defects.push(SweepDefect {
                step_index,
                step_description: step_description.to_owned(),
                trigger_identity: trigger_identity.to_owned(),
                kind: SweepDefectKind::PumpError {
                    message: err.to_string(),
                },
            });
            None
        }
        Err(payload) => {
            defects.push(SweepDefect {
                step_index,
                step_description: step_description.to_owned(),
                trigger_identity: trigger_identity.to_owned(),
                kind: SweepDefectKind::ControllerPanic {
                    message: panic_message(payload),
                },
            });
            None
        }
    }
}

fn active_overlay_instances(ui: &FretTester) -> BTreeSet<OverlayInstance> {
    ui.tree
        .surface_layers(ui.root())
        .filter(|layer| {
            layer.root != ui.root()
                && !matches!(layer.kind, LayerKind::Tooltip)
                && !(layer.kind == LayerKind::Persistent
                    && is_scrollbar_overlay_layer(ui, layer.root))
                && !ui.tree.is_exiting_subtree(layer.root)
                && ui.tree.is_painted(layer.root)
                && !ancestor_placement_hidden(&ui.tree, layer.root)
        })
        .map(|layer| OverlayInstance {
            layer_root: layer.root,
            generation: ui.tree.layer_open_generation(layer.root).unwrap_or(0),
        })
        .collect()
}

fn is_scrollbar_overlay_layer(ui: &FretTester, layer_root: NodeId) -> bool {
    let mut stack = vec![layer_root];
    while let Some(node) = stack.pop() {
        if node != layer_root && ui.tree.layers().is_layer_root(node) {
            continue;
        }
        let key = ui.tree.key(node).unwrap_or("");
        if key.contains("scroll_bar")
            || key.contains("scrollbar")
            || key.contains("scroll_area_track")
            || key.contains("scroll_area_thumb")
        {
            return true;
        }
        if matches!(
            ui.mounted_part(node),
            Some("vertical_track" | "horizontal_track" | "vertical_thumb" | "horizontal_thumb")
        ) {
            return true;
        }
        for &child in ui.tree.children(node) {
            stack.push(child);
        }
    }
    false
}
