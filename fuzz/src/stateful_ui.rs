//! Universal stateful UI invariant fuzz harness.
//!
//! Complements `fret_test::stateful::run_ops` with three universal, component-agnostic
//! invariants driven over a multi-control `@fret(1)` surface:
//!
//! 1. **Universal Idle Quiescence** (`SettleAndCheckQuiescence` opcode + post-sequence gate):
//!    advances virtual time past active motion, controller, and tooltip timers, then steps
//!    zero-input idle frames asserting `store.value_revision()` delta == 0 and
//!    `WakeDemand::Parked`.
//! 2. **Rapid-Toggle & Mid-Gesture Interrupt Stress**: drives 10x rapid activate bursts on
//!    interactive triggers (verifying observable transition commits and 11th-click recovery) and
//!    mid-drag `PointerMove` sweeps across `[0.0, 1.0]` interrupted by `Escape` /
//!    `WindowFocus(false)` / `PointerCancel` (verifying active capture + edit before interrupt,
//!    immediate capture & edit cancellation before stale `PointerUp`, no stale commit, and clean
//!    re-interaction on the exact interrupted control).
//! 3. **Finite Geometry & Clipping Sanity**: verifies finite non-negative bounds (`width >= 0`,
//!    `height >= 0`, finite `x`/`y`) on all retained nodes and painted `DrawList` commands,
//!    finite glyph coordinates and checked glyph slices, finite 4x4 transform matrices, and
//!    layer-framed clip/transform stack discipline matching `fret-cpu`.

use std::{
    iter::successors,
    sync::{Arc, OnceLock},
    time::Duration,
};

use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, PointerButton, PointerId, PseudoState,
    SeatId, UiAction, WakeDemand, WakeReason, input::PointerPhase, layout::ViewportMetrics,
};
use fret_data::{
    DataStore, SurfaceEnvironment,
    i18n::document_direction,
    parse_blueprint,
    patch::{CompiledModule, MountOptions},
};
use fret_render::{ClipShape, DrawCmd, DrawList, DrawListCacheKey, GlyphRunSource, Rect};
use fret_test::{Frame, FretTester, assert_retained_topology};

use crate::MAX_INPUT_BYTES;

const STEP: Duration = Duration::from_millis(16);
const IDLE_FRAMES: usize = 6;
const RAPID_BURST_CLICKS: usize = 10;
const MAX_OPS: usize = 24;
const VIEWPORT: (f32, f32) = (360.0, 280.0);

const CHAOS_SURFACE: &str = r#"@fret(1)

action clicked() = "chaos.clicked"
action held() = "chaos.held"

export component ChaosSurface() {
    state toggled: Bool = false
    state slider_val: Number = 25.0
    state scrub_val: Number = 50.0
    state pop_open: Bool = false
    col &root(key: "root", w: 100%, h: 100%, gap: 6px, pad: 6px) {
        row(key: "top_bar", w: 100%, h: 32px, gap: 8px, align_y: .center) {
            switch &toggle_ctl(key: "toggle_ctl", value <=> toggled, w: 48px, h: 28px) {
                frame &toggle_track(
                    key: "toggle_track",
                    w: 48px,
                    h: 28px,
                    radius: 14px,
                    bg: #334155,
                ) @wire(headless::Switch::Trigger) as part trigger @transition(prop: .bg, duration: 90ms, curve: .ease_out) {
                    when .checked { bg: #2563eb }
                    frame &toggle_thumb(
                        key: "toggle_thumb",
                        w: 22px,
                        h: 22px,
                        radius: 11px,
                        bg: #f8fafc,
                        transform: { x: 2px },
                        hit: .none,
                    ) @wire(headless::Switch::Thumb) as part thumb @visual_from(&toggle_track, .checked, .pressed) @transition(prop: .x, duration: 110ms, curve: .spring(180ms, 0.85)) @transition(prop: .scale_x, duration: 70ms, curve: .ease_out) {
                        when .checked { transform: { x: 24px } }
                        when .pressed { transform: { scale_x: 1.12 } }
                    }
                }
            }
            button &rapid_btn(key: "rapid_btn", w: 72px, h: 28px, bg: #1e293b) @transition(prop: .bg, duration: 80ms, curve: .ease_out) {
                when .pressed { bg: #3b82f6; transform: { scale_x: 0.96, scale_y: 0.96 } }
                on click => emit clicked()
                text("Tap", key: "rapid_label")
            }
            popover &pop(key: "pop", open <=> pop_open, side: .bottom, placement_gap: 4) {
                button &pop_trigger(key: "pop_trigger", w: 76px, h: 28px, bg: #334155) @wire(headless::Popover::Trigger) as part trigger {
                    text("Menu", key: "pop_label")
                }
                frame &pop_content(key: "pop_content", w: 120px, h: 48px, bg: #0f172a) @wire(headless::Popover::Content) as part content @transition(prop: .opacity, duration: 80ms, curve: .ease_out) {
                    text("Popover body")
                }
            }
            tooltip &tip(key: "tip", delay_ms: 32, warm_group: "chaos") {
                frame &tip_trigger(key: "tip_trigger", w: 60px, h: 28px, bg: #1e293b) @wire(headless::Tooltip::Trigger) as part trigger {
                    text("Hint")
                }
                frame &tip_content(key: "tip_content", w: 96px, h: 24px, bg: #020617) @wire(headless::Tooltip::Content) as part content {
                    text("Details")
                }
            }
        }
        slider &range(
            key: "range",
            value <=> slider_val,
            min: 0,
            max: 100,
            step: 1,
            w: 240px,
            h: 28px,
        ) {
            row &slider_track(key: "slider_track", w: 240px, h: 28px, bg: #1e293b) @wire(headless::Slider::Track) as part track {
                frame &slider_thumb(key: "slider_thumb", w: 16px, h: 24px, bg: #38bdf8, a11y_label: "Level") @wire(headless::Slider::Thumb) as part thumb
            }
        }
        row(key: "mid_bar", w: 100%, h: 32px, gap: 8px, align_y: .center) {
            drag_number &scrub(key: "scrub", value <=> scrub_val, min: 0, max: 100, step: 1) {
                text_input &scrub_input(key: "scrub_input", w: 80px, h: 26px, a11y_label: "Scrub") @wire(headless::DragNumber::Input) as part input
                frame &scrub_grip(key: "scrub_grip", w: 64px, h: 26px, bg: #334155) @wire(headless::DragNumber::Handle) as part handle {
                    text("Drag")
                }
            }
            hold_button &hold(key: "hold", hold_duration: 120ms) {
                on press => emit held()
                frame &hold_trigger(key: "hold_trigger", w: 96px, h: 26px, bg: #475569) @wire(headless::HoldButton::Trigger) as part trigger {
                    text("Hold")
                }
            }
        }
        scroll_view &scroller(key: "scroller", w: 280px, h: 96px, axis: .y) {
            col(key: "scroll_content", w: 280px, gap: 4px) {
                frame(key: "row_0", w: 260px, h: 48px, bg: #1e293b) { text("Row 0") }
                frame(key: "row_1", w: 260px, h: 48px, bg: #1e293b) { text("Row 1") }
                frame(key: "row_2", w: 260px, h: 48px, bg: #1e293b) { text("Row 2") }
                frame(key: "row_3", w: 260px, h: 48px, bg: #1e293b) { text("Row 3") }
            }
        }
    }
}
"#;

fn compiled_surface() -> &'static Arc<CompiledModule> {
    static MODULE: OnceLock<Arc<CompiledModule>> = OnceLock::new();
    MODULE.get_or_init(|| {
        let tags = fret_tooling::standard_tags();
        let blueprint = parse_blueprint(CHAOS_SURFACE).expect("chaos surface blueprint must parse");
        blueprint
            .compile(&tags)
            .expect("chaos surface blueprint must compile")
    })
}

/// High-level universal invariant operations decoded from fuzz bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvariantOp {
    /// Advance one 16ms frame.
    Frame,
    /// Rapid 10x activate burst on an interactive trigger, plus clean re-interaction check.
    RapidToggleBurst { target: u8 },
    /// Mid-drag `PointerMove` sweep across `[0.0, 1.0]` interrupted by Escape,
    /// `WindowFocus(false)`, or `PointerCancel`, plus capture & re-interaction checks.
    MidGestureInterrupt {
        target: u8,
        interrupt: u8,
        touch: bool,
    },
    /// Activate dwell/controller timers and animated transitions.
    StartTimersAndMotion { mode: u8 },
    /// Scroll the clipped viewport and toggle viewport size, RTL, or reduced-motion.
    ViewportAndScrollChaos { mode: u8 },
    /// Advance past active timers/motion, then assert zero idle store revisions and `Parked` wake.
    SettleAndCheckQuiescence,
    /// Audit finite non-negative node/paint bounds, finite 4x4 transforms, and layer-framed stacks.
    CheckGeometrySanity,
}

/// Coverage summary returned by [`stateful_ui_invariants`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StatefulInvariantsReport {
    /// Decoded invariant operations executed.
    pub ops_executed: usize,
    /// Number of `SettleAndCheckQuiescence` audits (opcode + post-sequence).
    pub quiescence_checks: usize,
    /// Total zero-input idle frames verified with `delta(value_revision) == 0` and `Parked`.
    pub idle_frames_verified: usize,
    /// Number of 10x rapid-activate bursts executed.
    pub rapid_toggle_bursts: usize,
    /// Number of mid-drag sweeps interrupted by Escape / WindowFocus(false) / PointerCancel.
    pub mid_gesture_interrupts: usize,
    /// Bitmask of covered `(device: 2) x (control: 2) x (interrupt: 3)` combinations (12 bits).
    pub interrupt_matrix_mask: u16,
    /// Number of post-stress clean re-interaction checks that verified an observable state change.
    pub reinteractions_verified: usize,
    /// Number of tooltip open + leave/close cycles verified.
    pub tooltip_cycles: usize,
    /// Number of hold-button cancel paths verified.
    pub hold_cancels: usize,
    /// Number of hold-button completion paths verified (`chaos.held` emitted).
    pub hold_completions: usize,
    /// Number of scroll-view offset changes verified.
    pub scroll_changes: usize,
    /// Number of full tree + `DrawList` geometry/transform audits executed.
    pub geometry_audits: usize,
    /// Total `DrawCmd` entries audited for finite non-negative bounds and layer-framed stacks.
    pub draw_cmds_audited: usize,
    /// Total `PushTransform` 4x4 matrices audited for finite entries.
    pub transforms_audited: usize,
}

fn decode_invariant_ops(bytes: &[u8]) -> Vec<InvariantOp> {
    let mut ops = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() && ops.len() < MAX_OPS {
        let tag = bytes[cursor];
        cursor += 1;
        let arg = bytes.get(cursor).copied().unwrap_or(0);
        let op = match tag % 7 {
            0 => InvariantOp::Frame,
            1 => {
                cursor = (cursor + 1).min(bytes.len());
                InvariantOp::RapidToggleBurst { target: arg }
            }
            2 => {
                cursor = (cursor + 1).min(bytes.len());
                InvariantOp::MidGestureInterrupt {
                    target: arg & 0x01,
                    interrupt: ((arg >> 2) & 0x03) % 3,
                    touch: arg & 0x40 != 0,
                }
            }
            3 => {
                cursor = (cursor + 1).min(bytes.len());
                InvariantOp::StartTimersAndMotion { mode: arg }
            }
            4 => {
                cursor = (cursor + 1).min(bytes.len());
                InvariantOp::ViewportAndScrollChaos { mode: arg }
            }
            5 => InvariantOp::SettleAndCheckQuiescence,
            _ => InvariantOp::CheckGeometrySanity,
        };
        ops.push(op);
    }
    ops
}

fn node(ui: &FretTester, key: &str) -> NodeId {
    ui.tree
        .find_by_key(ui.root(), key)
        .unwrap_or_else(|| panic!("chaos surface missing keyed node `{key}`"))
}

fn center(ui: &FretTester, target: NodeId) -> [f32; 2] {
    let rect = ui
        .tree
        .visual_bounds(target)
        .unwrap_or_else(|| panic!("missing visual bounds for {target:?}"));
    assert!(
        rect.width.is_finite() && rect.height.is_finite() && rect.width > 0.0 && rect.height > 0.0,
        "target {target:?} has empty or non-finite visual bounds {rect:?}"
    );
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn is_self_or_descendant_of(ui: &FretTester, candidate: NodeId, ancestor: NodeId) -> bool {
    successors(Some(candidate), |&id| {
        ui.tree
            .parent(id)
            .filter(|_| id != ui.root() && !ui.tree.layers().is_layer_root(id))
    })
    .any(|id| id == ancestor)
}

#[track_caller]
fn assert_hit_target(ui: &FretTester, target: NodeId, point: [f32; 2], context: &str) {
    let rect = ui
        .tree
        .visual_bounds(target)
        .unwrap_or_else(|| panic!("{context}: missing visual bounds for {target:?}"));
    assert!(
        rect.width.is_finite() && rect.height.is_finite() && rect.width > 0.0 && rect.height > 0.0,
        "{context}: target {target:?} has non-positive or non-finite area {rect:?}"
    );
    let hit = ui.tree.hit_test(ui.root(), point);
    assert!(
        hit.is_some_and(|hit_node| is_self_or_descendant_of(ui, hit_node, target)),
        "{context}: point {point:?} hit {hit:?}, expected {target:?} or descendant"
    );
}

fn assert_rect_finite_non_negative(rect: Rect, context: &str) {
    assert!(
        rect.x.is_finite()
            && rect.y.is_finite()
            && rect.width.is_finite()
            && rect.height.is_finite(),
        "{context}: non-finite bounds {rect:?}"
    );
    assert!(
        rect.width >= 0.0 && rect.height >= 0.0,
        "{context}: negative bounds {rect:?}"
    );
}

#[track_caller]
fn assert_no_leaked_captures(ui: &FretTester, context: &str) {
    let leaked = ui.tree.pointer_captures_with_devices().next();
    assert!(
        leaked.is_none(),
        "{context}: leaked pointer capture {leaked:?}"
    );
    assert!(
        ui.tree.drag_session().is_none(),
        "{context}: leaked drag session"
    );
}

/// Audits a [`DrawList`] for finite non-negative bounds, finite glyph coordinates & checked
/// slices, finite 4x4 transform matrices, and layer-framed clip/transform stack discipline
/// (forbidding cross-layer pops and requiring exact restoration at `PopLayer`).
///
/// Returns `(commands_audited, transforms_audited)`.
pub fn audit_draw_list_geometry(list: &DrawList) -> (usize, usize) {
    let mut cmds_audited = 0usize;
    let mut transforms_audited = 0usize;
    let mut clip_depth = 0usize;
    let mut transform_depth = 0usize;
    let mut layer_stack: Vec<(usize, usize)> = Vec::new();

    for cmd in list.commands() {
        cmds_audited += 1;
        match *cmd {
            DrawCmd::SdfQuad {
                bounds, opacity, ..
            } => {
                assert_rect_finite_non_negative(bounds, "DrawCmd::SdfQuad");
                assert!(opacity.is_finite(), "SdfQuad non-finite opacity {opacity}");
            }
            DrawCmd::Sprite { bounds, .. } => {
                assert_rect_finite_non_negative(bounds, "DrawCmd::Sprite");
            }
            DrawCmd::ExternalTexture { bounds, .. } => {
                assert_rect_finite_non_negative(bounds, "DrawCmd::ExternalTexture");
            }
            DrawCmd::CustomMaterial {
                bounds, opacity, ..
            } => {
                assert_rect_finite_non_negative(bounds, "DrawCmd::CustomMaterial");
                assert!(
                    opacity.is_finite(),
                    "CustomMaterial non-finite opacity {opacity}"
                );
            }
            DrawCmd::BackdropBlur {
                bounds,
                radius,
                opacity,
                saturation,
                ..
            } => {
                assert_rect_finite_non_negative(bounds, "DrawCmd::BackdropBlur");
                assert!(
                    radius.is_finite()
                        && radius >= 0.0
                        && opacity.is_finite()
                        && saturation.is_finite(),
                    "BackdropBlur non-finite parameters ({radius}, {opacity}, {saturation})"
                );
            }
            DrawCmd::GlyphRun {
                source,
                offset,
                stroke_width,
                ..
            } => {
                assert!(
                    offset[0].is_finite()
                        && offset[1].is_finite()
                        && stroke_width.is_finite()
                        && stroke_width >= 0.0,
                    "GlyphRun non-finite metrics offset={offset:?} stroke={stroke_width}"
                );
                match source {
                    GlyphRunSource::Icon { bounds, .. } => {
                        assert_rect_finite_non_negative(bounds, "GlyphRunSource::Icon");
                    }
                    GlyphRunSource::Text { start, count }
                    | GlyphRunSource::PrivateText { start, count } => {
                        let start = start as usize;
                        let end = start
                            .checked_add(count as usize)
                            .expect("GlyphRun slice range overflow");
                        let glyphs = list.glyphs().get(start..end).unwrap_or_else(|| {
                            panic!(
                                "GlyphRun slice {start}..{end} out of bounds (len={})",
                                list.glyphs().len()
                            )
                        });
                        for glyph in glyphs {
                            assert!(
                                glyph.x.is_finite() && glyph.y.is_finite(),
                                "PositionedGlyph has non-finite coordinates ({}, {})",
                                glyph.x,
                                glyph.y
                            );
                        }
                    }
                }
            }
            DrawCmd::PushClip(shape) => {
                clip_depth += 1;
                let contour = list
                    .resolve_clip(shape, None)
                    .expect("PushClip must reference a valid clip contour");
                assert_rect_finite_non_negative(contour.bounds, "DrawCmd::PushClip");
                if let ClipShape::Polygon(id) = shape {
                    let poly = list
                        .clip_polygon(id)
                        .expect("ClipShape::Polygon must exist in draw list");
                    for &[vx, vy] in poly.vertices() {
                        assert!(
                            vx.is_finite() && vy.is_finite(),
                            "non-finite clip polygon vertex ({vx}, {vy})"
                        );
                    }
                }
            }
            DrawCmd::PopClip => {
                let clip_floor = layer_stack.last().map_or(0, |&(c, _)| c);
                assert!(
                    clip_depth > clip_floor,
                    "DrawList PopClip crossed layer baseline (clip_depth={clip_depth}, floor={clip_floor})"
                );
                clip_depth -= 1;
            }
            DrawCmd::PushTransform(id) => {
                transform_depth += 1;
                transforms_audited += 1;
                let mat = list
                    .transform(id)
                    .expect("PushTransform must reference a valid matrix");
                for col in mat {
                    for &entry in col {
                        assert!(
                            entry.is_finite(),
                            "DrawList transform matrix contains non-finite value {entry}: {mat:?}"
                        );
                    }
                }
            }
            DrawCmd::PopTransform => {
                let transform_floor = layer_stack.last().map_or(0, |&(_, t)| t);
                assert!(
                    transform_depth > transform_floor,
                    "DrawList PopTransform crossed layer baseline (transform_depth={transform_depth}, floor={transform_floor})"
                );
                transform_depth -= 1;
            }
            DrawCmd::PushLayer {
                opacity, bounds, ..
            } => {
                assert_rect_finite_non_negative(bounds, "DrawCmd::PushLayer");
                assert!(
                    opacity.is_finite(),
                    "PushLayer non-finite opacity {opacity}"
                );
                layer_stack.push((clip_depth, transform_depth));
            }
            DrawCmd::PopLayer => {
                let (expected_clip, expected_transform) =
                    layer_stack.pop().expect("DrawList PopLayer underflow");
                assert_eq!(
                    (clip_depth, transform_depth),
                    (expected_clip, expected_transform),
                    "DrawList PopLayer with unbalanced inner clips/transforms: got ({clip_depth}, {transform_depth}), expected ({expected_clip}, {expected_transform})"
                );
            }
            DrawCmd::RenderSlot { bounds, .. } => {
                assert_rect_finite_non_negative(bounds, "DrawCmd::RenderSlot");
            }
            ref other => {
                panic!("unaudited DrawCmd variant in geometry sanity audit: {other:?}");
            }
        }
    }

    assert!(
        layer_stack.is_empty(),
        "unbalanced PushLayer/PopLayer in DrawList (remaining depth={})",
        layer_stack.len()
    );
    assert_eq!(clip_depth, 0, "unbalanced PushClip/PopClip in DrawList");
    assert_eq!(
        transform_depth, 0,
        "unbalanced PushTransform/PopTransform in DrawList"
    );
    (cmds_audited, transforms_audited)
}

fn count_action(ui: &mut FretTester, name: &str) -> usize {
    ui.take_output()
        .actions()
        .iter()
        .filter(|action| {
            matches!(action, UiAction::Trigger { action, .. }
                if ui.store.action_interner().resolve(*action) == Some(name))
        })
        .count()
}

fn dispatch_click_point(ui: &mut FretTester, pointer: PointerId, point: [f32; 2]) {
    let _ = ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(pointer, point));
    let _ = ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(pointer, point));
    let _ = ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(pointer, point));
}

struct ChaosHarness {
    ui: FretTester,
    report: StatefulInvariantsReport,
    last_audited_key: Option<DrawListCacheKey>,
}

impl ChaosHarness {
    fn new() -> Self {
        let ui = FretTester::mount_compiled(
            Arc::clone(compiled_surface()),
            "ChaosSurface",
            VIEWPORT,
            DataStore::new(),
            MountOptions::default(),
        )
        .expect("chaos surface must mount");
        let mut harness = Self {
            ui,
            report: StatefulInvariantsReport::default(),
            last_audited_key: None,
        };
        let _ = harness.pump_and_audit(STEP, "initial chaos surface frame");
        harness
    }

    fn pump_and_audit(&mut self, dt: Duration, stage: &str) -> Frame {
        let frame = self
            .ui
            .pump(dt)
            .unwrap_or_else(|err| panic!("{stage}: pump failed: {err:?}"));
        self.audit_if_changed(false);
        frame
    }

    fn audit_if_changed(&mut self, force: bool) {
        let key = self.ui.draw_list().cache_key();
        if !force && self.last_audited_key == Some(key) {
            return;
        }
        assert_retained_topology(&self.ui.tree);
        for id in self.ui.tree.node_ids() {
            if let Some(rect) = self.ui.tree.bounds(id) {
                assert_rect_finite_non_negative(rect, "tree.bounds");
            }
            if let Some(rect) = self.ui.tree.local_bounds(id) {
                assert_rect_finite_non_negative(rect, "tree.local_bounds");
            }
            if let Some(rect) = self.ui.tree.visual_bounds(id) {
                assert_rect_finite_non_negative(rect, "tree.visual_bounds");
            }
        }
        let (cmds, transforms) = audit_draw_list_geometry(self.ui.draw_list());
        self.report.draw_cmds_audited += cmds;
        self.report.transforms_audited += transforms;
        self.report.geometry_audits += 1;
        self.last_audited_key = Some(key);
    }

    fn release_resting_inputs(&mut self) {
        let _ = self.ui.dispatch(InputEvent::WindowFocus(true));
        let _ = self.ui.dispatch(InputEvent::PointerLeave {
            id: PointerId::Mouse,
        });
        let _ = self.ui.dispatch(InputEvent::PointerCancel {
            id: PointerId::Mouse,
        });
        let _ = self.ui.dispatch(InputEvent::PointerCancel {
            id: PointerId::Touch(5),
        });
        let stroke = KeyStroke::logical(KeyCode::Escape, Modifiers::default());
        let _ = self.ui.dispatch(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        });
        let _ = self.ui.dispatch(InputEvent::KeyUp { stroke });
        self.ui.tree.clear_focus_for_seat(SeatId::PRIMARY);
    }

    fn settle_and_check_quiescence(&mut self) {
        self.release_resting_inputs();

        let mut parked = false;
        for _ in 0..96 {
            let frame = self.pump_and_audit(STEP, "quiescence settle");
            let _ = self.ui.take_output();
            if !frame.motion_busy() && frame.wake() == WakeDemand::Parked {
                parked = true;
                break;
            }
        }
        assert!(
            parked,
            "surface failed to settle to WakeDemand::Parked within bounded frames (wake={:?})",
            self.ui
                .tree
                .surface_wake_snapshot(self.ui.root(), self.ui.tree.frame_monotonic_ns())
        );

        let baseline_rev = self.ui.store.value_revision();
        for idle_idx in 0..IDLE_FRAMES {
            let frame = self.pump_and_audit(STEP, "idle quiescence check");
            let rev_after = self.ui.store.value_revision();
            assert_eq!(
                rev_after, baseline_rev,
                "spurious DataStore value_revision advance during idle frame {idle_idx}: {baseline_rev} -> {rev_after}"
            );
            assert!(
                !frame.motion_busy(),
                "motion_busy became true during idle frame {idle_idx}"
            );
            assert_eq!(
                frame.wake(),
                WakeDemand::Parked,
                "WakeDemand left Parked during idle frame {idle_idx}: {:?}",
                self.ui
                    .tree
                    .surface_wake_snapshot(self.ui.root(), self.ui.tree.frame_monotonic_ns())
            );
            let snap = self
                .ui
                .tree
                .surface_wake_snapshot(self.ui.root(), self.ui.tree.frame_monotonic_ns())
                .expect("surface wake snapshot available");
            assert!(
                snap.leases.iter().all(|lease| !matches!(
                    lease.lease().reason(),
                    WakeReason::Animation
                        | WakeReason::Transition
                        | WakeReason::Controller
                        | WakeReason::Toast
                        | WakeReason::Tooltip
                        | WakeReason::SafeCorridor
                )),
                "lingering active wake lease during idle quiescence: {snap:?}"
            );
            self.report.idle_frames_verified += 1;
        }

        assert_no_leaked_captures(&self.ui, "post-quiescence");
        self.report.quiescence_checks += 1;
    }

    fn run_rapid_toggle_burst(&mut self, target: u8) {
        let _ = self.ui.dispatch(InputEvent::WindowFocus(true));
        let _ = self.pump_and_audit(STEP, "pre-rapid-toggle");
        let _ = self.ui.take_output();

        match target % 3 {
            0 => {
                // 10x rapid click burst on animated switch trigger (including same-frame rapid clicks).
                let ctl_node = node(&self.ui, "toggle_ctl");
                let ctl_id = self
                    .ui
                    .base
                    .control(ctl_node)
                    .expect("switch controller mounted");
                let trigger = node(&self.ui, "toggle_track");
                let pt = center(&self.ui, trigger);
                assert_hit_target(&self.ui, trigger, pt, "rapid switch burst");

                let initial_checked = self
                    .ui
                    .tree
                    .pseudo_state(trigger)
                    .contains(PseudoState::CHECKED);
                let initial_rev = self.ui.base.state(ctl_id).expect("switch state").revision();
                let mut prev_val = self
                    .ui
                    .base
                    .state(ctl_id)
                    .expect("switch state")
                    .accepted_value()
                    .clone();
                let mut transitions = 0usize;

                for idx in 0..RAPID_BURST_CLICKS {
                    dispatch_click_point(&mut self.ui, PointerId::Mouse, pt);
                    let cur_val = self
                        .ui
                        .base
                        .state(ctl_id)
                        .expect("switch state")
                        .accepted_value()
                        .clone();
                    if cur_val != prev_val {
                        transitions += 1;
                        prev_val = cur_val;
                    }
                    if idx % 2 == 1 {
                        let _ = self.pump_and_audit(Duration::from_millis(8), "mid-switch-burst");
                    }
                }
                let _ = self.pump_and_audit(STEP, "post-switch-burst");
                assert_no_leaked_captures(&self.ui, "rapid switch burst");
                assert_eq!(
                    transitions, RAPID_BURST_CLICKS,
                    "10x rapid switch burst must commit 10 observable state transitions"
                );
                let burst_rev = self.ui.base.state(ctl_id).expect("switch state").revision();
                assert!(
                    burst_rev >= initial_rev + RAPID_BURST_CLICKS as u64,
                    "switch revision did not advance across 10x rapid burst: {initial_rev} -> {burst_rev}"
                );
                let after_burst_checked = self
                    .ui
                    .tree
                    .pseudo_state(trigger)
                    .contains(PseudoState::CHECKED);
                assert_eq!(
                    after_burst_checked, initial_checked,
                    "10x (even) rapid switch burst must return to initial checked parity"
                );

                // 11th recovery toggle: flips checked state and advances revision cleanly.
                dispatch_click_point(&mut self.ui, PointerId::Mouse, pt);
                let _ = self.pump_and_audit(STEP, "switch 11th recovery");
                let after_recovery = self
                    .ui
                    .tree
                    .pseudo_state(trigger)
                    .contains(PseudoState::CHECKED);
                assert_ne!(
                    after_recovery, after_burst_checked,
                    "switch must flip cleanly on 11th recovery toggle"
                );
                assert!(
                    self.ui.base.state(ctl_id).expect("switch state").revision() > burst_rev,
                    "switch 11th recovery click must advance controller revision"
                );
                self.report.reinteractions_verified += 1;
            }
            1 => {
                // 10x rapid click burst on action button.
                let btn = node(&self.ui, "rapid_btn");
                let pt = center(&self.ui, btn);
                assert_hit_target(&self.ui, btn, pt, "rapid button burst");
                for _ in 0..RAPID_BURST_CLICKS {
                    dispatch_click_point(&mut self.ui, PointerId::Mouse, pt);
                }
                let _ = self.pump_and_audit(STEP, "post-button-burst");
                let burst_clicks = count_action(&mut self.ui, "chaos.clicked");
                assert_eq!(
                    burst_clicks, RAPID_BURST_CLICKS,
                    "10x rapid button click burst must emit 10 click actions"
                );
                assert_no_leaked_captures(&self.ui, "rapid button burst");

                // 11th recovery click.
                dispatch_click_point(&mut self.ui, PointerId::Mouse, pt);
                let _ = self.pump_and_audit(STEP, "button 11th recovery");
                assert_eq!(
                    count_action(&mut self.ui, "chaos.clicked"),
                    1,
                    "button must emit cleanly on 11th recovery click after 10x burst"
                );
                self.report.reinteractions_verified += 1;
            }
            _ => {
                // 10x rapid open/close toggle burst on popover trigger (including same-frame rapid clicks).
                let trigger = node(&self.ui, "pop_trigger");
                let content = node(&self.ui, "pop_content");
                let pt = center(&self.ui, trigger);
                assert_hit_target(&self.ui, trigger, pt, "rapid popover burst");

                let initial_open = self.ui.tree.layers().contains(content);
                let mut prev_open = initial_open;
                let mut transitions = 0usize;

                for idx in 0..RAPID_BURST_CLICKS {
                    dispatch_click_point(&mut self.ui, PointerId::Mouse, pt);
                    let cur_open = self.ui.tree.layers().contains(content);
                    if cur_open != prev_open {
                        transitions += 1;
                        prev_open = cur_open;
                    }
                    if idx.is_multiple_of(3) {
                        let _ = self.pump_and_audit(Duration::from_millis(8), "mid-popover-burst");
                    }
                }
                let _ = self.pump_and_audit(STEP, "post-popover-burst");
                assert_no_leaked_captures(&self.ui, "rapid popover burst");
                assert_eq!(
                    transitions, RAPID_BURST_CLICKS,
                    "10x rapid popover burst must produce 10 observable open/close transitions"
                );
                let after_burst_open = self.ui.tree.layers().contains(content);
                assert_eq!(
                    after_burst_open, initial_open,
                    "10x (even) rapid popover burst must return to initial open parity"
                );

                // 11th recovery toggle flips popover open state cleanly.
                dispatch_click_point(&mut self.ui, PointerId::Mouse, pt);
                let _ = self.pump_and_audit(STEP, "popover 11th recovery");
                let now_open = self.ui.tree.layers().contains(content);
                assert_ne!(
                    now_open, after_burst_open,
                    "popover trigger must flip cleanly on 11th recovery toggle"
                );
                if now_open {
                    let stroke = KeyStroke::logical(KeyCode::Escape, Modifiers::default());
                    let _ = self.ui.dispatch(InputEvent::KeyDown {
                        stroke: stroke.clone(),
                        repeat: false,
                    });
                    let _ = self.ui.dispatch(InputEvent::KeyUp { stroke });
                    let _ = self.pump_and_audit(STEP, "popover close after recovery");
                    assert!(
                        !self.ui.tree.layers().contains(content),
                        "popover layer must exit cleanly after Escape dismiss"
                    );
                }
                self.report.reinteractions_verified += 1;
            }
        }

        self.report.rapid_toggle_bursts += 1;
    }

    fn run_mid_gesture_interrupt(&mut self, target: u8, interrupt: u8, touch: bool) {
        let _ = self.ui.dispatch(InputEvent::WindowFocus(true));
        let esc = KeyStroke::logical(KeyCode::Escape, Modifiers::default());
        let _ = self.ui.dispatch(InputEvent::KeyDown {
            stroke: esc.clone(),
            repeat: false,
        });
        let _ = self.ui.dispatch(InputEvent::KeyUp { stroke: esc });
        let _ = self.pump_and_audit(STEP, "pre-mid-gesture-interrupt");
        let _ = self.ui.take_output();

        let pointer = if touch {
            PointerId::Touch(5)
        } else {
            PointerId::Mouse
        };
        let button = PointerButton::Primary;

        let use_slider = target.is_multiple_of(2);
        let ctl_node = if use_slider {
            node(&self.ui, "range")
        } else {
            node(&self.ui, "scrub")
        };
        let track_node = if use_slider {
            node(&self.ui, "slider_track")
        } else {
            node(&self.ui, "scrub_grip")
        };
        let ctl_id = self
            .ui
            .base
            .control(ctl_node)
            .expect("draggable control mounted");
        let initial_accepted = self
            .ui
            .base
            .state(ctl_id)
            .expect("control state")
            .accepted_value()
            .clone();

        let bounds = self
            .ui
            .tree
            .visual_bounds(track_node)
            .expect("track bounds");
        let y = bounds.y + bounds.height * 0.5;
        let x_at = |t: f32| bounds.x + 2.0 + (bounds.width - 4.0).max(1.0) * t;

        let start = [x_at(0.1), y];
        assert_hit_target(&self.ui, track_node, start, "mid-gesture PointerDown");
        let _ = self
            .ui
            .dispatch(PointerPhase::Down(button).at(pointer, start));
        let _ = self.pump_and_audit(Duration::from_millis(8), "drag down");

        // Sweep PointerMove across normalized [0.0, 1.0] positions, crossing gesture slop.
        let mut prev = start;
        for t in [0.0f32, 0.25, 0.5, 0.75, 1.0, 0.6] {
            let next = [x_at(t), y];
            let delta = [next[0] - prev[0], next[1] - prev[1]];
            let _ = self
                .ui
                .dispatch(PointerPhase::Move(delta).at(pointer, next));
            let _ = self.pump_and_audit(Duration::from_millis(8), "drag sweep");
            prev = next;
        }

        // Verify active pointer capture ownership and active controller editing/preview BEFORE interrupt.
        let capture = self
            .ui
            .tree
            .pointer_capture(pointer)
            .expect("mid-drag sweep must hold active pointer capture before interrupt");
        assert!(
            is_self_or_descendant_of(&self.ui, capture.target(), ctl_node),
            "pointer capture target {:?} does not belong to dragged control {:?}",
            capture.target(),
            ctl_node
        );
        {
            let state = self.ui.base.state(ctl_id).expect("control state");
            assert!(
                state.edit_key().is_some() || state.draft_value().is_some(),
                "dragged control must enter active edit/preview before interrupt (accepted={:?})",
                state.accepted_value()
            );
        }

        // Interrupt mid-drag with Escape, WindowFocus(false), or PointerCancel.
        match interrupt % 3 {
            0 => {
                let stroke = KeyStroke::logical(KeyCode::Escape, Modifiers::default());
                let _ = self.ui.dispatch(InputEvent::KeyDown {
                    stroke: stroke.clone(),
                    repeat: false,
                });
                let _ = self.ui.dispatch(InputEvent::KeyUp { stroke });
            }
            1 => {
                let _ = self.ui.dispatch(InputEvent::WindowFocus(false));
            }
            _ => {
                let _ = self.ui.dispatch(InputEvent::PointerCancel { id: pointer });
            }
        }
        let _ = self.pump_and_audit(STEP, "immediately post-interrupt");

        // IMMEDIATELY after interrupt (BEFORE sending stale PointerUp): assert capture is cleared
        // and drag/edit is cancelled without committing.
        assert_no_leaked_captures(
            &self.ui,
            "immediately after mid-gesture interrupt (before stale PointerUp)",
        );
        let post_interrupt_accepted = {
            let state = self.ui.base.state(ctl_id).expect("control state");
            assert!(
                state.edit_key().is_none() && state.draft_value().is_none(),
                "mid-gesture interrupt must cancel edit/draft immediately (before stale PointerUp)"
            );
            assert_eq!(
                state.accepted_value(),
                &initial_accepted,
                "interrupted drag must roll back instead of committing"
            );
            state.accepted_value().clone()
        };

        // Now deliver stale PointerUp and assert it neither commits nor re-enters editing.
        let _ = self.ui.dispatch(PointerPhase::Up(button).at(pointer, prev));
        let _ = self.pump_and_audit(STEP, "post-stale-release");
        assert_no_leaked_captures(&self.ui, "after stale PointerUp");
        {
            let state = self.ui.base.state(ctl_id).expect("control state");
            assert!(
                state.edit_key().is_none() && state.draft_value().is_none(),
                "stale PointerUp must not re-enter controller editing"
            );
            assert_eq!(
                state.accepted_value(),
                &post_interrupt_accepted,
                "stale PointerUp must not commit a value change"
            );
        }

        // Restore window focus if blurred.
        if interrupt % 3 == 1 {
            let _ = self.ui.dispatch(InputEvent::WindowFocus(true));
            let _ = self.pump_and_audit(STEP, "restore window focus");
        }
        let _ = self.ui.take_output();

        // Clean re-interaction on the EXACT interrupted control verifying its bound value changes.
        let before_reinteract = self
            .ui
            .base
            .state(ctl_id)
            .expect("control state")
            .accepted_value()
            .clone();
        let current_num = before_reinteract.as_f64().unwrap_or(50.0);
        let fresh_bounds = self
            .ui
            .tree
            .visual_bounds(track_node)
            .expect("re-interact track bounds");
        let ry = fresh_bounds.y + fresh_bounds.height * 0.5;
        if use_slider {
            let is_rtl = self.ui.tree.root_direction().is_rtl();
            let want_high = current_num < 50.0;
            let (start_t, end_t) = match (want_high, is_rtl) {
                (true, false) | (false, true) => (0.25, 0.85),
                (false, false) | (true, true) => (0.75, 0.15),
            };
            let p0 = [fresh_bounds.x + fresh_bounds.width * start_t, ry];
            let p1 = [fresh_bounds.x + fresh_bounds.width * end_t, ry];
            assert_hit_target(&self.ui, track_node, p0, "slider re-interaction");
            let _ = self
                .ui
                .dispatch(PointerPhase::Down(button).at(PointerId::Mouse, p0));
            let _ = self.pump_and_audit(Duration::from_millis(8), "slider re-interact down");
            let _ = self
                .ui
                .dispatch(PointerPhase::Move([p1[0] - p0[0], 0.0]).at(PointerId::Mouse, p1));
            let _ = self.pump_and_audit(Duration::from_millis(8), "slider re-interact move");
            let _ = self
                .ui
                .dispatch(PointerPhase::Up(button).at(PointerId::Mouse, p1));
        } else {
            let p0 = [fresh_bounds.x + fresh_bounds.width * 0.5, ry];
            let dx = if current_num < 70.0 { 28.0 } else { -28.0 };
            let p1 = [p0[0] + dx, ry];
            assert_hit_target(&self.ui, track_node, p0, "drag_number re-interaction");
            let _ = self
                .ui
                .dispatch(PointerPhase::Down(button).at(PointerId::Mouse, p0));
            let _ = self.pump_and_audit(Duration::from_millis(8), "scrub re-interact down");
            let _ = self
                .ui
                .dispatch(PointerPhase::Move([dx, 0.0]).at(PointerId::Mouse, p1));
            let _ = self.pump_and_audit(Duration::from_millis(8), "scrub re-interact move");
            let _ = self
                .ui
                .dispatch(PointerPhase::Up(button).at(PointerId::Mouse, p1));
        }
        let _ = self.pump_and_audit(STEP, "post-reinteraction commit");
        assert_no_leaked_captures(&self.ui, "post-reinteraction drag");
        let after_reinteract = self
            .ui
            .base
            .state(ctl_id)
            .expect("control state")
            .accepted_value()
            .clone();
        assert_ne!(
            after_reinteract, before_reinteract,
            "re-interacting with interrupted control (slider={use_slider}) must change its accepted value"
        );

        // Also verify sibling button remains cleanly interactive.
        let btn = node(&self.ui, "rapid_btn");
        let btn_pt = center(&self.ui, btn);
        assert_hit_target(&self.ui, btn, btn_pt, "post-interrupt button click");
        dispatch_click_point(&mut self.ui, PointerId::Mouse, btn_pt);
        let _ = self.pump_and_audit(STEP, "post-interrupt button pump");
        assert_eq!(
            count_action(&mut self.ui, "chaos.clicked"),
            1,
            "surface must accept clean click re-interaction after mid-gesture interrupt"
        );

        let bit =
            (usize::from(touch) * 6) + (usize::from(!use_slider) * 3) + usize::from(interrupt % 3);
        self.report.interrupt_matrix_mask |= 1u16 << bit;
        self.report.reinteractions_verified += 1;
        self.report.mid_gesture_interrupts += 1;
    }

    fn run_timers_and_motion(&mut self, mode: u8) {
        let _ = self.ui.dispatch(InputEvent::WindowFocus(true));
        let _ = self.pump_and_audit(STEP, "pre-timers-and-motion");
        let _ = self.ui.take_output();

        match mode % 3 {
            0 => {
                // Ensure a clean fresh pointer entry (clearing any prior hover suppression from
                // RTL shifts or Escape), then hover past 32ms dwell delay, assert open, leave, and assert close.
                let _ = self.ui.dispatch(InputEvent::PointerLeave {
                    id: PointerId::Mouse,
                });
                let _ = self.pump_and_audit(STEP, "tooltip clear prior hover");
                let tip_trigger = node(&self.ui, "tip_trigger");
                let tip_content = node(&self.ui, "tip_content");
                let tip_pt = center(&self.ui, tip_trigger);
                assert_hit_target(&self.ui, tip_trigger, tip_pt, "tooltip hover");

                let _ = self
                    .ui
                    .dispatch(PointerPhase::Move([12.0, 0.0]).at(PointerId::Mouse, tip_pt));
                assert!(
                    self.ui.tree.pointer_hover_eligible(PointerId::Mouse),
                    "deliberate mouse movement must restore Mouse hover modality"
                );
                let _ = self.pump_and_audit(Duration::from_millis(40), "tooltip dwell");
                assert!(
                    self.ui.tree.layers().contains(tip_content),
                    "tooltip content must open after dwell delay"
                );
                let _ = self.ui.dispatch(InputEvent::PointerLeave {
                    id: PointerId::Mouse,
                });
                let _ = self.pump_and_audit(STEP, "tooltip leave");
                assert!(
                    !self.ui.tree.layers().contains(tip_content),
                    "tooltip content must close after pointer leave"
                );
                self.report.tooltip_cycles += 1;
            }
            1 => {
                // Press hold_button, verify active continuous wake lease, then cancel or complete.
                let hold_trigger = node(&self.ui, "hold_trigger");
                let hold_pt = center(&self.ui, hold_trigger);
                assert_hit_target(&self.ui, hold_trigger, hold_pt, "hold_button press");

                let has_hold_lease = |ui: &FretTester| {
                    ui.tree.wake_leases(ui.root()).any(|lease| {
                        lease.lease().reason() == WakeReason::Controller
                            && lease.lease().demand() == WakeDemand::ContinuousFrame
                    })
                };

                let _ = self.ui.dispatch(
                    PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, hold_pt),
                );
                let _ = self.pump_and_audit(Duration::from_millis(48), "hold active");
                assert!(
                    has_hold_lease(&self.ui),
                    "active hold_button must hold a ContinuousFrame Controller wake lease"
                );
                assert_eq!(count_action(&mut self.ui, "chaos.held"), 0);

                if mode & 0x08 == 0 {
                    let _ = self.ui.dispatch(InputEvent::PointerCancel {
                        id: PointerId::Mouse,
                    });
                    let _ = self.pump_and_audit(STEP, "hold cancelled");
                    assert_eq!(
                        count_action(&mut self.ui, "chaos.held"),
                        0,
                        "cancelled hold_button must not emit held action"
                    );
                    assert!(
                        !has_hold_lease(&self.ui),
                        "cancelled hold_button must release its Controller wake lease"
                    );
                    assert_no_leaked_captures(&self.ui, "hold cancel");
                    self.report.hold_cancels += 1;
                } else {
                    let _ = self.pump_and_audit(Duration::from_millis(96), "hold complete");
                    let _ = self.ui.dispatch(
                        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, hold_pt),
                    );
                    let _ = self.pump_and_audit(STEP, "hold release");
                    assert_eq!(
                        count_action(&mut self.ui, "chaos.held"),
                        1,
                        "completed hold_button must emit chaos.held action"
                    );
                    assert!(
                        !has_hold_lease(&self.ui),
                        "completed hold_button must release its Controller wake lease"
                    );
                    assert_no_leaked_captures(&self.ui, "hold complete");
                    self.report.hold_completions += 1;
                }
            }
            _ => {
                // Toggle switch to launch spring + ease transitions without waiting for completion.
                let trigger = node(&self.ui, "toggle_track");
                let sw_pt = center(&self.ui, trigger);
                assert_hit_target(&self.ui, trigger, sw_pt, "switch motion launch");
                let before = self
                    .ui
                    .tree
                    .pseudo_state(trigger)
                    .contains(PseudoState::CHECKED);
                dispatch_click_point(&mut self.ui, PointerId::Mouse, sw_pt);
                let _ = self.pump_and_audit(Duration::from_millis(8), "transition start");
                let after = self
                    .ui
                    .tree
                    .pseudo_state(trigger)
                    .contains(PseudoState::CHECKED);
                assert_ne!(after, before, "switch click must flip checked state");
            }
        }
    }

    fn run_viewport_and_scroll_chaos(&mut self, mode: u8) {
        let scroller = node(&self.ui, "scroller");
        let pt = center(&self.ui, scroller);
        assert_hit_target(&self.ui, scroller, pt, "scroll_view wheel");

        let before = self.ui.tree.scroll_offset(scroller);
        let limit = self.ui.tree.scroll_limit(scroller);
        assert!(
            limit[1].is_finite() && limit[1] > 0.0,
            "scroll_view must have positive vertical scroll range: {limit:?}"
        );
        // Always scroll in a direction that has remaining scroll room so offset delta is observable.
        let want_down = mode & 1 == 0;
        let dy = if want_down {
            if before[1] < limit[1] - 1.0 {
                48.0
            } else {
                -48.0
            }
        } else if before[1] > 1.0 {
            -36.0
        } else {
            36.0
        };
        let _ = self.ui.dispatch(
            PointerPhase::Wheel([0.0, dy], Modifiers::default()).at(PointerId::Mouse, pt),
        );
        let _ = self.pump_and_audit(STEP, "scroll wheel");
        let after = self.ui.tree.scroll_offset(scroller);
        assert!(
            (after[1] - before[1]).abs() > 0.1,
            "scroll_view wheel did not change vertical scroll offset (before={before:?}, after={after:?}, limit={limit:?}, dy={dy})"
        );
        self.report.scroll_changes += 1;

        let mut env_changed = false;
        if mode & 2 != 0 {
            let width = 320.0 + f32::from(mode % 96);
            let height = 240.0 + f32::from((mode >> 2) % 80);
            self.ui.set_viewport(ViewportMetrics::new([width, height]));
            env_changed = true;
        }
        if mode & 4 != 0 {
            let rtl = mode & 8 != 0;
            let reduced_motion = mode & 16 != 0;
            let locale = if rtl { Some("ar") } else { Some("en") };
            self.ui
                .store
                .set_system_locale(locale, document_direction(locale));
            let mut env = SurfaceEnvironment::new(
                self.ui.viewport(),
                self.ui.scale_factor(),
                self.ui.scale_factor(),
            );
            env.reduced_motion = Some(reduced_motion);
            self.ui
                .store
                .set_surface_metrics(&self.ui.tree, self.ui.root(), env);
            self.ui.tree.set_reduced_motion(reduced_motion);
            env_changed = true;
        }
        if env_changed {
            let _ = self.pump_and_audit(STEP, "viewport/env chaos");
        }
    }
}

/// Runs bounded universal stateful UI invariants (quiescence, rapid-toggle bursts, mid-gesture
/// interrupts, and finite geometry/transform checks) driven by arbitrary fuzz bytes.
pub fn stateful_ui_invariants(input: &[u8]) -> Option<StatefulInvariantsReport> {
    if input.is_empty() || input.len() > MAX_INPUT_BYTES {
        return None;
    }

    let ops = decode_invariant_ops(input);
    let mut harness = ChaosHarness::new();

    for op in ops {
        match op {
            InvariantOp::Frame => {
                let _ = harness.pump_and_audit(STEP, "frame op");
            }
            InvariantOp::RapidToggleBurst { target } => {
                harness.run_rapid_toggle_burst(target);
            }
            InvariantOp::MidGestureInterrupt {
                target,
                interrupt,
                touch,
            } => {
                harness.run_mid_gesture_interrupt(target, interrupt, touch);
            }
            InvariantOp::StartTimersAndMotion { mode } => {
                harness.run_timers_and_motion(mode);
            }
            InvariantOp::ViewportAndScrollChaos { mode } => {
                harness.run_viewport_and_scroll_chaos(mode);
            }
            InvariantOp::SettleAndCheckQuiescence => {
                harness.settle_and_check_quiescence();
            }
            InvariantOp::CheckGeometrySanity => {
                harness.audit_if_changed(true);
            }
        }
        harness.audit_if_changed(false);
        harness.report.ops_executed += 1;
    }

    // Mandatory post-sequence quiescence & geometry sanity gate.
    harness.settle_and_check_quiescence();
    harness.audit_if_changed(false);

    Some(harness.report)
}
