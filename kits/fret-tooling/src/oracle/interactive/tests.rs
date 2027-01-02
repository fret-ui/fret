use fret_base::BaseRuntime;
use fret_core::{
    FocusMode, InputEvent, KeyCode, KeyStroke, Modifiers, NodeKind, NodeStyle, SeatId, UiTree,
    layout::{LayoutPass, Length, ViewportMetrics},
    paint::PaintCache,
    semantics::SemanticsRole,
    text::TextLayoutCache,
};
use fret_render::{
    BorderWidths, ClipPolygon, ClipShape, Color, Corners, DrawCmd, DrawList, QuadDecoration,
    QuadPaint, Rect,
};

use crate::oracle::{
    Measurements, OracleFinding, OracleStatus, OracleVerdict, wake::WakeObservation,
};

use super::*;

fn quiet_wake() -> WakeObservation {
    WakeObservation::new(Vec::new(), false, false, false)
}

#[test]
fn inline_toggle_restores_only_to_its_editor() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut child = |mode| {
        tree.spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.focus_mode = mode),
        )
        .unwrap()
    };
    let trigger = child(FocusMode::None);
    let editor = child(FocusMode::All);
    let other = child(FocusMode::All);
    let content = child(FocusMode::None);
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])));
    let seat = SeatId::PRIMARY;
    assert!(tree.set_focus_for_seat(root, seat, editor));
    assert!(overlay_focus_restored(
        &tree,
        seat,
        trigger,
        Some(editor),
        content
    ));
    assert!(!overlay_focus_restored(
        &tree,
        seat,
        other,
        Some(editor),
        content
    ));
    assert!(tree.set_focus_for_seat(root, seat, other));
    assert!(!overlay_focus_restored(
        &tree,
        seat,
        trigger,
        Some(editor),
        content
    ));
}

#[test]
fn active_descendant_is_a_focus_indicator_owner() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let list = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(160.0);
                s.height = Length::Px(80.0);
                s.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    let row = tree
        .spawn_child(
            list,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(80.0);
                s.height = Length::Px(32.0);
            }),
        )
        .unwrap();
    let semantics = fret_core::semantics::ControlSemantics::default().with(|semantics| {
        semantics.role = SemanticsRole::ListBox;
        semantics.active_descendant = Some(row);
    });
    tree.set_control_semantics(list, Some(semantics));
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])));
    let tab = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Tab, Modifiers::default()),
        repeat: false,
    };
    assert!(tree.dispatch(root, tab, Default::default()).consumed);
    assert_eq!(tree.focused(), Some(list));
    let mut focused = DrawList::new();
    focused.push_quad(
        tree.visual_bounds(row).unwrap(),
        Color::BLACK,
        BorderWidths::all(2.0),
        1.0,
        QuadPaint::default().with(|p| p.border_color = Color::WHITE),
    );
    let inspect = |tree: &UiTree| {
        inspect_drawlist_focus(
            tree,
            root,
            Rect::new(0.0, 0.0, 200.0, 100.0),
            &DrawList::new(),
            &focused,
            &PaintCache::new(),
            Color::BLACK,
        )
        .unwrap()
    };
    let finding = inspect(&tree);
    assert_eq!(finding.verdict, OracleVerdict::Pass, "{finding:?}");
    assert!(
        matches!(finding.measurements, Measurements::Focus { indicator_node_id: Some(owner), .. } if owner == row)
    );
    tree.set_control_semantics(list, None);
    assert_eq!(inspect(&tree).verdict, OracleVerdict::Fail);
}

#[test]
fn drawlist_focus_indicator_enforces_visible_diff_and_catches_clipped_or_missing_strokes() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(200.0);
            s.height = Length::Px(100.0);
            s.background = Color::BLACK;
        }),
    );
    let button = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(80.0);
                s.height = Length::Px(32.0);
                s.background = Color::from_srgb8(24, 24, 28, 255);
                s.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    let mut text = TextLayoutCache::new();
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])).with_text(&mut text, 1.0));
    let tab = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Tab, Modifiers::default()),
        repeat: false,
    };
    assert!(tree.dispatch(root, tab, Default::default()).consumed);
    assert_eq!(tree.focused(), Some(button));
    assert!(tree.focus_visible());

    let surface = Rect::new(0.0, 0.0, 200.0, 100.0);
    let paint = PaintCache::new();
    let mut resting = DrawList::new();
    resting.push_quad(
        Rect::new(0.0, 0.0, 80.0, 32.0),
        Color::from_srgb8(24, 24, 28, 255),
        BorderWidths::default(),
        1.0,
        QuadPaint::default(),
    );

    // 1. Identical focused DrawList -> hard Enforced Fail (never soft Measured pass).
    let missing = inspect_drawlist_focus(
        &tree,
        root,
        surface,
        &resting,
        &resting,
        &paint,
        Color::BLACK,
    )
    .unwrap();
    assert_eq!(missing.rule_id, "drawlist-focus-indicator");
    assert_eq!(missing.verdict, OracleVerdict::Fail);
    assert_eq!(missing.status, OracleStatus::Enforced);

    // 2. High-contrast focus ring -> Enforced Pass.
    let mut focused = DrawList::new();
    let ring = focused.push_decoration(&QuadDecoration::default().with(|decoration| {
        decoration.ring_width = 2.0;
        decoration.ring_offset = 1.0;
        decoration.ring_color = Color::WHITE;
    }));
    focused.push_quad(
        Rect::new(0.0, 0.0, 80.0, 32.0),
        Color::from_srgb8(24, 24, 28, 255),
        BorderWidths::default(),
        1.0,
        QuadPaint::default().with(|paint| {
            paint.border_color = Color::TRANSPARENT;
            paint.corners = Corners::all(4.0);
            paint.decoration = Some(ring);
        }),
    );
    let pass = inspect_drawlist_focus(
        &tree,
        root,
        surface,
        &resting,
        &focused,
        &paint,
        Color::BLACK,
    )
    .unwrap();
    assert_eq!(pass.verdict, OracleVerdict::Pass);
    assert_eq!(pass.status, OracleStatus::Enforced);

    // 3. Inset border completely clipped away -> Enforced Fail.
    let mut clipped = DrawList::new();
    clipped.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        150.0, 80.0, 20.0, 20.0,
    ))));
    clipped.push_quad(
        Rect::new(0.0, 0.0, 80.0, 32.0),
        Color::from_srgb8(24, 24, 28, 255),
        BorderWidths::all(2.0),
        1.0,
        QuadPaint::default().with(|paint| {
            paint.border_color = Color::WHITE;
            paint.corners = Corners::all(0.0);
            paint.decoration = None;
        }),
    );
    clipped.push(DrawCmd::PopClip);
    let clipped_fail = inspect_drawlist_focus(
        &tree,
        root,
        surface,
        &resting,
        &clipped,
        &paint,
        Color::BLACK,
    )
    .unwrap();
    assert_eq!(clipped_fail.verdict, OracleVerdict::Fail);
    assert_eq!(clipped_fail.status, OracleStatus::Enforced);
}

#[test]
fn mixed_channel_scrub_enforces_relative_offsets_and_catches_absolute_collapse() {
    let pass = inspect_mixed_channel_scrub(
        &MixedChannelScrubObservation {
            initial_values: vec![10.0, 25.0],
            edited_values: vec![15.0, 30.0],
            expected_delta: Some(5.0),
            expected_scale: None,
            tolerance: 1e-4,
        },
        None,
        None,
    );
    assert_eq!(pass.rule_id, "mixed-channel-scrub");
    assert_eq!(pass.verdict, OracleVerdict::Pass);
    assert_eq!(pass.status, OracleStatus::Enforced);

    let collapsed = inspect_mixed_channel_scrub(
        &MixedChannelScrubObservation {
            initial_values: vec![10.0, 25.0],
            edited_values: vec![15.0, 15.0],
            expected_delta: Some(5.0),
            expected_scale: None,
            tolerance: 1e-4,
        },
        None,
        None,
    );
    assert_eq!(collapsed.verdict, OracleVerdict::Fail);
    let Measurements::Constraints { guards } = collapsed.measurements else {
        panic!("expected constraint measurements");
    };
    assert!(guards.iter().any(|g| g == "absolute_value_collapse"));
}

#[test]
fn overlay_tail_reachability_detects_offscreen_and_visible_tail_items() {
    let mut tree = UiTree::new();
    let scroller = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(160.0);
            s.height = Length::Px(80.0);
            s.clip_children = true;
        }),
    );
    let tail = tree
        .spawn_child(
            scroller,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(160.0);
                s.height = Length::Px(24.0);
            }),
        )
        .unwrap();
    let mut text = TextLayoutCache::new();
    tree.layout(LayoutPass::new(ViewportMetrics::new([160.0, 80.0])).with_text(&mut text, 1.0));

    let visible =
        inspect_overlay_tail_reachability(&tree, Rect::new(0.0, 0.0, 200.0, 200.0), scroller, tail);
    assert_eq!(visible.rule_id, "long-overlay-scrollability");
    assert_eq!(visible.verdict, OracleVerdict::Pass);

    let offscreen = inspect_overlay_tail_reachability(
        &tree,
        Rect::new(0.0, 100.0, 200.0, 50.0),
        scroller,
        tail,
    );
    assert_eq!(offscreen.verdict, OracleVerdict::Fail);
}

#[test]
fn interactive_preference_replay_verifies_exit_paths_and_live_toggles() {
    let mut replay = InteractiveOverlayReplay {
        opened: true,
        navigated: true,
        preference_checks: vec![
            PreferenceSnapshot {
                preference: PreferenceKind::HighContrast,
                overlay_still_open: true,
                focus_inside_overlay: true,
                visible_in_viewport: true,
                wake: quiet_wake(),
            },
            PreferenceSnapshot {
                preference: PreferenceKind::ReducedMotion,
                overlay_still_open: true,
                focus_inside_overlay: true,
                visible_in_viewport: true,
                wake: quiet_wake(),
            },
            PreferenceSnapshot {
                preference: PreferenceKind::Rtl,
                overlay_still_open: true,
                focus_inside_overlay: true,
                visible_in_viewport: true,
                wake: quiet_wake(),
            },
        ],
        select_exit_closed: true,
        select_receipt_settled: true,
        select_focus_restored: true,
        dismiss_exit_closed: true,
        dismiss_focus_restored: true,
        final_idle: quiet_wake(),
    };
    let ok = inspect_interactive_preference_replay(&replay, None, None);
    assert_eq!(ok.rule_id, "interactive-preference-replay");
    assert_eq!(ok.verdict, OracleVerdict::Pass);
    assert_eq!(ok.status, OracleStatus::Enforced);

    replay.preference_checks[0].focus_inside_overlay = false;
    replay.dismiss_focus_restored = false;
    let failed = inspect_interactive_preference_replay(&replay, None, None);
    assert_eq!(failed.verdict, OracleVerdict::Fail);
    let Measurements::Constraints { guards } = failed.measurements else {
        panic!("expected constraint measurements");
    };
    assert!(
        guards
            .iter()
            .any(|g| g == "high_contrast_lost_overlay_focus")
    );
    assert!(
        guards
            .iter()
            .any(|g| g == "dismiss_exit_lost_focus_restore")
    );

    // Missing ReducedMotion / Rtl (single or duplicated kind) must fail explicitly.
    let single_kind = InteractiveOverlayReplay {
        preference_checks: vec![PreferenceSnapshot {
            preference: PreferenceKind::HighContrast,
            overlay_still_open: true,
            focus_inside_overlay: true,
            visible_in_viewport: true,
            wake: quiet_wake(),
        }],
        ..replay.clone()
    };
    let single_res = inspect_interactive_preference_replay(&single_kind, None, None);
    assert_eq!(single_res.verdict, OracleVerdict::Fail);
    let Measurements::Constraints { guards } = single_res.measurements else {
        panic!("expected constraint measurements");
    };
    assert!(
        guards
            .iter()
            .any(|g| g == "missing_reduced_motion_preference_check")
    );
    assert!(guards.iter().any(|g| g == "missing_rtl_preference_check"));

    let duplicated_kind = InteractiveOverlayReplay {
        preference_checks: vec![
            single_kind.preference_checks[0].clone(),
            single_kind.preference_checks[0].clone(),
            single_kind.preference_checks[0].clone(),
        ],
        ..replay
    };
    let dup_res = inspect_interactive_preference_replay(&duplicated_kind, None, None);
    assert_eq!(dup_res.verdict, OracleVerdict::Fail);
}

#[test]
fn drawlist_focus_clips_outward_ring_tracks_occlusion_transforms_and_rejects_sibling_borders() {
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(300.0);
            s.height = Length::Px(120.0);
            s.background = Color::BLACK;
        }),
    );
    let button = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(80.0);
                s.height = Length::Px(32.0);
                s.background = Color::from_srgb8(24, 24, 28, 255);
                s.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    let mut text = TextLayoutCache::new();
    tree.layout(LayoutPass::new(ViewportMetrics::new([300.0, 120.0])).with_text(&mut text, 1.0));
    let tab = InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Tab, Modifiers::default()),
        repeat: false,
    };
    assert!(tree.dispatch(root, tab, Default::default()).consumed);
    assert_eq!(tree.focused(), Some(button));
    let surface = Rect::new(0.0, 0.0, 300.0, 120.0);
    let paint = PaintCache::new();
    let mut resting = DrawList::new();
    resting.push_quad(
        Rect::new(0.0, 0.0, 80.0, 32.0),
        Color::from_srgb8(24, 24, 28, 255),
        BorderWidths::default(),
        1.0,
        QuadPaint::default(),
    );

    // 1. Outward ring under disjoint clip -> Enforced Fail (must NOT fall back to surface).
    let mut clipped_ring = DrawList::new();
    clipped_ring.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        200.0, 80.0, 30.0, 30.0,
    ))));
    let ring = clipped_ring.push_decoration(&QuadDecoration::default().with(|decoration| {
        decoration.ring_width = 2.0;
        decoration.ring_offset = 2.0;
        decoration.ring_color = Color::WHITE;
    }));
    clipped_ring.push_quad(
        Rect::new(0.0, 0.0, 80.0, 32.0),
        Color::from_srgb8(24, 24, 28, 255),
        BorderWidths::default(),
        1.0,
        QuadPaint::default().with(|paint| {
            paint.border_color = Color::TRANSPARENT;
            paint.corners = Corners::all(0.0);
            paint.decoration = Some(ring);
        }),
    );
    clipped_ring.push(DrawCmd::PopClip);
    let res = inspect_drawlist_focus(
        &tree,
        root,
        surface,
        &resting,
        &clipped_ring,
        &paint,
        Color::BLACK,
    )
    .unwrap();
    assert_eq!(res.verdict, OracleVerdict::Fail);
    assert_eq!(res.status, OracleStatus::Enforced);

    // 2. Adjacent sibling border next to unfocused-styled button -> Enforced Fail.
    let mut sibling_border = resting.clone();
    sibling_border.push_quad(
        Rect::new(82.0, 0.0, 80.0, 32.0),
        Color::from_srgb8(24, 24, 28, 255),
        BorderWidths::all(2.0),
        1.0,
        QuadPaint::default().with(|paint| {
            paint.border_color = Color::WHITE;
            paint.corners = Corners::all(0.0);
            paint.decoration = None;
        }),
    );
    let sib_res = inspect_drawlist_focus(
        &tree,
        root,
        surface,
        &resting,
        &sibling_border,
        &paint,
        Color::BLACK,
    )
    .unwrap();
    assert_eq!(sib_res.verdict, OracleVerdict::Fail);

    // 3. Opaque later quad covering focus ring -> Enforced Fail.
    let mut occluded = DrawList::new();
    let ring = occluded.push_decoration(&QuadDecoration::default().with(|decoration| {
        decoration.ring_width = 2.0;
        decoration.ring_offset = 1.0;
        decoration.ring_color = Color::WHITE;
    }));
    occluded.push_quad(
        Rect::new(0.0, 0.0, 80.0, 32.0),
        Color::from_srgb8(24, 24, 28, 255),
        BorderWidths::default(),
        1.0,
        QuadPaint::default().with(|paint| {
            paint.border_color = Color::TRANSPARENT;
            paint.corners = Corners::all(0.0);
            paint.decoration = Some(ring);
        }),
    );
    occluded.push_quad(
        Rect::new(-8.0, -8.0, 120.0, 60.0),
        Color::BLACK,
        BorderWidths::default(),
        1.0,
        QuadPaint::default(),
    );
    let occ_res = inspect_drawlist_focus(
        &tree,
        root,
        surface,
        &resting,
        &occluded,
        &paint,
        Color::BLACK,
    )
    .unwrap();
    assert_eq!(occ_res.verdict, OracleVerdict::Fail);

    // 4. Translucent later quad over focus ring -> NeedsReview.
    let mut translucent = DrawList::new();
    let ring = translucent.push_decoration(&QuadDecoration::default().with(|decoration| {
        decoration.ring_width = 2.0;
        decoration.ring_offset = 1.0;
        decoration.ring_color = Color::WHITE;
    }));
    translucent.push_quad(
        Rect::new(0.0, 0.0, 80.0, 32.0),
        Color::from_srgb8(24, 24, 28, 255),
        BorderWidths::default(),
        1.0,
        QuadPaint::default().with(|paint| {
            paint.border_color = Color::TRANSPARENT;
            paint.corners = Corners::all(0.0);
            paint.decoration = Some(ring);
        }),
    );
    translucent.push_quad(
        Rect::new(-8.0, -8.0, 120.0, 60.0),
        Color::from_linear(0.0, 0.0, 0.0, 0.5),
        BorderWidths::default(),
        1.0,
        QuadPaint::default(),
    );
    let trans_res = inspect_drawlist_focus(
        &tree,
        root,
        surface,
        &resting,
        &translucent,
        &paint,
        Color::BLACK,
    )
    .unwrap();
    assert_eq!(trans_res.verdict, OracleVerdict::NeedsReview);

    // 5. Polygon clip over ring -> NeedsReview.
    let mut poly_list = DrawList::new();
    poly_list.push_clip_polygon(
        ClipPolygon::new(&[[0.0, 0.0], [100.0, 0.0], [100.0, 50.0], [0.0, 50.0]]).unwrap(),
    );
    let ring = poly_list.push_decoration(&QuadDecoration::default().with(|decoration| {
        decoration.ring_width = 2.0;
        decoration.ring_offset = 1.0;
        decoration.ring_color = Color::WHITE;
    }));
    poly_list.push_quad(
        Rect::new(0.0, 0.0, 80.0, 32.0),
        Color::from_srgb8(24, 24, 28, 255),
        BorderWidths::default(),
        1.0,
        QuadPaint::default().with(|paint| {
            paint.border_color = Color::TRANSPARENT;
            paint.corners = Corners::all(0.0);
            paint.decoration = Some(ring);
        }),
    );
    poly_list.push(DrawCmd::PopClip);
    let poly_res = inspect_drawlist_focus(
        &tree,
        root,
        surface,
        &resting,
        &poly_list,
        &paint,
        Color::BLACK,
    )
    .unwrap();
    assert_eq!(poly_res.verdict, OracleVerdict::NeedsReview);
}

#[test]
fn mixed_channel_scrub_rejects_non_finite_expected_delta() {
    let finding = inspect_mixed_channel_scrub(
        &MixedChannelScrubObservation {
            initial_values: vec![10.0, 25.0],
            edited_values: vec![11.0, 45.0],
            expected_delta: Some(f64::NAN),
            expected_scale: None,
            tolerance: 1e-4,
        },
        None,
        None,
    );
    assert_eq!(finding.verdict, OracleVerdict::Fail);
    let Measurements::Constraints { guards } = finding.measurements else {
        panic!("expected constraint measurements");
    };
    assert!(guards.iter().any(|g| g == "non_finite_delta"));
}

#[test]
fn real_translated_and_scaled_scroller_projects_scroll_viewport_to_surface_space() {
    use fret_core::layout::{FlexDirection, Overflow};

    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.width = Length::Px(400.0);
            s.height = Length::Px(500.0);
            s.flex_direction = FlexDirection::Column;
        }),
    );
    // Push scroller down to y = 200 and apply 1.5x scale transform.
    let _spacer = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(400.0);
                s.height = Length::Px(200.0);
            }),
        )
        .unwrap();
    let scroller = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Px(160.0);
                s.height = Length::Px(80.0);
                s.flex_direction = FlexDirection::Column;
                s.overflow_y = Overflow::Scroll;
                s.clip_children = true;
            }),
        )
        .unwrap();
    let _ = tree
        .node_mut(scroller)
        .unwrap()
        .set_transform(fret_core::Transform2d {
            scale: [1.5, 1.5],
            ..Default::default()
        });
    let mut tail = scroller;
    for _ in 0..8 {
        tail = tree
            .spawn_child(
                scroller,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(160.0);
                    s.height = Length::Px(24.0);
                    s.flex_shrink = 0.0;
                }),
            )
            .unwrap();
    }
    let mut text = TextLayoutCache::new();
    let vp = ViewportMetrics::new([400.0, 500.0]);
    tree.layout(LayoutPass::new(vp).with_text(&mut text, 1.0));
    let limit = tree.scroll_limit(scroller)[1];
    assert!(
        limit > 50.0,
        "expected real vertical scroll range, got {limit}"
    );

    // Before scrolling, tail is below the scrollport -> Fail.
    let before =
        inspect_overlay_tail_reachability(&tree, Rect::new(0.0, 0.0, 400.0, 500.0), scroller, tail);
    assert_eq!(before.verdict, OracleVerdict::Fail);

    // Scroll to bottom -> tail enters projected scrollport -> Pass.
    assert!(tree.set_scroll_offset(scroller, [0.0, limit]));
    tree.layout(LayoutPass::new(vp).with_text(&mut text, 1.0));
    let after =
        inspect_overlay_tail_reachability(&tree, Rect::new(0.0, 0.0, 400.0, 500.0), scroller, tail);
    assert_eq!(after.verdict, OracleVerdict::Pass, "{after:?}");
}

#[test]
fn long_overlay_scrollability_catches_top_overflow_internal_clip_and_unrelated_scroller() {
    use fret_data::{DataStore, parse_blueprint};

    let run = |source: &str, viewport: Rect| -> Vec<OracleFinding> {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut base = BaseRuntime::default();
        let mounted = base
            .mount(
                &mut tree,
                &mut store,
                parse_blueprint(source).unwrap(),
                "Main",
                Default::default(),
            )
            .unwrap();
        let mut text = TextLayoutCache::new();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([viewport.width, viewport.height]))
                .with_text(&mut text, 1.0),
        );
        inspect_long_overlay_scrollability(&tree, mounted.root(), &base, viewport, 2)
    };

    let internal_clip = r#"@fret(1)
component Choices() wraps headless::Select {
    col(open: true) {
        row(w: 120px, h: 24px) @wire(headless::Select::Trigger) as export part trigger: Skin<Paint> { text("Pick") }
        col(w: 160px, h: 100px, overflow: .clip) @wire(headless::Select::Content) as export part content: Skin<Paint> {
            box(h: 60px)
            row(item_key: "a", w: 160px, h: 40px) @wire(headless::Select::Option) as export part option: Skin<Paint> { text("A") }
            row(item_key: "b", w: 160px, h: 40px) @wire(headless::Select::Option) as export part option: Skin<Paint> { text("B") }
        }
    }
}
export component Main() { col { box(w: 200px, h: 100px); Choices() } }
"#;
    let findings = run(internal_clip, Rect::new(0.0, 0.0, 400.0, 600.0));
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].verdict, OracleVerdict::Fail, "{findings:?}");

    let side_help = r#"@fret(1)
export component Main() wraps headless::Select {
    col(open: true) {
        row(w: 120px, h: 24px) @wire(headless::Select::Trigger) as export part trigger: Skin<Paint> { text("Pick") }
        row(w: 240px, h: 80px, overflow: .clip) @wire(headless::Select::Content) as export part content: Skin<Paint> {
            scroll_view(w: 100px, h: 80px, axis: .y) { box(h: 300px) }
            col(w: 140px, h: 80px, overflow: .clip) {
                row(item_key: "a", w: 140px, h: 60px) @wire(headless::Select::Option) as export part option: Skin<Paint> { text("A") }
                row(item_key: "b", w: 140px, h: 60px) @wire(headless::Select::Option) as export part option: Skin<Paint> { text("B") }
            }
        }
    }
}
"#;
    let findings = run(side_help, Rect::new(0.0, 0.0, 400.0, 600.0));
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].verdict, OracleVerdict::Fail, "{findings:?}");

    let top_overflow = r#"@fret(1)
export component Main() wraps headless::Select {
    col(open: true) {
        row(w: 120px, h: 24px) @wire(headless::Select::Trigger) as export part trigger: Skin<Paint> { text("Pick") }
        col(w: 160px, h: 80px, overflow: .clip) @wire(headless::Select::Content) as export part content: Skin<Paint> {
            row(item_key: "a", w: 160px, h: 30px) @wire(headless::Select::Option) as export part option: Skin<Paint> { text("A") }
            row(item_key: "b", w: 160px, h: 30px) @wire(headless::Select::Option) as export part option: Skin<Paint> { text("B") }
        }
    }
}
"#;
    let findings = run(top_overflow, Rect::new(0.0, 60.0, 400.0, 300.0));
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].verdict, OracleVerdict::Fail, "{findings:?}");
}
