//! Pillar 3 — HostInputOracle (Plan 94 Part 1):
//! 1. Platform degradation matrix (`CursorGrab::Lock -> false` fallback to `Warp`) across DPI
//!    scales `[1.0, 1.25, 1.5, 2.0]` and window sizes wired to a live `drag_number` widget.
//! 2. Fractional wheel / trackpad stream & IME preedit + cancel/blur degradation checks.
//! 3. Scroll-offset containment matrix (`0%`, `50%`, `100%` scroll) for local modals and popovers
//!    verifying zero DrawList quad/scrim/blur leaks, zero hit-test leaks, and zero AccessKit
//!    bounds/publication leaks outside enclosing scroll clip bounds.

use std::time::{Duration, Instant};

use accesskit::TreeId;
use accesskit_consumer::{NodeRef, Tree as AccessConsumerTree, TreeChangeHandler};
use fret_base::BaseRuntime;
use fret_core::{
    ActionId, FocusMode, InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, NodeKind, NodeStyle,
    PointerButton, PointerId, SeatId, UiTree,
    behaviors::{Layer, LayerKind, OpenPresentation, PortalClip, PortalModal},
    input::{PointerPhase, ScrollPhase},
    layout::{FlexDirection, LayoutPass, Length, Overflow, Position, ViewportMetrics},
    paint::{PaintCache, extract_draw_list_unobserved},
    semantics::{SemanticsFlags, SemanticsNode, SemanticsRole},
    text::TextLayoutCache,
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
) -> (HostedSurface, MountedBlueprint, NodeId, NodeId, NodeId) {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut controls = BaseRuntime::default();
    let source = r#"@fret(1)
export component Scene() {
    state exposure: Number = 100.0
    col(w: 100%, h: 100%, pad: 80dp) {
        drag_number &scrub(
            key: "scrub",
            value <=> exposure,
            minimum: -100000.0,
            maximum: 100000.0,
            step: 1.0,
            drag_speed: 1.0,
            scrub_input: true,
            hide_scrub_cursor: true,
        ) {
            row(gap: 4dp) {
                frame &handle(key: "handle", w: 48dp, h: 28dp, a11y_label: "Scrub") as part handle
                text_input &editor(key: "editor", w: 120dp, h: 28dp, a11y_label: "Exposure") as part input
            }
        }
    }
}
"#;
    let mut mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(source).unwrap(),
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

            // 1) Non-edge press: must probe in place (0px jump on Frame 0), never jump to center,
            //    accumulate exact monotonic deltas across >= 6 wraps with zero warp-echo spikes,
            //    and restore exact press origin on release / Escape / focus-blur.
            for end_kind in ["release", "escape", "blur"] {
                let (mut ui, _mount, scrub, handle, editor) =
                    mount_drag_number_surface(logical, dpi);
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

                // Initiate pointer press on the drag_number input and cross drag slop so
                // DragNumber starts scrubbing and requests pointer lock (`LockOwner::FretWidget`).
                let pt_f32 = [press_logical[0] as f32, press_logical[1] as f32];
                ui.controls.dispatch(
                    &mut ui.tree,
                    &mut ui.store,
                    ui.root,
                    PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, pt_f32),
                    Default::default(),
                );
                ui.controls.dispatch(
                    &mut ui.tree,
                    &mut ui.store,
                    ui.root,
                    PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt_f32),
                    Default::default(),
                );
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
                assert!(
                    lock_req.is_some(),
                    "dpi={dpi} logical={logical:?}: DragNumber scrub should request pointer lock"
                );
                let initial_val = drag_number_value(&ui, scrub);

                let mut grab = ContinuousGrab::new();
                let mut warps = Vec::new();
                let mut grab_calls = Vec::new();
                let mode = grab.begin(
                    Some(origin),
                    bounds,
                    |m| {
                        grab_calls.push(m);
                        // Simulate Windows CursorGrabMode::Locked -> NotSupported.
                        m != CursorGrab::Lock
                    },
                    |p| {
                        warps.push(p);
                        true
                    },
                );
                assert_eq!(
                    mode,
                    ContinuousGrabMode::Warp {
                        anchor: expected_anchor,
                        pending_warp: None,
                    },
                    "dpi={dpi} logical={logical:?}"
                );
                assert!(grab.is_warp());
                assert!(!grab.uses_device_motion());
                // Frame 0 non-edge invariant: probe in-place at exact press origin (0px jump).
                assert_eq!(
                    warps,
                    vec![origin],
                    "dpi={dpi} logical={logical:?}: Frame 0 non-edge press must never warp away from origin"
                );
                // Raw device motion must be suppressed in Warp mode.
                assert_eq!(grab.on_device_motion([42.0, -7.0]), None);
                // Same-coordinate probe echo must emit zero displacement.
                assert_eq!(
                    grab.on_cursor_moved(origin, |p| {
                        warps.push(p);
                        true
                    }),
                    None
                );

                // Drag continuously rightward across >= 6 full edge wraps.
                let step_px = (bounds[0] * 0.22).max(24.0).round();
                let mut cursor = origin;
                let mut expected_total_dx = 0.0_f64;
                let mut actual_total_dx = 0.0_f64;
                let mut wrap_count = 0usize;
                let mut prev_val = initial_val;

                while wrap_count < 6 {
                    let target_x = (cursor[0] + step_px).min(bounds[0] - margin * 0.5);
                    let real_dx = target_x - cursor[0];
                    cursor[0] = target_x;
                    let warps_before = warps.len();
                    let delta = grab
                        .on_cursor_moved(cursor, |p| {
                            warps.push(p);
                            true
                        })
                        .expect("monotonic real motion must emit delta");
                    assert!(
                        delta[0] > 0.0 && (delta[0] - real_dx).abs() <= 1e-6 && delta[1] == 0.0,
                        "dpi={dpi} logical={logical:?}: unexpected delta {delta:?} vs {real_dx}"
                    );
                    expected_total_dx += real_dx;
                    actual_total_dx += delta[0];

                    // Forward DPI-scaled logical delta into DragNumber.
                    let logical_dx = (delta[0] / coords.scale()) as f32;
                    virtual_logical[0] += logical_dx;
                    ui.controls.dispatch(
                        &mut ui.tree,
                        &mut ui.store,
                        ui.root,
                        PointerPhase::Move([logical_dx, 0.0]).at(PointerId::Mouse, virtual_logical),
                        Default::default(),
                    );
                    let val = drag_number_live_value(&ui, scrub, editor);
                    assert!(
                        val >= prev_val,
                        "dpi={dpi} logical={logical:?}: DragNumber regressed from {prev_val} to {val}"
                    );
                    prev_val = val;

                    if warps.len() > warps_before {
                        wrap_count += 1;
                        let anchor = *warps.last().unwrap();
                        assert_eq!(anchor, expected_anchor);

                        // In-flight pre-warp micro-move still near the right edge must emit tiny
                        // positive delta without spiking or cancelling warp-echo suppression.
                        let micro_x = (cursor[0] + 2.0).min(bounds[0] - 1.0);
                        let micro_dx = micro_x - cursor[0];
                        if micro_dx > 0.0 {
                            let pre = grab
                                .on_cursor_moved([micro_x, cursor[1]], |p| {
                                    warps.push(p);
                                    true
                                })
                                .expect("in-flight pre-warp move");
                            assert!(
                                (pre[0] - micro_dx).abs() <= 1e-6 && pre[1] == 0.0,
                                "pre-warp spike: {pre:?} vs {micro_dx}"
                            );
                            expected_total_dx += micro_dx;
                            actual_total_dx += pre[0];
                        }

                        // Synthetic warp echo (alternating exact anchor and ±1px tolerance jitter)
                        // MUST be suppressed completely.
                        let echo = if wrap_count.is_multiple_of(2) {
                            [anchor[0] + 0.5, anchor[1] - 0.5]
                        } else {
                            anchor
                        };
                        assert_eq!(
                            grab.on_cursor_moved(echo, |p| {
                                warps.push(p);
                                true
                            }),
                            None,
                            "dpi={dpi} logical={logical:?}: warp echo at {echo:?} must produce zero delta"
                        );
                        cursor = echo;
                    }
                }

                assert!(wrap_count >= 6);
                assert!(
                    (actual_total_dx - expected_total_dx).abs() <= 1e-6,
                    "dpi={dpi} logical={logical:?}: accumulated {actual_total_dx} != expected {expected_total_dx}"
                );
                assert!(
                    prev_val > initial_val,
                    "dpi={dpi} logical={logical:?}: scrubbed DragNumber should advance past {initial_val}, got {prev_val}"
                );

                // End via release, Escape, or window focus blur; all three must restore exact origin.
                match end_kind {
                    "release" => {
                        ui.controls.dispatch(
                            &mut ui.tree,
                            &mut ui.store,
                            ui.root,
                            PointerPhase::Up(PointerButton::Primary)
                                .at(PointerId::Mouse, virtual_logical),
                            Default::default(),
                        );
                        assert!(drag_number_live_value(&ui, scrub, editor) > initial_val);
                    }
                    "escape" => {
                        ui.controls.dispatch(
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
                            "Escape must cancel scrub back to initial value"
                        );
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
                        );
                    }
                    _ => unreachable!(),
                }

                let restored = grab.end(
                    |m| {
                        grab_calls.push(m);
                        true
                    },
                    |p| {
                        warps.push(p);
                        true
                    },
                );
                assert_eq!(
                    restored,
                    Some(origin),
                    "dpi={dpi} logical={logical:?} end={end_kind}: exact origin must be restored"
                );
                assert_eq!(warps.last().copied(), Some(origin));
                assert!(!grab.is_active());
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
                // Echo at anchor suppressed.
                assert_eq!(
                    grab.on_cursor_moved(expected_anchor, |p| {
                        warps.push(p);
                        true
                    }),
                    None
                );
                // First real motion from anchor emits exact delta.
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

        // Fractional trackpad/wheel sequence across DPI scales.
        let mut stream = TrackpadStream::default();
        let t0 = Instant::now();
        let point = [40.0_f32, 40.0_f32];
        let mut prev_y = 0.0_f32;
        for (idx, (phase, frac_dy)) in [
            (ScrollPhase::Started, 3.25_f32),
            (ScrollPhase::Moved, 7.5_f32),
            (ScrollPhase::Moved, 11.75_f32),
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
            let y = tree.scroll_offset(scroller)[1];
            assert!(y.is_finite() && y >= prev_y, "dpi={dpi}: scroll regressed");
            prev_y = y;
        }
        assert!(prev_y > 0.0, "dpi={dpi}: fractional scroll must advance");

        // IME preedit + cancel and IME preedit + blur must leave committed text uncorrupted.
        assert!(tree.set_focus_in(root, editor));
        controls.dispatch(
            &mut tree,
            &mut store,
            root,
            InputEvent::TextCommit("base".into()),
            Default::default(),
        );
        assert_eq!(tree.text_edit(editor).unwrap().draft(), "base");

        // Empty IME preedit clears composition text and leaves committed draft untouched.
        controls.dispatch(
            &mut tree,
            &mut store,
            root,
            InputEvent::ImePreedit {
                text: "nihon".into(),
                selection_utf16: Some(fret_core::text::Utf16Range::new(0, 5)),
            },
            Default::default(),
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
        let _ = tree.discard_text_preedit(root, editor);
        assert!(!tree.discard_text_preedit(root, editor));
        assert_eq!(tree.text_edit(editor).unwrap().draft(), "base");

        // Programmatic discard clears an active preedit without modifying draft.
        controls.dispatch(
            &mut tree,
            &mut store,
            root,
            InputEvent::ImePreedit {
                text: "discard".into(),
                selection_utf16: Some(fret_core::text::Utf16Range::new(0, 7)),
            },
            Default::default(),
        );
        assert!(tree.discard_text_preedit(root, editor));
        assert!(!tree.discard_text_preedit(root, editor));
        assert_eq!(tree.text_edit(editor).unwrap().draft(), "base");

        // Focus blur finalizes active composition cleanly without leaving a stale preedit.
        controls.dispatch(
            &mut tree,
            &mut store,
            root,
            InputEvent::ImePreedit {
                text: "temp".into(),
                selection_utf16: Some(fret_core::text::Utf16Range::new(0, 4)),
            },
            Default::default(),
        );
        tree.clear_focus_for_seat(SeatId::PRIMARY);
        assert!(!tree.discard_text_preedit(root, editor));
        assert_eq!(tree.text_edit(editor).unwrap().draft(), "basetemp");
    }
}

/// Walks every `DrawCmd` in `list` while tracking active transform and clip intersection stacks,
/// returning `(cmd, world_rect, effective_clipped_rect)` for every `SdfQuad` and `BackdropBlur`.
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
            // Tall trailing spacer so scroll range reaches >= 360px (scrolling panel completely off).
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

            // Local modal or local popover anchored inside `panel`.
            let overlay = tree
                .spawn_child(
                    panel,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.position = Position::Absolute;
                        s.width = Length::Px(280.0);
                        s.height = Length::Px(220.0);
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
                max_scroll >= 300.0,
                "expected tall scroll range to scroll panel fully offscreen, got {max_scroll}"
            );
            assert!(tree.set_scroll_offset(scroller, [0.0, 0.0]));

            // Matrix over 0%, 50% (straddling clip top), and 100% (completely scrolled offscreen).
            let scroll_cases = [
                ("0%", 0.0_f32, true),
                // 120px scrolls the 240px panel halfway past the top clip edge.
                ("50%", 120.0_f32, true),
                // 100% of max scroll (>= 300px) pushes the 240px panel completely out of scroll_clip.
                ("100%", max_scroll, false),
            ];

            let mut paint_cache = PaintCache::new();
            let mut draw_list = DrawList::new();
            let mut bridge = Accessibility::default();
            bridge.set_active(true);
            let mut consumer: Option<AccessConsumerTree> = None;

            struct IgnoreChanges;
            impl TreeChangeHandler for IgnoreChanges {
                fn node_added(&mut self, _: &NodeRef) {}
                fn node_updated(&mut self, _: &NodeRef, _: &NodeRef) {}
                fn focus_moved(&mut self, _: Option<&NodeRef>, _: Option<&NodeRef>) {}
                fn node_removed(&mut self, _: &NodeRef) {}
            }

            for (pct_label, scroll_y, expect_visible) in scroll_cases {
                let _ = tree.set_scroll_offset(scroller, [0.0, scroll_y]);
                assert!(
                    (tree.scroll_offset(scroller)[1] - scroll_y).abs() <= 0.5,
                    "{layer_kind:?} dpi={dpi} scroll={pct_label}: scroll offset failed to reach {scroll_y}"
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

                // 1) DrawList containment: zero overlay/scrim/blur quads may extend outside scroll_clip.
                let mut visible_overlay_draws = 0usize;
                for (cmd_idx, cmd, _world_rect, clipped) in painted_clipped_rects(&draw_list, dpi) {
                    let is_overlay_cmd = match cmd {
                        DrawCmd::BackdropBlur { .. } => true,
                        DrawCmd::SdfQuad { fill, .. } => {
                            *fill == overlay_fill
                                || *fill == overlay_btn_fill
                                || (*fill == scrim_fill && layer_kind == LayerKind::Modal)
                        }
                        _ => false,
                    };
                    if !is_overlay_cmd {
                        continue;
                    }
                    if let Some(visible_rect) = clipped {
                        visible_overlay_draws += 1;
                        assert!(
                            rect_contained_in(visible_rect, scroll_clip, 0.75),
                            "{layer_kind:?} dpi={dpi} scroll={pct_label} cmd#{cmd_idx}: painted overlay/scrim/blur {visible_rect:?} leaked outside scroll clip {scroll_clip:?}"
                        );
                    }
                }
                if expect_visible {
                    assert!(
                        visible_overlay_draws > 0,
                        "{layer_kind:?} dpi={dpi} scroll={pct_label}: expected visible overlay draws inside scroll clip"
                    );
                } else {
                    assert_eq!(
                        visible_overlay_draws, 0,
                        "{layer_kind:?} dpi={dpi} scroll={pct_label}: fully scrolled-off local overlay must emit zero visible quads/scrims/blur"
                    );
                }

                // 2) Hit-test containment: header & footer outside scroll_clip remain clickable
                //    and never resolve to the local modal/popover or its children.
                for outside_pt in [[40.0, 24.0], [200.0, 40.0], [40.0, 390.0], [200.0, 410.0]] {
                    let hit = tree.hit_test(root, outside_pt);
                    assert_ne!(
                        hit,
                        Some(overlay),
                        "{layer_kind:?} dpi={dpi} scroll={pct_label}: hit_test leaked overlay at {outside_pt:?}"
                    );
                    assert_ne!(
                        hit,
                        Some(overlay_btn),
                        "{layer_kind:?} dpi={dpi} scroll={pct_label}: hit_test leaked overlay child at {outside_pt:?}"
                    );
                }
                assert_eq!(tree.hit_test(root, [40.0, 24.0]), Some(header));
                assert_eq!(tree.hit_test(root, [40.0, 390.0]), Some(footer));

                if !expect_visible {
                    // At 100% scroll, no point anywhere inside the scroll viewport hits the overlay.
                    for sample_y in [90.0, 150.0, 220.0, 320.0] {
                        let hit = tree.hit_test(root, [60.0, sample_y]);
                        assert_ne!(hit, Some(overlay));
                        assert_ne!(hit, Some(overlay_btn));
                    }
                } else {
                    // Visible interior of the overlay (near bottom of visible panel at 50% scroll) hits overlay.
                    let visible_hit = tree.hit_test(root, [160.0, 150.0]);
                    assert!(
                        visible_hit == Some(overlay) || visible_hit == Some(overlay_btn),
                        "{layer_kind:?} dpi={dpi} scroll={pct_label}: expected overlay hit inside visible region, got {visible_hit:?}"
                    );
                }

                // 3) AccessKit containment: bounds clamp strictly within scroll_clip and unpublish
                //    completely at 100% scroll.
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
                let consumer = match &mut consumer {
                    Some(tree) => {
                        tree.update_and_process_changes(update, &mut IgnoreChanges);
                        &*tree
                    }
                    None => consumer.insert(AccessConsumerTree::new(update, true)),
                };
                if expect_visible {
                    let ak_id = bridge.published_id(overlay).unwrap_or_else(|| {
                        panic!("{layer_kind:?} dpi={dpi} scroll={pct_label}: visible overlay missing from AccessKit")
                    });
                    let ak_node = consumer
                        .state()
                        .node_by_tree_local_id(ak_id, TreeId::ROOT)
                        .unwrap();
                    assert!(
                        ak_node.data().clips_children(),
                        "{layer_kind:?} dpi={dpi} scroll={pct_label}: panel-clipped local overlay must set clips_children"
                    );
                    let projected_box = ak_node.bounding_box().unwrap();
                    let projected = Rect::new(
                        projected_box.x0 as f32,
                        projected_box.y0 as f32,
                        (projected_box.x1 - projected_box.x0) as f32,
                        (projected_box.y1 - projected_box.y0) as f32,
                    );
                    let scaled_clip = Rect::new(
                        scroll_clip.x * dpi,
                        scroll_clip.y * dpi,
                        scroll_clip.width * dpi,
                        scroll_clip.height * dpi,
                    );
                    assert!(
                        rect_contained_in(projected, scaled_clip, 1.5 * dpi),
                        "{layer_kind:?} dpi={dpi} scroll={pct_label}: AccessKit bounds {projected:?} leaked outside scaled scroll_clip {scaled_clip:?}"
                    );
                } else {
                    assert!(
                        bridge.published_id(overlay).is_none(),
                        "{layer_kind:?} dpi={dpi} scroll={pct_label}: offscreen local overlay must be unpublished from AccessKit"
                    );
                    assert!(
                        bridge.published_id(overlay_btn).is_none(),
                        "{layer_kind:?} dpi={dpi} scroll={pct_label}: offscreen local overlay child must be unpublished from AccessKit"
                    );
                }
            }
        }
    }
}
