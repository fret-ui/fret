//! Pillar 3 — HostInputOracle (Plan 94 Part 1, Audit-Hardened):
//! 1. Platform degradation matrix (`CursorGrab::Lock -> false` fallback to `Warp`) across DPI
//!    scales `[1.0, 1.25, 1.5, 2.0]` and window sizes wired through the full pointer-lock
//!    capture/hide-cursor/owner/unlock lifecycle onto a live `drag_number` widget.
//! 2. Sub-1px fractional wheel accumulation (rejecting integer truncation) & immediate IME
//!    empty-preedit/discard/blur verification via `UiTree::ime_composing_for_seat`.
//! 3. Scroll-offset containment matrix (`0%`, `panel_half_visible`, `1px_before_exit`, true
//!    `50%` (`max_scroll * 0.5`), `1px_past_exit`, `100%`) across DPI `[1.0, 1.5, 2.0]` for local
//!    modals and popovers verifying per-channel DrawList quads/scrims/blurs, hit-testing, and
//!    retained AccessKit IDs (including child button deletion in `accesskit_consumer::Tree`).

use std::time::{Duration, Instant};

use accesskit::TreeId;
use accesskit_consumer::{NodeRef, Tree as AccessConsumerTree, TreeChangeHandler};
use fret_base::BaseRuntime;
use fret_core::{
    ActionId, FocusMode, InputDeviceId, InputEvent, KeyCode, KeyStroke, LockOwner, Modifiers,
    NodeId, NodeKind, NodeStyle, PointerButton, PointerId, SeatId, UiTree,
    behaviors::{Layer, LayerKind, OpenPresentation, PortalClip, PortalModal},
    input::{PointerPhase, ScrollPhase},
    layout::{FlexDirection, LayoutPass, Length, Overflow, Position, ViewportMetrics},
    paint::{PaintCache, extract_draw_list_unobserved},
    semantics::{SemanticsFlags, SemanticsNode, SemanticsRole},
    text::{TextLayoutCache, Utf16Range},
};
use fret_data::{DataStore, frame::SurfaceFrameInput, parse_blueprint, patch::MountedBlueprint};
use fret_host::{
    ContinuousGrab, ContinuousGrabMode, CursorGrab,
    a11y::{Accessibility, GraftTarget},
    driver_core::TrackpadStream,
    session::{HostedSurface, SurfaceCoordinates},
};
use fret_render::{Affine2d, Color, DrawCmd, DrawList, PixelSnap, Rect};

const DPI_FACTORS: &[f64] = &[1.0, 1.25, 1.5, 2.0];
const LOGICAL_WINDOWS: &[[f64; 2]] = &[
    [480.0, 320.0],
    [800.0, 600.0],
    [1280.0, 720.0],
    [1920.0, 1080.0],
];

fn mount_drag_number_surface(
    logical: [f64; 2],
    dpi: f64,
    hide_scrub_cursor: bool,
) -> (HostedSurface, MountedBlueprint, NodeId, NodeId, NodeId) {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut controls = BaseRuntime::default();
    let source = format!(
        r#"@fret(1)
export component Scene() {{
    state exposure: Number = 100.0
    col(w: 100%, h: 100%, pad: 80dp) {{
        drag_number &scrub(
            key: "scrub",
            value <=> exposure,
            minimum: -100000.0,
            maximum: 100000.0,
            step: 1.0,
            drag_speed: 1.0,
            scrub_input: true,
            hide_scrub_cursor: {hide_scrub_cursor},
        ) {{
            row(gap: 4dp) {{
                frame &handle(key: "handle", w: 48dp, h: 28dp, a11y_label: "Scrub") @wire(headless::DragNumber::Handle) as part handle
                text_input &editor(key: "editor", w: 120dp, h: 28dp, a11y_label: "Exposure") @wire(headless::DragNumber::Input) as part input
            }}
        }}
    }}
}}
"#
    );
    let mut mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(&source).unwrap(),
            "Scene",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let scrub = tree.find_by_key(root, "scrub").unwrap();
    let handle = tree.find_by_key(root, "handle").unwrap();
    let editor = tree.find_by_key(root, "editor").unwrap();
    let mut text = TextLayoutCache::new();
    let mut ui = HostedSurface::new(tree, store, controls, root);
    ui.step(
        SurfaceFrameInput::new(
            root,
            ViewportMetrics::new([logical[0] as f32, logical[1] as f32]),
            dpi as f32,
            0.0,
        ),
        &mut text,
        [&mut mount],
    )
    .unwrap();
    (ui, mount, scrub, handle, editor)
}

fn drag_number_value(ui: &HostedSurface, scrub: NodeId) -> f64 {
    let control = ui.controls.control(scrub).unwrap();
    ui.controls
        .state(control)
        .unwrap()
        .accepted_value()
        .as_f64()
        .unwrap()
}

fn drag_number_live_value(ui: &HostedSurface, scrub: NodeId, editor: NodeId) -> f64 {
    ui.tree
        .text_edit(editor)
        .and_then(|edit| edit.draft().trim().parse::<f64>().ok())
        .unwrap_or_else(|| drag_number_value(ui, scrub))
}

/// Host pointer-lock lifecycle seam exercising the exact `apply_input_lock` / `PointerLock` /
/// `ContinuousGrab` contract with stubbed platform `grab` and `warp_cursor` callbacks.
struct HostLockSeam {
    grab: ContinuousGrab,
    owner: LockOwner,
    cursor_visible: bool,
    grab_calls: Vec<CursorGrab>,
    warps: Vec<[f64; 2]>,
    allow_native_lock: bool,
    allow_warp: bool,
}

impl HostLockSeam {
    fn windows_degraded() -> Self {
        Self {
            grab: ContinuousGrab::new(),
            owner: LockOwner::None,
            cursor_visible: true,
            grab_calls: Vec::new(),
            warps: Vec::new(),
            allow_native_lock: false,
            allow_warp: true,
        }
    }

    fn apply_lock_request(
        &mut self,
        tree: &UiTree,
        request: Option<bool>,
        origin: Option<[f64; 2]>,
        bounds: [f64; 2],
    ) -> bool {
        let Some(lock) = request else {
            return true;
        };
        if !lock {
            if self.owner == LockOwner::FretWidget || self.grab.is_active() {
                let grab_calls = &mut self.grab_calls;
                let warps = &mut self.warps;
                let allow_warp = self.allow_warp;
                let _ = self.grab.end(
                    |mode| {
                        grab_calls.push(mode);
                        true
                    },
                    |point| {
                        if allow_warp {
                            warps.push(point);
                            true
                        } else {
                            false
                        }
                    },
                );
                self.owner = LockOwner::None;
                self.cursor_visible = true;
            }
            return true;
        }
        let captured = tree
            .pointer_capture_for_device(InputDeviceId::DEFAULT, PointerId::Mouse)
            .is_some_and(|capture| capture.pointer_lock);
        let hide_cursor = !captured
            || tree.pointer_lock_hides_cursor_for_device(InputDeviceId::DEFAULT, PointerId::Mouse);
        let allow_native_lock = self.allow_native_lock;
        let allow_warp = self.allow_warp;
        let grab_calls = &mut self.grab_calls;
        let warps = &mut self.warps;
        let mode = self.grab.begin(
            origin,
            bounds,
            |mode| {
                grab_calls.push(mode);
                if mode == CursorGrab::Lock {
                    allow_native_lock
                } else {
                    true
                }
            },
            |point| {
                if allow_warp {
                    warps.push(point);
                    true
                } else {
                    false
                }
            },
        );
        let acquired = mode != ContinuousGrabMode::Inactive;
        if acquired {
            self.owner = LockOwner::FretWidget;
            self.cursor_visible = !hide_cursor;
        }
        acquired
    }

    fn on_cursor_moved(&mut self, position: [f64; 2]) -> Option<[f64; 2]> {
        let allow_warp = self.allow_warp;
        let warps = &mut self.warps;
        self.grab.on_cursor_moved(position, |point| {
            if allow_warp {
                warps.push(point);
                true
            } else {
                false
            }
        })
    }
}

#[test]
fn windows_warp_fallback_matrix_across_dpi_and_window_sizes() {
    for &dpi in DPI_FACTORS {
        for &logical in LOGICAL_WINDOWS {
            let phys = [
                (logical[0] * dpi).round() as u32,
                (logical[1] * dpi).round() as u32,
            ];
            let coords = SurfaceCoordinates::new(phys, dpi, 1.0);
            let bounds = [f64::from(phys[0]), f64::from(phys[1])];
            let expected_anchor = [(bounds[0] * 0.5).round(), (bounds[1] * 0.5).round()];
            let margin = 32.0_f64.min(bounds[0].min(bounds[1]) * 0.25);

            // 1) Non-edge press through the full host pointer-lock lifecycle:
            //    - DragNumber requests `Some(true)` lock with `pointer_capture.pointer_lock == true`
            //      and `pointer_lock_hides_cursor == true`;
            //    - Platform probes `CursorGrab::Lock` (fails) -> `CursorGrab::Confine` (succeeds)
            //      -> in-place warp probe at exact `origin` (0px Frame 0 jump);
            //    - >= 6 continuous edge wraps (including in-flight pre-warp micro-moves!) forward
            //      every physical delta through DPI scaling to live `drag_number` monotonically;
            //    - Release / Escape / Blur emit `Some(false)` unlock, release grab, restore
            //      `cursor_visible == true`, clear `owner == LockOwner::None`, and restore exact `origin`.
            for end_kind in ["release", "escape", "blur"] {
                let (mut ui, _mount, scrub, handle, editor) =
                    mount_drag_number_surface(logical, dpi, true);
                let handle_bounds = ui.tree.bounds(handle).unwrap();
                let press_logical = [
                    f64::from(handle_bounds.x + handle_bounds.width * 0.5),
                    f64::from(handle_bounds.y + handle_bounds.height * 0.5),
                ];
                let origin = [press_logical[0] * dpi, press_logical[1] * dpi];
                assert!(
                    origin[0] > margin
                        && origin[0] < bounds[0] - margin
                        && origin[1] > margin
                        && origin[1] < bounds[1] - margin,
                    "dpi={dpi} logical={logical:?}: test origin {origin:?} must be interior"
                );

                let pt_f32 = [press_logical[0] as f32, press_logical[1] as f32];
                ui.controls.dispatch(
                    &mut ui.tree,
                    &mut ui.store,
                    ui.root,
                    PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, pt_f32),
                    Default::default(),
                );
                let down_resp = ui.controls.dispatch(
                    &mut ui.tree,
                    &mut ui.store,
                    ui.root,
                    PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt_f32),
                    Default::default(),
                );
                assert_eq!(down_resp.pointer_lock, None);

                let mut virtual_logical = [pt_f32[0] + 10.0, pt_f32[1]];
                let move_resp = ui.controls.dispatch(
                    &mut ui.tree,
                    &mut ui.store,
                    ui.root,
                    PointerPhase::Move([10.0, 0.0]).at(PointerId::Mouse, virtual_logical),
                    Default::default(),
                );
                let lock_req = move_resp
                    .pointer_lock
                    .or_else(|| ui.tree.take_pointer_lock_request());
                assert_eq!(
                    lock_req,
                    Some(true),
                    "dpi={dpi} logical={logical:?}: DragNumber scrub must request Some(true) pointer lock"
                );
                assert!(
                    ui.tree
                        .pointer_capture_for_device(InputDeviceId::DEFAULT, PointerId::Mouse)
                        .is_some_and(|cap| cap.pointer_lock),
                    "pointer capture must carry pointer_lock == true"
                );
                assert!(
                    ui.tree.pointer_lock_hides_cursor_for_device(
                        InputDeviceId::DEFAULT,
                        PointerId::Mouse
                    ),
                    "hide_scrub_cursor: true must request hidden cursor"
                );

                let initial_val = drag_number_value(&ui, scrub);
                let post_slop_val = drag_number_live_value(&ui, scrub, editor);
                assert!(post_slop_val >= initial_val);

                let mut host = HostLockSeam::windows_degraded();
                assert!(host.apply_lock_request(&ui.tree, lock_req, Some(origin), bounds));
                assert_eq!(
                    host.grab.mode(),
                    ContinuousGrabMode::Warp {
                        anchor: expected_anchor,
                        pending_warp: None,
                    },
                    "dpi={dpi} logical={logical:?}"
                );
                assert_eq!(host.owner, LockOwner::FretWidget);
                assert!(!host.cursor_visible, "locked scrub must hide host cursor");
                assert_eq!(
                    host.grab_calls,
                    vec![CursorGrab::Lock, CursorGrab::Confine],
                    "Windows degradation must probe Lock then Confine"
                );
                assert_eq!(
                    host.warps,
                    vec![origin],
                    "Frame 0 non-edge press must probe in-place at exact press origin (0px jump)"
                );
                assert_eq!(host.grab.on_device_motion([42.0, -7.0]), None);
                assert_eq!(host.on_cursor_moved(origin), None);

                let step_px = (bounds[0] * 0.22).max(24.0).round();
                let mut cursor = origin;
                let mut expected_total_dx = 0.0_f64;
                let mut actual_total_dx = 0.0_f64;
                let mut wrap_count = 0usize;
                let mut prev_val = post_slop_val;

                let mut forward_delta = |ui: &mut HostedSurface, phys_dx: f64| {
                    let logical_dx = (phys_dx / coords.scale()) as f32;
                    virtual_logical[0] += logical_dx;
                    ui.controls.dispatch(
                        &mut ui.tree,
                        &mut ui.store,
                        ui.root,
                        PointerPhase::Move([logical_dx, 0.0]).at(PointerId::Mouse, virtual_logical),
                        Default::default(),
                    );
                    let val = drag_number_live_value(ui, scrub, editor);
                    assert!(
                        val >= prev_val,
                        "dpi={dpi} logical={logical:?}: DragNumber regressed from {prev_val} to {val}"
                    );
                    prev_val = val;
                };

                while wrap_count < 6 {
                    let target_x = (cursor[0] + step_px).min(bounds[0] - margin * 0.5);
                    let real_dx = target_x - cursor[0];
                    cursor[0] = target_x;
                    let warps_before = host.warps.len();
                    let delta = host
                        .on_cursor_moved(cursor)
                        .expect("monotonic real motion must emit delta");
                    assert!(
                        delta[0] > 0.0 && (delta[0] - real_dx).abs() <= 1e-6 && delta[1] == 0.0,
                        "dpi={dpi} logical={logical:?}: unexpected delta {delta:?} vs {real_dx}"
                    );
                    expected_total_dx += real_dx;
                    actual_total_dx += delta[0];
                    forward_delta(&mut ui, delta[0]);

                    if host.warps.len() > warps_before {
                        wrap_count += 1;
                        let anchor = *host.warps.last().unwrap();
                        assert_eq!(anchor, expected_anchor);

                        // In-flight pre-warp micro-move must ALSO reach the live DragNumber widget
                        // without spiking or breaking warp-echo suppression.
                        let micro_x = (cursor[0] + 2.0).min(bounds[0] - 1.0);
                        let micro_dx = micro_x - cursor[0];
                        if micro_dx > 0.0 {
                            let pre = host
                                .on_cursor_moved([micro_x, cursor[1]])
                                .expect("in-flight pre-warp move");
                            assert!(
                                (pre[0] - micro_dx).abs() <= 1e-6 && pre[1] == 0.0,
                                "pre-warp spike: {pre:?} vs {micro_dx}"
                            );
                            expected_total_dx += micro_dx;
                            actual_total_dx += pre[0];
                            forward_delta(&mut ui, pre[0]);
                        }

                        // Synthetic warp echo (exact anchor and ±0.5px tolerance jitter) suppressed.
                        let echo = if wrap_count.is_multiple_of(2) {
                            [anchor[0] + 0.5, anchor[1] - 0.5]
                        } else {
                            anchor
                        };
                        assert_eq!(
                            host.on_cursor_moved(echo),
                            None,
                            "dpi={dpi} logical={logical:?}: warp echo at {echo:?} must emit None"
                        );
                        cursor = echo;
                    }
                }

                assert!(wrap_count >= 6);
                assert!(
                    (actual_total_dx - expected_total_dx).abs() <= 1e-6,
                    "dpi={dpi} logical={logical:?}: accumulated {actual_total_dx} != expected {expected_total_dx}"
                );
                let expected_logical_advance = (expected_total_dx / coords.scale()).round();
                assert!(
                    (prev_val - post_slop_val - expected_logical_advance).abs() <= 2.0,
                    "dpi={dpi} logical={logical:?}: DragNumber logical value advance {} did not track expected {expected_logical_advance}",
                    prev_val - post_slop_val
                );

                // End via release, Escape, or window focus blur — all three must drive real unlock.
                let end_resp = match end_kind {
                    "release" => {
                        let resp = ui.controls.dispatch(
                            &mut ui.tree,
                            &mut ui.store,
                            ui.root,
                            PointerPhase::Up(PointerButton::Primary)
                                .at(PointerId::Mouse, virtual_logical),
                            Default::default(),
                        );
                        assert!(drag_number_live_value(&ui, scrub, editor) > initial_val);
                        resp
                    }
                    "escape" => {
                        let resp = ui.controls.dispatch(
                            &mut ui.tree,
                            &mut ui.store,
                            ui.root,
                            InputEvent::KeyDown {
                                stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
                                repeat: false,
                            },
                            Default::default(),
                        );
                        assert_eq!(
                            drag_number_live_value(&ui, scrub, editor),
                            initial_val,
                            "Escape must revert scrub back to initial value"
                        );
                        resp
                    }
                    "blur" => {
                        ui.tree.clear_focus_for_seat(SeatId::PRIMARY);
                        ui.controls.dispatch(
                            &mut ui.tree,
                            &mut ui.store,
                            ui.root,
                            InputEvent::PointerCancel {
                                id: PointerId::Mouse,
                            },
                            Default::default(),
                        )
                    }
                    _ => unreachable!(),
                };
                let unlock_req = end_resp
                    .pointer_lock
                    .or_else(|| ui.tree.take_pointer_lock_request());
                assert_eq!(
                    unlock_req,
                    Some(false),
                    "dpi={dpi} logical={logical:?} end={end_kind}: ending scrub must emit Some(false) unlock"
                );
                assert!(
                    ui.tree
                        .pointer_capture_for_device(InputDeviceId::DEFAULT, PointerId::Mouse)
                        .is_none(),
                    "ending scrub must clear pointer capture"
                );
                assert!(host.apply_lock_request(&ui.tree, unlock_req, None, bounds));
                assert_eq!(host.owner, LockOwner::None);
                assert!(host.cursor_visible, "unlock must restore cursor visibility");
                assert_eq!(host.grab_calls.last().copied(), Some(CursorGrab::Release));
                assert_eq!(host.warps.last().copied(), Some(origin));
                assert!(!host.grab.is_active());
            }

            // 2) Near-edge press on all 4 edges must warp immediately to anchor on Frame 0,
            //    suppress echo at anchor, emit clean first delta, and restore exact edge origin.
            let near_edges = [
                ("left", [margin * 0.5, bounds[1] * 0.5]),
                ("right", [bounds[0] - margin * 0.5, bounds[1] * 0.5]),
                ("top", [bounds[0] * 0.5, margin * 0.5]),
                ("bottom", [bounds[0] * 0.5, bounds[1] - margin * 0.5]),
            ];
            for (edge_name, edge_origin) in near_edges {
                let mut grab = ContinuousGrab::new();
                let mut warps = Vec::new();
                let mode = grab.begin(
                    Some(edge_origin),
                    bounds,
                    |m| m != CursorGrab::Lock,
                    |p| {
                        warps.push(p);
                        true
                    },
                );
                assert_eq!(
                    mode,
                    ContinuousGrabMode::Warp {
                        anchor: expected_anchor,
                        pending_warp: Some(expected_anchor),
                    },
                    "dpi={dpi} logical={logical:?} edge={edge_name}"
                );
                assert_eq!(warps, vec![expected_anchor]);
                assert_eq!(
                    grab.on_cursor_moved(expected_anchor, |p| {
                        warps.push(p);
                        true
                    }),
                    None
                );
                assert_eq!(
                    grab.on_cursor_moved(
                        [expected_anchor[0] - 12.5, expected_anchor[1] + 3.0],
                        |p| {
                            warps.push(p);
                            true
                        }
                    ),
                    Some([-12.5, 3.0])
                );
                assert_eq!(
                    grab.end(
                        |_| true,
                        |p| {
                            warps.push(p);
                            true
                        }
                    ),
                    Some(edge_origin)
                );
                assert_eq!(warps.last().copied(), Some(edge_origin));
            }
        }
    }

    // 3) Verify `hide_scrub_cursor: false` preserves cursor visibility through the same lock seam.
    let (mut ui, _mount, _scrub, handle, _editor) =
        mount_drag_number_surface([800.0, 600.0], 1.5, false);
    let hb = ui.tree.bounds(handle).unwrap();
    let pt = [hb.x + hb.width * 0.5, hb.y + hb.height * 0.5];
    ui.controls.dispatch(
        &mut ui.tree,
        &mut ui.store,
        ui.root,
        PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, pt),
        Default::default(),
    );
    ui.controls.dispatch(
        &mut ui.tree,
        &mut ui.store,
        ui.root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
        Default::default(),
    );
    let resp = ui.controls.dispatch(
        &mut ui.tree,
        &mut ui.store,
        ui.root,
        PointerPhase::Move([10.0, 0.0]).at(PointerId::Mouse, [pt[0] + 10.0, pt[1]]),
        Default::default(),
    );
    let lock_req = resp
        .pointer_lock
        .or_else(|| ui.tree.take_pointer_lock_request());
    assert_eq!(lock_req, Some(true));
    assert!(
        !ui.tree
            .pointer_lock_hides_cursor_for_device(InputDeviceId::DEFAULT, PointerId::Mouse)
    );
    let mut host = HostLockSeam::windows_degraded();
    assert!(host.apply_lock_request(
        &ui.tree,
        lock_req,
        Some([f64::from(pt[0]) * 1.5, f64::from(pt[1]) * 1.5]),
        [1200.0, 900.0]
    ));
    assert!(
        host.cursor_visible,
        "hide_scrub_cursor: false must keep cursor visible during lock"
    );
}

#[test]
fn fractional_wheel_and_ime_preedit_cancel_or_blur_remain_clean_across_dpi() {
    for &dpi in DPI_FACTORS {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut controls = BaseRuntime::default();
        let source = r#"@fret(1)
export component Scene() {
    col(w: 100%, h: 100%) {
        scroll_view &scroller(key: "scroller", w: 300dp, h: 160dp, axis: .y) {
            col(w: 300dp, h: 640dp, pad: 12dp) {
                text_input &editor(key: "editor", w: 200dp, h: 32dp, a11y_label: "Notes")
            }
        }
    }
}
"#;
        let mount = controls
            .mount(
                &mut tree,
                &mut store,
                parse_blueprint(source).unwrap(),
                "Scene",
                Default::default(),
            )
            .unwrap();
        let root = mount.root();
        let scroller = tree.find_by_key(root, "scroller").unwrap();
        let editor = tree.find_by_key(root, "editor").unwrap();
        tree.set_reduced_motion(true);
        let mut text = TextLayoutCache::new();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([320.0, 200.0])).with_text(&mut text, dpi as f32),
        );

        // Sub-1px fractional trackpad/wheel sequence: explicitly rejects integer truncation
        // (each individual delta is < 1.0px, yet cumulative displacement must match exact sum).
        let mut stream = TrackpadStream::default();
        let t0 = Instant::now();
        let point = [40.0_f32, 40.0_f32];
        let mut expected_y = 0.0_f32;
        for (idx, (phase, frac_dy)) in [
            (ScrollPhase::Started, 0.35_f32),
            (ScrollPhase::Moved, 0.35_f32),
            (ScrollPhase::Moved, 0.40_f32),
            (ScrollPhase::Moved, 0.25_f32),
            (ScrollPhase::Moved, 0.65_f32),
            (ScrollPhase::Ended, 0.0_f32),
        ]
        .into_iter()
        .enumerate()
        {
            let resolved = stream
                .phase(
                    phase,
                    [0.0, frac_dy],
                    point,
                    None,
                    t0 + Duration::from_millis((idx as u64) * 8),
                    |_| false,
                )
                .phase;
            let _ = tree.dispatch(
                root,
                PointerPhase::TrackpadScroll([0.0, frac_dy], Modifiers::default(), resolved)
                    .at(PointerId::Mouse, point),
                Default::default(),
            );
            expected_y += frac_dy;
            let y = tree.scroll_offset(scroller)[1];
            assert!(
                y.is_finite() && (y - expected_y).abs() <= 1e-4,
                "dpi={dpi} step={idx}: expected exact fractional scroll {expected_y}, got {y}"
            );
        }
        assert!(
            (tree.scroll_offset(scroller)[1] - 2.0).abs() <= 1e-4,
            "dpi={dpi}: cumulative sub-1px scroll must equal 2.0px"
        );

        // IME preedit + immediate empty-preedit cancel (verified BEFORE any manual discard!).
        assert!(tree.set_focus_in(root, editor));
        controls.dispatch(
            &mut tree,
            &mut store,
            root,
            InputEvent::TextCommit("base".into()),
            Default::default(),
        );
        assert_eq!(tree.text_edit(editor).unwrap().draft(), "base");
        assert!(!tree.ime_composing_for_seat(root, SeatId::PRIMARY));

        controls.dispatch(
            &mut tree,
            &mut store,
            root,
            InputEvent::ImePreedit {
                text: "nihon".into(),
                selection_utf16: Some(Utf16Range::new(0, 5)),
            },
            Default::default(),
        );
        assert!(
            tree.ime_composing_for_seat(root, SeatId::PRIMARY),
            "dpi={dpi}: active preedit must set ime_composing_for_seat"
        );
        controls.dispatch(
            &mut tree,
            &mut store,
            root,
            InputEvent::ImePreedit {
                text: "".into(),
                selection_utf16: None,
            },
            Default::default(),
        );
        assert!(
            !tree.ime_composing_for_seat(root, SeatId::PRIMARY),
            "dpi={dpi}: empty ImePreedit must immediately clear ime_composing_for_seat before any manual discard"
        );
        assert_eq!(tree.text_edit(editor).unwrap().draft(), "base");

        // Programmatic discard clears an active preedit without modifying draft.
        controls.dispatch(
            &mut tree,
            &mut store,
            root,
            InputEvent::ImePreedit {
                text: "discard".into(),
                selection_utf16: Some(Utf16Range::new(0, 7)),
            },
            Default::default(),
        );
        assert!(tree.ime_composing_for_seat(root, SeatId::PRIMARY));
        assert!(tree.discard_text_preedit(root, editor));
        assert!(!tree.ime_composing_for_seat(root, SeatId::PRIMARY));
        assert!(!tree.discard_text_preedit(root, editor));
        assert_eq!(tree.text_edit(editor).unwrap().draft(), "base");

        // Focus blur finalizes active composition cleanly without leaving a stale preedit.
        controls.dispatch(
            &mut tree,
            &mut store,
            root,
            InputEvent::ImePreedit {
                text: "temp".into(),
                selection_utf16: Some(Utf16Range::new(0, 4)),
            },
            Default::default(),
        );
        assert!(tree.ime_composing_for_seat(root, SeatId::PRIMARY));
        tree.clear_focus_for_seat(SeatId::PRIMARY);
        assert!(!tree.ime_composing_for_seat(root, SeatId::PRIMARY));
        assert!(!tree.discard_text_preedit(root, editor));
        assert_eq!(tree.text_edit(editor).unwrap().draft(), "basetemp");
    }
}

/// Walks every `DrawCmd` in `list` while tracking active transform and clip intersection stacks,
/// returning `(cmd_index, cmd, world_rect, effective_clipped_rect)` for `SdfQuad` & `BackdropBlur`.
fn painted_clipped_rects(
    list: &DrawList,
    scale: f32,
) -> Vec<(usize, &DrawCmd, Rect, Option<Rect>)> {
    let mut transforms = vec![Affine2d::IDENTITY];
    let mut clips: Vec<Rect> = Vec::new();
    let mut out = Vec::new();

    for (idx, cmd) in list.commands().iter().enumerate() {
        match cmd {
            DrawCmd::PushTransform(id) => {
                let [x, y, _, offset] = *list.transform(*id).unwrap();
                let affine =
                    Affine2d::from_cols([x[0], x[1]], [y[0], y[1]], [offset[0], offset[1]]);
                transforms.push(transforms.last().unwrap().compose(affine));
            }
            DrawCmd::PopTransform => {
                transforms.pop().unwrap();
            }
            DrawCmd::PushClip(shape) => {
                let world = *transforms.last().unwrap();
                let bounds = list
                    .resolve_clip(*shape, PixelSnap::new(scale, world))
                    .unwrap()
                    .coarse_bounds(world);
                let next = clips.last().map_or(bounds, |parent| {
                    parent.intersection(bounds).unwrap_or_default()
                });
                clips.push(next);
            }
            DrawCmd::PopClip => {
                clips.pop().unwrap();
            }
            DrawCmd::SdfQuad { bounds, .. } | DrawCmd::BackdropBlur { bounds, .. } => {
                let world = *transforms.last().unwrap();
                let world_rect = world.bounds(*bounds);
                let effective = match clips.last() {
                    Some(clip) => world_rect.intersection(*clip),
                    None => Some(world_rect),
                }
                .filter(|r| r.width > 0.0 && r.height > 0.0);
                out.push((idx, cmd, world_rect, effective));
            }
            _ => {}
        }
    }
    out
}

fn rect_contained_in(inner: Rect, outer: Rect, eps: f32) -> bool {
    inner.x >= outer.x - eps
        && inner.y >= outer.y - eps
        && inner.x + inner.width <= outer.x + outer.width + eps
        && inner.y + inner.height <= outer.y + outer.height + eps
}

#[test]
fn scroll_offset_containment_matrix_blocks_paint_hittest_and_accesskit_leaks() {
    let header_fill = Color::from_srgb8(32, 48, 72, 255);
    let footer_fill = Color::from_srgb8(40, 62, 52, 255);
    let panel_fill = Color::from_srgb8(24, 24, 30, 255);
    let overlay_fill = Color::from_srgb8(224, 118, 42, 255);
    let overlay_btn_fill = Color::from_srgb8(244, 198, 64, 255);
    let scrim_fill = Color::from_srgb8(14, 18, 36, 180);

    struct IgnoreChanges;
    impl TreeChangeHandler for IgnoreChanges {
        fn node_added(&mut self, _: &NodeRef) {}
        fn node_updated(&mut self, _: &NodeRef, _: &NodeRef) {}
        fn focus_moved(&mut self, _: Option<&NodeRef>, _: Option<&NodeRef>) {}
        fn node_removed(&mut self, _: &NodeRef) {}
    }

    for layer_kind in [LayerKind::Modal, LayerKind::Popover] {
        for &dpi in &[1.0_f32, 1.5, 2.0] {
            let mut tree = UiTree::new();
            tree.set_reduced_motion(true);
            let root = tree.spawn(
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(400.0);
                    s.height = Length::Px(440.0);
                    s.flex_direction = FlexDirection::Column;
                }),
            );
            // Header bar (y: 0..80) outside the enclosing scroll view.
            let header = tree
                .spawn_child(
                    root,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.width = Length::Px(400.0);
                        s.height = Length::Px(80.0);
                        s.flex_shrink = 0.0;
                        s.background = header_fill;
                    }),
                )
                .unwrap();
            tree.set_click_action(header, Some(ActionId(10)));

            // Enclosing ScrollView (y: 80..360, height 280).
            let scroller = tree
                .spawn_child(
                    root,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.width = Length::Px(400.0);
                        s.height = Length::Px(280.0);
                        s.flex_shrink = 0.0;
                        s.flex_direction = FlexDirection::Column;
                        s.clip_children = true;
                        s.overflow_y = Overflow::Scroll;
                    }),
                )
                .unwrap();

            // Local portal host panel inside scroll view (content y: 0..240).
            let panel = tree
                .spawn_child(
                    scroller,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.width = Length::Px(320.0);
                        s.height = Length::Px(240.0);
                        s.flex_shrink = 0.0;
                        s.background = panel_fill;
                    }),
                )
                .unwrap();
            // Spacer (520px) => total content 760px, viewport 280px => max_scroll = 480px.
            let _spacer = tree
                .spawn_child(
                    scroller,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.width = Length::Px(320.0);
                        s.height = Length::Px(520.0);
                        s.flex_shrink = 0.0;
                    }),
                )
                .unwrap();

            // Footer bar (y: 360..440) outside the enclosing scroll view.
            let footer = tree
                .spawn_child(
                    root,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.width = Length::Px(400.0);
                        s.height = Length::Px(80.0);
                        s.flex_shrink = 0.0;
                        s.background = footer_fill;
                    }),
                )
                .unwrap();
            tree.set_click_action(footer, Some(ActionId(30)));

            // Local modal or local popover anchored inside `panel` (height 240 so overlay reaches
            // the bottom of the panel for exact ±1 physical px clip-exit boundary testing).
            let overlay = tree
                .spawn_child(
                    panel,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.position = Position::Absolute;
                        s.width = Length::Px(280.0);
                        s.height = Length::Px(240.0);
                        s.background = overlay_fill;
                        s.backdrop_blur = if layer_kind == LayerKind::Popover {
                            8.0
                        } else {
                            0.0
                        };
                    }),
                )
                .unwrap();
            let mut overlay_sem = SemanticsNode::new(SemanticsRole::Dialog);
            overlay_sem.label = Some("Scoped Overlay".into());
            tree.node_mut(overlay)
                .unwrap()
                .set_semantics(Some(overlay_sem))
                .unwrap();

            let overlay_btn = tree
                .spawn_child(
                    overlay,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.width = Length::Px(120.0);
                        s.height = Length::Px(40.0);
                        s.background = overlay_btn_fill;
                        s.focus_mode = FocusMode::All;
                    }),
                )
                .unwrap();
            let mut btn_sem = SemanticsNode::new(SemanticsRole::Button);
            btn_sem.label = Some("Confirm Scoped".into());
            btn_sem.flags |= SemanticsFlags::FOCUSABLE;
            tree.node_mut(overlay_btn)
                .unwrap()
                .set_semantics(Some(btn_sem))
                .unwrap();
            tree.set_click_action(overlay_btn, Some(ActionId(20)));

            let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
            let host = tree
                .capture_portal_host(root, panel, PortalClip::Panel, PortalModal::Local)
                .unwrap();
            let layer = Layer::new(overlay, layer_kind).with(|layer| {
                if layer_kind == LayerKind::Modal {
                    layer.scrim_color = scrim_fill;
                    layer.backdrop_blur = 12.0;
                }
            });
            let _opening = tree
                .open_presentation(OpenPresentation::portal_panel(host, layer, seat))
                .unwrap();

            let mut text = TextLayoutCache::new();
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([400.0, 440.0])).with_text(&mut text, dpi),
            );
            let scroll_clip = tree.visual_bounds(scroller).unwrap();
            assert_eq!(scroll_clip, Rect::new(0.0, 80.0, 400.0, 280.0));
            assert!(tree.set_scroll_offset(scroller, [0.0, 10_000.0]));
            let max_scroll = tree.scroll_offset(scroller)[1];
            assert!(
                (max_scroll - 480.0).abs() <= 0.5,
                "expected max_scroll=480.0, got {max_scroll}"
            );
            assert!(tree.set_scroll_offset(scroller, [0.0, 0.0]));

            let one_phys_px = 1.0 / dpi;
            // Matrix covering 0%, panel-half-visible (120px), exact ±1 physical px around full
            // clip exit (240px = true 50% of max_scroll), and 100% scroll.
            struct ScrollCase {
                label: &'static str,
                scroll_y: f32,
                expect_panel_visible: bool,
                expect_btn_visible: bool,
                expect_published: bool,
            }
            let scroll_cases = [
                ScrollCase {
                    label: "0%",
                    scroll_y: 0.0,
                    expect_panel_visible: true,
                    expect_btn_visible: true,
                    expect_published: true,
                },
                ScrollCase {
                    label: "panel_half_visible",
                    scroll_y: 120.0,
                    expect_panel_visible: true,
                    expect_btn_visible: false,
                    expect_published: true,
                },
                ScrollCase {
                    label: "1px_before_exit",
                    scroll_y: 240.0 - one_phys_px,
                    expect_panel_visible: true,
                    expect_btn_visible: false,
                    expect_published: true,
                },
                ScrollCase {
                    label: "50%_max_scroll_exact_exit",
                    scroll_y: max_scroll * 0.5,
                    expect_panel_visible: false,
                    expect_btn_visible: false,
                    expect_published: false,
                },
                ScrollCase {
                    label: "1px_past_exit",
                    scroll_y: 240.0 + one_phys_px,
                    expect_panel_visible: false,
                    expect_btn_visible: false,
                    expect_published: false,
                },
                ScrollCase {
                    label: "100%",
                    scroll_y: max_scroll,
                    expect_panel_visible: false,
                    expect_btn_visible: false,
                    expect_published: false,
                },
            ];

            let mut paint_cache = PaintCache::new();
            let mut draw_list = DrawList::new();
            let mut bridge = Accessibility::default();
            bridge.set_active(true);
            let mut consumer: Option<AccessConsumerTree> = None;
            let mut saved_overlay_ak_id = None;
            let mut saved_btn_ak_id = None;

            for case in scroll_cases {
                let _ = tree.set_scroll_offset(scroller, [0.0, case.scroll_y]);
                assert!(
                    (tree.scroll_offset(scroller)[1] - case.scroll_y).abs() <= 0.5,
                    "{layer_kind:?} dpi={dpi} scroll={}: offset did not reach {}",
                    case.label,
                    case.scroll_y
                );
                tree.layout(
                    LayoutPass::new(ViewportMetrics::new([400.0, 440.0])).with_text(&mut text, dpi),
                );
                extract_draw_list_unobserved(
                    &tree,
                    root,
                    &mut text,
                    &mut paint_cache,
                    dpi,
                    &mut draw_list,
                );

                // 1) Per-channel DrawList containment (panel, button, scrim, backdrop blur).
                let mut panel_quads = 0usize;
                let mut button_quads = 0usize;
                let mut scrim_quads = 0usize;
                let mut blur_cmds = 0usize;

                for (cmd_idx, cmd, _world_rect, clipped) in painted_clipped_rects(&draw_list, dpi) {
                    let Some(visible_rect) = clipped else {
                        continue;
                    };
                    let channel = match cmd {
                        DrawCmd::BackdropBlur { .. } => {
                            blur_cmds += 1;
                            Some("backdrop_blur")
                        }
                        DrawCmd::SdfQuad { fill, .. } if *fill == overlay_fill => {
                            panel_quads += 1;
                            Some("panel_quad")
                        }
                        DrawCmd::SdfQuad { fill, .. } if *fill == overlay_btn_fill => {
                            button_quads += 1;
                            Some("button_quad")
                        }
                        DrawCmd::SdfQuad { fill, .. }
                            if *fill == scrim_fill && layer_kind == LayerKind::Modal =>
                        {
                            scrim_quads += 1;
                            Some("modal_scrim")
                        }
                        _ => None,
                    };
                    if let Some(channel_name) = channel {
                        assert!(
                            rect_contained_in(visible_rect, scroll_clip, 0.75),
                            "{layer_kind:?} dpi={dpi} scroll={} cmd#{cmd_idx} ({channel_name}): painted {visible_rect:?} leaked outside scroll clip {scroll_clip:?}",
                            case.label
                        );
                    }
                }

                if case.expect_panel_visible {
                    assert!(
                        panel_quads > 0,
                        "{layer_kind:?} dpi={dpi} scroll={}: expected visible panel_quad",
                        case.label
                    );
                    assert!(
                        blur_cmds > 0,
                        "{layer_kind:?} dpi={dpi} scroll={}: expected visible backdrop_blur",
                        case.label
                    );
                    if layer_kind == LayerKind::Modal {
                        assert!(
                            scrim_quads > 0,
                            "Modal dpi={dpi} scroll={}: expected visible modal_scrim",
                            case.label
                        );
                    }
                } else {
                    assert_eq!(
                        (panel_quads, button_quads, scrim_quads, blur_cmds),
                        (0, 0, 0, 0),
                        "{layer_kind:?} dpi={dpi} scroll={}: clipped-off overlay leaked DrawList channels",
                        case.label
                    );
                }
                if case.expect_btn_visible {
                    assert!(
                        button_quads > 0,
                        "{layer_kind:?} dpi={dpi} scroll={}: expected visible button_quad",
                        case.label
                    );
                } else {
                    assert_eq!(
                        button_quads, 0,
                        "{layer_kind:?} dpi={dpi} scroll={}: clipped-off overlay button leaked",
                        case.label
                    );
                }

                // 2) Hit-test containment outside scroll_clip and inside clipped regions.
                for outside_pt in [[40.0, 24.0], [200.0, 40.0], [40.0, 390.0], [200.0, 410.0]] {
                    let hit = tree.hit_test(root, outside_pt);
                    assert_ne!(hit, Some(overlay));
                    assert_ne!(hit, Some(overlay_btn));
                }
                assert_eq!(tree.hit_test(root, [40.0, 24.0]), Some(header));
                assert_eq!(tree.hit_test(root, [40.0, 390.0]), Some(footer));

                if !case.expect_panel_visible {
                    for sample_y in [81.0, 120.0, 220.0, 320.0] {
                        let hit = tree.hit_test(root, [60.0, sample_y]);
                        assert_ne!(hit, Some(overlay));
                        assert_ne!(hit, Some(overlay_btn));
                    }
                } else if case.label == "0%" || case.label == "panel_half_visible" {
                    let visible_hit = tree.hit_test(root, [160.0, 150.0]);
                    assert!(
                        visible_hit == Some(overlay) || visible_hit == Some(overlay_btn),
                        "{layer_kind:?} dpi={dpi} scroll={}: expected hit inside visible region, got {visible_hit:?}",
                        case.label
                    );
                }

                // 3) AccessKit containment & true deletion verification using retained IDs.
                let updates = bridge.update(
                    &tree,
                    root,
                    &mut text,
                    GraftTarget {
                        tree_id: TreeId::ROOT,
                        scale: f64::from(dpi),
                    },
                );
                let update = updates.into_iter().next().unwrap();
                let consumer_tree = match &mut consumer {
                    Some(tree) => {
                        tree.update_and_process_changes(update, &mut IgnoreChanges);
                        &*tree
                    }
                    None => consumer.insert(AccessConsumerTree::new(update, true)),
                };
                let scaled_clip = Rect::new(
                    scroll_clip.x * dpi,
                    scroll_clip.y * dpi,
                    scroll_clip.width * dpi,
                    scroll_clip.height * dpi,
                );

                if case.expect_published {
                    let ak_id = bridge.published_id(overlay).unwrap_or_else(|| {
                        panic!(
                            "{layer_kind:?} dpi={dpi} scroll={}: visible overlay missing from AccessKit",
                            case.label
                        )
                    });
                    saved_overlay_ak_id.get_or_insert(ak_id);
                    let ak_node = consumer_tree
                        .state()
                        .node_by_tree_local_id(ak_id, TreeId::ROOT)
                        .unwrap();
                    assert!(
                        ak_node.data().clips_children(),
                        "{layer_kind:?} dpi={dpi} scroll={}: panel-clipped local overlay must set clips_children",
                        case.label
                    );
                    let projected_box = ak_node.bounding_box().unwrap();
                    let projected = Rect::new(
                        projected_box.x0 as f32,
                        projected_box.y0 as f32,
                        (projected_box.x1 - projected_box.x0) as f32,
                        (projected_box.y1 - projected_box.y0) as f32,
                    );
                    assert!(
                        rect_contained_in(projected, scaled_clip, 1.5 * dpi),
                        "{layer_kind:?} dpi={dpi} scroll={}: AccessKit bounds {projected:?} leaked outside scaled scroll_clip {scaled_clip:?}",
                        case.label
                    );

                    if case.expect_btn_visible {
                        let btn_ak_id = bridge.published_id(overlay_btn).unwrap_or_else(|| {
                            panic!(
                                "{layer_kind:?} dpi={dpi} scroll={}: visible overlay child button missing from AccessKit",
                                case.label
                            )
                        });
                        saved_btn_ak_id.get_or_insert(btn_ak_id);
                        let btn_ak = consumer_tree
                            .state()
                            .node_by_tree_local_id(btn_ak_id, TreeId::ROOT)
                            .unwrap();
                        let bb = btn_ak.bounding_box().unwrap();
                        let btn_rect = Rect::new(
                            bb.x0 as f32,
                            bb.y0 as f32,
                            (bb.x1 - bb.x0) as f32,
                            (bb.y1 - bb.y0) as f32,
                        );
                        assert!(
                            rect_contained_in(btn_rect, scaled_clip, 1.5 * dpi),
                            "{layer_kind:?} dpi={dpi} scroll={}: child button AccessKit bounds {btn_rect:?} leaked outside {scaled_clip:?}",
                            case.label
                        );
                    }
                } else {
                    assert!(
                        bridge.published_id(overlay).is_none(),
                        "{layer_kind:?} dpi={dpi} scroll={}: clipped-off overlay must unpublish",
                        case.label
                    );
                    assert!(
                        bridge.published_id(overlay_btn).is_none(),
                        "{layer_kind:?} dpi={dpi} scroll={}: clipped-off overlay child must unpublish",
                        case.label
                    );
                    if let Some(old_overlay_id) = saved_overlay_ak_id {
                        assert!(
                            consumer_tree
                                .state()
                                .node_by_tree_local_id(old_overlay_id, TreeId::ROOT)
                                .is_none(),
                            "{layer_kind:?} dpi={dpi} scroll={}: stale overlay AccessKit node remained in consumer tree",
                            case.label
                        );
                    }
                    if let Some(old_btn_id) = saved_btn_ak_id {
                        assert!(
                            consumer_tree
                                .state()
                                .node_by_tree_local_id(old_btn_id, TreeId::ROOT)
                                .is_none(),
                            "{layer_kind:?} dpi={dpi} scroll={}: stale Confirm Scoped AccessKit node remained in consumer tree",
                            case.label
                        );
                    }
                }
            }
        }
    }
}
