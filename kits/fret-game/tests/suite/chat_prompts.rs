use std::collections::BTreeMap;

use fret_base::RowKey;
use fret_core::{
    ActiveInputDevice, FocusMode, InputEvent, KeyCode, NodeId, NodeKind, NodeStyle, SeatId, UiTree,
    UiValue,
    behaviors::ControllerGlyphFamily,
    layout::{AxisSizing, FlexDirection, Length, Overflow, ViewportMetrics},
};
use fret_data::DataStore;
use fret_game::{
    chat::{CHAT_LOG_KEY, ChatOverlay, ChatScrollState, ChatTiming},
    prompts::{
        ActiveDevicePrompts, GamepadGlyphStyle, SeatBindingMap, SeatPromptDevice, UnifiedBinding,
    },
    stack::{ActivatableStack, InputRoutePolicy, PromptDevice},
};
use fret_render::Rect;
use smol_str::SmolStr;

fn box_node(tree: &mut UiTree, parent: Option<NodeId>, rect: Rect) -> NodeId {
    let id = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| style.focus_mode = FocusMode::All),
    );
    tree.node_mut(id).unwrap().set_bounds(rect).unwrap();
    if let Some(parent) = parent {
        tree.append_child(parent, id).unwrap();
    }
    id
}

fn spawn_chat_log_tree(
    ids: &[u64],
    row_height: f32,
    viewport_height: f32,
) -> (UiTree, NodeId, NodeId, NodeId) {
    let mut tree = UiTree::new();
    let hud = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.w = Some(AxisSizing::Length(Length::Px(320.0)));
            style.h = Some(AxisSizing::Length(Length::Px(240.0)));
        }),
    );
    let chat_root = tree
        .spawn_child(
            hud,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.w = Some(AxisSizing::Length(Length::Px(320.0)));
                style.h = Some(AxisSizing::Length(Length::Px(viewport_height)));
            }),
        )
        .unwrap();
    let log = tree
        .spawn_child(
            chat_root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.w = Some(AxisSizing::Length(Length::Px(320.0)));
                style.h = Some(AxisSizing::Length(Length::Px(viewport_height)));
                style.flex_direction = FlexDirection::Column;
                style.overflow_y = Overflow::Scroll;
                style.focus_mode = FocusMode::All;
            }),
        )
        .unwrap();
    tree.node_mut(log).unwrap().set_key(CHAT_LOG_KEY).unwrap();
    replace_chat_rows(&mut tree, log, ids, row_height, viewport_height);
    (tree, hud, chat_root, log)
}

fn replace_chat_rows(
    tree: &mut UiTree,
    log: NodeId,
    ids: &[u64],
    row_height: f32,
    viewport_height: f32,
) {
    let existing: Vec<NodeId> = tree.children(log).to_vec();
    for child in existing {
        assert!(tree.remove_subtree(child));
    }
    for &id in ids {
        let row = tree
            .spawn_child(
                log,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.w = Some(AxisSizing::Length(Length::Px(320.0)));
                    style.h = Some(AxisSizing::Length(Length::Px(row_height)));
                    style.flex_shrink = 0.0;
                }),
            )
            .unwrap();
        tree.node_mut(row)
            .unwrap()
            .set_key(RowKey::Uint(id).focus_key())
            .unwrap();
    }
    tree.layout(fret_core::layout::LayoutPass::new(ViewportMetrics::new([
        320.0,
        viewport_height.max(240.0),
    ])));
}

#[test]
fn chat_scroll_state_auto_follows_and_preserves_row_key_anchor_across_eviction() {
    // 10 rows × 20 px = 200 px inside a 60 px viewport -> scroll limit = 140 px.
    let initial: Vec<u64> = (1..=10).collect();
    let (mut tree, hud, chat_root, log) = spawn_chat_log_tree(&initial, 20.0, 60.0);
    let mut stack = ActivatableStack::new(&mut tree, hud, InputRoutePolicy::GAME_ONLY).unwrap();
    let mut chat = ChatOverlay::new(
        &mut tree,
        &stack,
        chat_root,
        ChatTiming {
            hold_seconds: 2.0,
            fade_in_seconds: 0.0,
            fade_out_seconds: 0.5,
        },
    )
    .unwrap();

    // Passive arrival auto-follows to the bottom.
    chat.notify_incoming_message(&tree, &stack, RowKey::Uint(10));
    assert!(chat.reconcile_scroll(&mut tree, &stack));
    assert_eq!(tree.scroll_offset(log)[1], 140.0);
    let passive = chat.project_scroll(&stack);
    assert!(passive.pinned_to_bottom());
    assert_eq!(passive.unread_count(), 0);
    assert!(!passive.show_unread_pill());
    assert_eq!(passive.reveal_message_id(), Some(&RowKey::Uint(10)));

    // Open interactive chat while pinned at bottom: incoming message stays pinned & auto-follows.
    assert!(chat.set_open(&mut tree, &mut stack, true).unwrap());
    let eleven: Vec<u64> = (1..=11).collect();
    replace_chat_rows(&mut tree, log, &eleven, 20.0, 60.0);
    chat.notify_incoming_message(&tree, &stack, RowKey::Uint(11));
    assert!(chat.reconcile_scroll(&mut tree, &stack));
    assert_eq!(tree.scroll_offset(log)[1], 160.0);
    assert!(chat.project_scroll(&stack).pinned_to_bottom());
    assert_eq!(chat.project_scroll(&stack).unread_count(), 0);

    // User scrolls up to read row 4 (layout y = 60, offset = 67 -> 7 px into row 4).
    assert!(tree.set_scroll_offset(log, [0.0, 67.0]));
    chat.observe_scroll(&tree, &stack);
    let reading = chat.project_scroll(&stack);
    assert!(!reading.pinned_to_bottom());
    assert_eq!(reading.anchor_message_id(), Some(&RowKey::Uint(4)));
    assert_eq!(reading.unread_count(), 0);
    assert!(!reading.show_unread_pill());

    // Two new messages arrive (12, 13) AND oldest two rows (1, 2) are evicted from the ring buffer!
    // Row 4 moves from layout y = 60 -> layout y = 20; scroll must shift from 67 -> 27 so row 4 stays pinned!
    let evicted: Vec<u64> = (3..=13).collect();
    replace_chat_rows(&mut tree, log, &evicted, 20.0, 60.0);
    chat.notify_incoming_message(&tree, &stack, RowKey::Uint(12));
    chat.notify_incoming_message(&tree, &stack, RowKey::Uint(13));
    assert!(chat.reconcile_scroll(&mut tree, &stack));
    assert!((tree.scroll_offset(log)[1] - 27.0).abs() < 0.01);

    let unread = chat.project_scroll(&stack);
    assert!(!unread.pinned_to_bottom());
    assert_eq!(unread.anchor_message_id(), Some(&RowKey::Uint(4)));
    assert_eq!(unread.reveal_message_id(), Some(&RowKey::Uint(4)));
    assert_eq!(unread.unread_count(), 2);
    assert!(unread.show_unread_pill());
    assert_eq!(
        unread.default_unread_label().as_deref(),
        Some("2 new messages")
    );
    assert_eq!(
        unread
            .format_unread_label(|n| SmolStr::from(format!("{n} 条未读")))
            .as_deref(),
        Some("2 条未读")
    );

    // Jump to latest snaps to bottom and clears unread counter + anchor.
    chat.jump_to_latest();
    assert!(chat.reconcile_scroll(&mut tree, &stack));
    assert_eq!(tree.scroll_offset(log)[1], 160.0);
    let jumped = chat.project_scroll(&stack);
    assert!(jumped.pinned_to_bottom());
    assert_eq!(jumped.anchor_message_id(), None);
    assert_eq!(jumped.unread_count(), 0);
    assert!(!jumped.show_unread_pill());
    assert_eq!(jumped.default_unread_label(), None);

    // Scroll up again, then self-send message 14: self-send always snaps back to bottom.
    assert!(tree.set_scroll_offset(log, [0.0, 40.0]));
    chat.observe_scroll(&tree, &stack);
    assert!(!chat.project_scroll(&stack).pinned_to_bottom());

    let sent: Vec<u64> = (3..=14).collect();
    replace_chat_rows(&mut tree, log, &sent, 20.0, 60.0);
    chat.notify_self_send(RowKey::Uint(14));
    assert!(chat.reconcile_scroll(&mut tree, &stack));
    assert_eq!(tree.scroll_offset(log)[1], 180.0);
    let after_send = chat.project_scroll(&stack);
    assert!(after_send.pinned_to_bottom());
    assert_eq!(after_send.unread_count(), 0);
    assert_eq!(after_send.reveal_message_id(), Some(&RowKey::Uint(14)));

    // Scrolling up and closing interactive chat returns passive HUD to auto-follow.
    assert!(tree.set_scroll_offset(log, [0.0, 20.0]));
    chat.observe_scroll(&tree, &stack);
    assert!(!chat.project_scroll(&stack).pinned_to_bottom());
    assert!(chat.set_open(&mut tree, &mut stack, false).unwrap());
    assert!(chat.reconcile_scroll(&mut tree, &stack));
    assert_eq!(tree.scroll_offset(log)[1], 180.0);
    assert!(chat.project_scroll(&stack).pinned_to_bottom());
}

#[test]
fn chat_scroll_state_publishes_to_data_store_and_handles_singular_unread_label() {
    let mut state = ChatScrollState::new().with_bottom_epsilon(1.5);
    let (mut tree, _, _, log) = spawn_chat_log_tree(&(1..=8).collect::<Vec<_>>(), 20.0, 60.0);
    assert!(state.reconcile_scroll(&mut tree, log, true));
    assert!(tree.set_scroll_offset(log, [0.0, 20.0]));
    state.observe_and_notify_incoming(&tree, log, RowKey::Uint(9), true);
    let projection = state.project(true);
    assert_eq!(projection.unread_count(), 1);
    assert_eq!(
        projection.default_unread_label().as_deref(),
        Some("1 new message")
    );
    assert_eq!(projection.anchor_value(), UiValue::U64(2));

    let mut store = DataStore::new();
    let pinned = store.path("chat.pinned");
    let anchor = store.path("chat.anchor");
    let unread = store.path("chat.unread");
    assert!(projection.publish_to_store(&mut store, pinned, Some(anchor), unread));
    assert_eq!(store.get(pinned), Some(&UiValue::Bool(false)));
    assert_eq!(store.get(anchor), Some(&UiValue::U64(2)));
    assert_eq!(store.get(unread), Some(&UiValue::I64(1)));
}

#[test]
fn seat_binding_map_isolates_per_seat_devices_glyph_families_and_reuses_buffer() {
    let mut tree = UiTree::new();
    let surface = box_node(&mut tree, None, Rect::new(0.0, 0.0, 640.0, 360.0));
    let seat1 = SeatId::PRIMARY;
    let seat2 = SeatId(1);

    let mut map = SeatBindingMap::new();
    map.set_bindings([
        UnifiedBinding::hotbar_slot(1u64, "Arc Slash", "1", "Y")
            .with_gamepad_override(GamepadGlyphStyle::PlayStation, "△"),
        UnifiedBinding::hotbar_slot(2u64, "Ward", "2", "X"),
        UnifiedBinding::hotbar_slot(3u64, "Dash", "3", "B")
            .with_gamepad_override(GamepadGlyphStyle::PlayStation, "L1+○")
            .with_touch("Tap"),
        UnifiedBinding::new(4u64, "Map", "M", "LT"),
    ]);

    // Configure independent gamepad families per seat while both start on KeyboardMouse.
    map.set_seat_gamepad_style(&mut tree, seat1, GamepadGlyphStyle::PlayStation);
    map.set_seat_gamepad_style(&mut tree, seat2, GamepadGlyphStyle::Generic);

    let p1 = map.project_seat(&tree, seat1);
    let p2 = map.project_seat(&tree, seat2);
    assert_eq!(p1.prompt_device(), SeatPromptDevice::KeyboardMouse);
    assert_eq!(p2.prompt_device(), SeatPromptDevice::KeyboardMouse);
    assert_eq!(p1.hotbar_binding_for(&RowKey::Uint(1)), Some("1"));
    assert_eq!(p1.hotbar_binding_for(&RowKey::Uint(3)), Some("3"));
    assert_eq!(
        p1.legend_entry_for(&RowKey::Uint(4))
            .map(|e| e.active_glyph()),
        Some("M")
    );
    assert_eq!(p2.hotbar_binding_for(&RowKey::Uint(1)), Some("1"));

    // Switch ONLY seat 1 to Gamepad via real dispatch -> PlayStation glyphs for Hotbar + PromptLegend!
    let _ = tree.dispatch(
        surface,
        InputEvent::GamepadButton {
            seat: seat1,
            button: KeyCode::GamepadSouth,
            pressed: true,
            repeat: false,
        },
        Default::default(),
    );
    let p1_ps = map.project_seat(&tree, seat1);
    let p2_still_kbm = map.project_seat(&tree, seat2);
    assert_eq!(
        p1_ps.prompt_device(),
        SeatPromptDevice::Gamepad(GamepadGlyphStyle::PlayStation)
    );
    assert_eq!(
        p1_ps.prompt_device().stack_device(),
        PromptDevice::GamepadPlayStation
    );
    assert_eq!(p1_ps.prompt_legend_device_value(), UiValue::U64(3));
    assert_eq!(p1_ps.hotbar_binding_for(&RowKey::Uint(1)), Some("△"));
    assert_eq!(p1_ps.hotbar_binding_for(&RowKey::Uint(2)), Some("□"));
    assert_eq!(p1_ps.hotbar_binding_for(&RowKey::Uint(3)), Some("L1+○"));
    assert_eq!(
        p1_ps
            .legend_entry_for(&RowKey::Uint(3))
            .map(|e| e.gamepad()),
        Some("L1+○")
    );
    assert_eq!(
        p1_ps
            .legend_entry_for(&RowKey::Uint(4))
            .map(|e| e.active_glyph()),
        Some("L2")
    );
    // Seat 2 is completely unaffected!
    assert_eq!(
        p2_still_kbm.prompt_device(),
        SeatPromptDevice::KeyboardMouse
    );
    assert_eq!(p2_still_kbm.hotbar_binding_for(&RowKey::Uint(1)), Some("1"));

    // Switch ONLY seat 2 to Gamepad -> Generic glyphs!
    map.set_seat_device(&mut tree, seat2, ActiveInputDevice::Gamepad);
    let p2_generic = map.project_seat(&tree, seat2);
    assert_eq!(
        p2_generic.prompt_device(),
        SeatPromptDevice::Gamepad(GamepadGlyphStyle::Generic)
    );
    assert_eq!(p2_generic.prompt_legend_device_value(), UiValue::U64(6));
    assert_eq!(
        p2_generic.hotbar_binding_for(&RowKey::Uint(1)),
        Some("North")
    );
    assert_eq!(
        p2_generic.hotbar_binding_for(&RowKey::Uint(2)),
        Some("West")
    );
    assert_eq!(
        p2_generic.hotbar_binding_for(&RowKey::Uint(3)),
        Some("East")
    );
    assert_eq!(
        p2_generic
            .legend_entry_for(&RowKey::Uint(4))
            .map(|e| e.active_glyph()),
        Some("Left")
    );

    // Verify all remaining families (Xbox, Nintendo, SteamDeck, Touch) resolve identically.
    for (style, expected_y, expected_lt) in [
        (GamepadGlyphStyle::Xbox, "Y", "LT"),
        (GamepadGlyphStyle::Nintendo, "X", "ZL"),
        (GamepadGlyphStyle::SteamDeck, "Y", "L2"),
    ] {
        map.set_seat_gamepad_style(&mut tree, seat1, style);
        let projected = map.project_seat(&tree, seat1);
        assert_eq!(
            projected.hotbar_binding_for(&RowKey::Uint(1)),
            Some(expected_y)
        );
        assert_eq!(
            projected
                .legend_entry_for(&RowKey::Uint(4))
                .map(|e| e.active_glyph()),
            Some(expected_lt)
        );
    }
    map.set_seat_device(&mut tree, seat1, ActiveInputDevice::Touch);
    let p1_touch = map.project_seat(&tree, seat1);
    assert_eq!(p1_touch.prompt_device(), SeatPromptDevice::Touch);
    assert_eq!(p1_touch.prompt_legend_device_value(), UiValue::U64(7));
    assert_eq!(p1_touch.hotbar_binding_for(&RowKey::Uint(1)), Some("Tap"));

    // Reusable projection buffer preserves backing storage across switches.
    let mut reusable = ActiveDevicePrompts::default();
    map.project_seat_into(&tree, seat1, &mut reusable);
    let hotbar_ptr = reusable.hotbar_bindings().as_ptr();
    let legend_ptr = reusable.legend_entries().as_ptr();
    map.set_seat_device(&mut tree, seat1, ActiveInputDevice::Keyboard);
    map.project_seat_into(&tree, seat1, &mut reusable);
    assert_eq!(reusable.hotbar_bindings().as_ptr(), hotbar_ptr);
    assert_eq!(reusable.legend_entries().as_ptr(), legend_ptr);

    // Custom per-seat bindings + seat retirement cleanup.
    map.set_seat_bindings(
        &tree,
        seat2,
        [UnifiedBinding::hotbar_slot(9u64, "Heal", "Q", "RB")],
    );
    let p2_custom = map.project_seat(&tree, seat2);
    assert_eq!(p2_custom.hotbar_bindings().len(), 1);
    assert_eq!(p2_custom.hotbar_binding_for(&RowKey::Uint(9)), Some("RB"));
    assert_eq!(map.project_seat(&tree, seat1).hotbar_bindings().len(), 3);

    tree.retire_input_seat(seat2);
    map.prune_retired_seats(&tree);
    assert_eq!(
        map.seat_gamepad_style(&tree, seat2),
        GamepadGlyphStyle::Xbox
    );
    assert_eq!(
        tree.controller_glyph_family_for_seat(seat2),
        ControllerGlyphFamily::Kbm
    );
    assert_eq!(map.project_seat(&tree, seat2).hotbar_bindings().len(), 3);

    // Verify `hotbar_slots_value_with` merges host combat metadata cleanly.
    let mut store = DataStore::new();
    let device_path = store.path("seat1.device");
    let hotbar_path = store.path("seat1.hotbar");
    let legend_path = store.path("seat1.legend");
    assert!(reusable.publish_to_store(
        &mut store,
        device_path,
        Some(hotbar_path),
        Some(legend_path)
    ));
    assert_eq!(store.get(device_path), Some(&UiValue::U64(0)));
    let customized =
        reusable.hotbar_slots_value_with(|slot, fields: &mut BTreeMap<SmolStr, UiValue>| {
            if slot.id() == &RowKey::Uint(1) {
                fields.insert(SmolStr::new_static("cooldown"), UiValue::F64(0.5));
            }
        });
    assert!(matches!(customized, UiValue::List(items) if items.len() == 3));
}

#[test]
fn history_reconciliation_yields_to_input_and_reclamps_without_allocations() {
    for count in [17, 100] {
        let ids: Vec<u64> = (1..=count).collect();
        let (mut tree, _, _, log) = spawn_chat_log_tree(&ids, 20.0, 60.0);
        let mut state = ChatScrollState::new();
        state.reconcile_scroll(&mut tree, log, true);
        state.observe_and_notify_incoming(&tree, log, RowKey::Uint(count + 1), true);
        assert!(tree.set_scroll_offset(log, [0., 67.]));
        state.reconcile_scroll(&mut tree, log, true);
        assert_eq!(state.anchor_message_id(), Some(&RowKey::Uint(4)));
        assert_eq!(state.unread_count(), 1);
        assert_eq!(tree.scroll_offset(log)[1], 67.);
        let (_, allocs) = fret_test::measure_allocations(|| {
            for _ in 0..120 {
                assert!(!state.reconcile_scroll(&mut tree, log, true));
            }
        });
        assert_eq!(allocs, 0);
        replace_chat_rows(&mut tree, log, &ids[..6], 20., 60.);
        state.reconcile_scroll(&mut tree, log, true);
        assert_eq!(tree.scroll_offset(log)[1], 60.);
        assert!(state.pinned_to_bottom());
        assert_eq!(state.anchor_message_id(), None);
        assert_eq!(state.unread_count(), 0);
        assert!(tree.set_scroll_offset(log, [0., 32.]));
        state.observe_and_notify_incoming(&tree, log, RowKey::Uint(8), true);
        tree.node_mut(log)
            .unwrap()
            .edit_style(|style| style.h = Some(AxisSizing::Length(Length::Px(100.))))
            .unwrap();
        tree.layout(fret_core::layout::LayoutPass::new(ViewportMetrics::new([
            320., 240.,
        ])));
        state.reconcile_scroll(&mut tree, log, true);
        assert!(state.pinned_to_bottom());
        assert_eq!(state.unread_count(), 0);
        tree.node_mut(log)
            .unwrap()
            .edit_style(|style| style.h = Some(AxisSizing::Length(Length::Px(60.))))
            .unwrap();
        tree.layout(fret_core::layout::LayoutPass::new(ViewportMetrics::new([
            320., 240.,
        ])));
        state.reconcile_scroll(&mut tree, log, true);
        for jump in [false, true] {
            if jump {
                state.jump_to_latest()
            } else {
                state.on_self_send(RowKey::Uint(7))
            }
            assert!(tree.set_scroll_offset(log, [0., 12.]));
            state.reconcile_scroll(&mut tree, log, true);
            assert_eq!(tree.scroll_offset(log)[1], 60.);
        }
    }
}

#[test]
fn prompts_merge_only_binding_and_isolate_tree_identity() {
    let seat = SeatId::PRIMARY;
    let mut tree = UiTree::new();
    let mut map = SeatBindingMap::new();
    map.set_seat_gamepad_style(&mut tree, seat, GamepadGlyphStyle::Nintendo);
    map.set_seat_bindings(
        &tree,
        seat,
        [UnifiedBinding::hotbar_slot(1u64, "Ward", "Q", "B")
            .with_touch("Swipe")
            .with_gamepad_override(GamepadGlyphStyle::Nintendo, "A")],
    );
    let mut store = DataStore::new();
    let path = store.path("slots");
    let device = store.path("device");
    let live = map
        .project_seat(&tree, seat)
        .hotbar_slots_value_with(|_, fields| {
            for (k, v) in [
                ("cooldown", UiValue::F64(0.42)),
                ("recharge", 0.75.into()),
                ("queued", true.into()),
                ("disabled", true.into()),
                ("insufficient_resource", true.into()),
                ("charges", 2i64.into()),
                ("max_charges", 3i64.into()),
            ] {
                fields.insert(k.into(), v);
            }
        });
    assert!(store.set(path, live.clone()));
    for (input, glyph) in [
        (ActiveInputDevice::Gamepad, "A"),
        (ActiveInputDevice::Touch, "Swipe"),
        (ActiveInputDevice::Keyboard, "Q"),
    ] {
        map.set_seat_device(&mut tree, seat, input);
        assert_eq!(
            map.seat_gamepad_style(&tree, seat),
            GamepadGlyphStyle::Nintendo
        );
        let projected = map.project_seat(&tree, seat);
        projected.publish_to_store(&mut store, device, Some(path), None);
        let UiValue::List(original) = &live else {
            panic!()
        };
        let UiValue::Object(fields) = &original[0] else {
            panic!()
        };
        let mut expected = fields.as_ref().clone();
        expected.insert("binding".into(), glyph.into());
        assert_eq!(
            store.get(path),
            Some(&UiValue::List(
                vec![UiValue::Object(expected.into())].into()
            ))
        );
        let UiValue::Object(prompt) = projected.legend_entries()[0].to_prompt_binding_value()
        else {
            panic!()
        };
        assert_eq!(prompt["active_glyph"], UiValue::from(glyph));
    }
    let fresh = UiTree::new();
    assert_eq!(
        map.seat_gamepad_style(&fresh, seat),
        GamepadGlyphStyle::Xbox
    );
    assert!(map.project_seat(&fresh, seat).hotbar_bindings().is_empty());
}

#[test]
fn localized_device_defaults_preserve_host_overrides_and_physical_glyphs() {
    let generic = SeatPromptDevice::Gamepad(GamepadGlyphStyle::Generic);
    let localized =
        UnifiedBinding::hotbar_slot(1u64, "Map", "M", "A").with_prompt_labels(|key| match key {
            "fret-ui-game-prompt-south" => "Süden".into(),
            "fret-ui-game-prompt-tap" => "Tippen".into(),
            _ => panic!("unexpected prompt {key}"),
        });
    assert_eq!(localized.glyph_for(generic), "Süden");
    assert_eq!(localized.glyph_for(SeatPromptDevice::Touch), "Tippen");
    assert_eq!(localized.glyph_for(SeatPromptDevice::KeyboardMouse), "M");
    let localized = localized.with_prompt_labels(|key| match key {
        "fret-ui-game-prompt-south" => "Sud".into(),
        "fret-ui-game-prompt-tap" => "Toucher".into(),
        _ => panic!("unexpected prompt {key}"),
    });
    assert_eq!(localized.glyph_for(generic), "Sud");
    assert_eq!(localized.glyph_for(SeatPromptDevice::Touch), "Toucher");
    let custom = localized
        .with_touch("Swipe")
        .with_gamepad_override(GamepadGlyphStyle::Generic, "P1")
        .with_prompt_labels(|_| panic!("must respect overrides"));
    assert_eq!(custom.glyph_for(generic), "P1");
    assert_eq!(custom.glyph_for(SeatPromptDevice::Touch), "Swipe");
}
