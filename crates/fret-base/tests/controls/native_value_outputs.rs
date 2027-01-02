use crate::fixture::find_by_key;

use fret_base::{BaseRuntime, ControlEvent, ControlInput, WriteOutcome, WriteRejection};
use fret_core::{ChangeSource, SeatId, UiTree};
use fret_data::{DataStore, UiValue, parse_blueprint};

#[test]
fn toast_slot_tones_follow_physical_cards_on_the_first_keyed_reload_frame() {
    use fret_base::Toast;
    let blueprint = |keys: &[&str]| {
        use std::fmt::Write as _;
        let mut source = String::from(
            r#"@fret(1)
export component Main() wraps headless::ToastViewport {
    col &deck(key: "deck", visible_count: 2) {
"#,
        );
        for (index, key) in keys.iter().enumerate() {
            writeln!(
                source,
                r#"        row &{key}(key: "{key}") @wire(headless::ToastViewport::Item) as export part item {{
                text(&deck.slot_tones?.[{index}] ?? "missing")
            }}"#
            )
            .unwrap();
        }
        source.push_str("    } }");
        parse_blueprint(&source).unwrap()
    };
    let (mut tree, mut store, mut base) = (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let mut mount = base
        .mount(
            &mut tree,
            &mut store,
            blueprint(&["a", "b", "c"]),
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = find_by_key(&tree, &store, &mount, mount.root(), "deck").unwrap();
    let deck = base.control(root).unwrap();
    for tone in ["info", "danger"] {
        base.push_toast_with_tone(&mut tree, deck, Toast::new(tone), tone)
            .unwrap();
    }
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let [a, b] = ["a", "b"].map(|key| find_by_key(&tree, &store, &mount, root, key).unwrap());
    for keys in [
        &["b", "a", "c"][..],
        &["d", "b", "a", "c"],
        &["d", "a", "b"],
    ] {
        base.reload(&mut tree, &mut store, &mut mount, blueprint(keys))
            .unwrap();
        for flush in [false, true] {
            if flush {
                base.flush(&mut tree, &mut store, &mut mount).unwrap();
            }
            for &key in keys {
                let node = find_by_key(&tree, &store, &mount, root, key).unwrap();
                let expected = match key {
                    "a" => {
                        assert_eq!(node, a);
                        "info"
                    }
                    "b" => {
                        assert_eq!(node, b);
                        "danger"
                    }
                    _ => "neutral",
                };
                let text = tree.text_content(tree.children(node)[0]).unwrap();
                assert_eq!(text.as_str(), expected, "{keys:?} {key} flushed={flush}");
            }
        }
    }
}

#[test]
fn toast_slot_tones_repaint_retained_cards_and_park_without_allocating() {
    use fret_base::{Toast, ToastOutcome};
    use fret_render::Color;

    let source = r#"@fret(1)
tokens ToastColors as toast {
    neutral: Color = #ffffff
    ink: Color = #000000
    info: Color = #0000ff
    success: Color = #00ff00
    danger: Color = #ff0000
}
skin CardSkin {
    w: 160dp
    h: 32dp
    border: { width: 1dp, color: $toast.ink }
}
component ToastCard(tone: String) {
    let accent: Color = tone == "success" ? $toast.success :
        (tone == "danger" ? $toast.danger : (tone == "info" ? $toast.info : $toast.ink))
    row(skin: CardSkin, bg: tone == "neutral" ? $toast.neutral : accent, border_color: accent) @wire(headless::ToastViewport::Item) as export part item {
        text(tone == "success" ? "✓" : "!", color: accent, selectable: false)
    }
}
export component Main() wraps headless::ToastViewport {
    col &deck(key: "deck", visible_count: 2) {
        for i in [0, 1] key i {
            ToastCard(tone: &deck.slot_tones?.[i] ?? "neutral") @wire(headless::ToastViewport::Item) as export part item = item
        }
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut base = BaseRuntime::default();
    let mut mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = find_by_key(&tree, &store, &mount, mount.root(), "deck").unwrap();
    assert!(mount.has_controller_output(root, "slot_tones"));
    assert!(!mount.has_controller_output(root, "expanded"));
    let deck = base.control(root).unwrap();
    let cards = base.state(deck).unwrap().parts();
    let [front, back] = [cards[0].node(), cards[1].node()];
    let info = Color::from_srgb8(0, 0, 255, 255);
    let success = Color::from_srgb8(0, 255, 0, 255);
    let danger = Color::from_srgb8(255, 0, 0, 255);
    let check = |tree: &UiTree, node, accent: Color| {
        let style = tree.style(node).unwrap();
        let background = if accent == Color::BLACK {
            Color::WHITE
        } else {
            accent
        };
        assert_eq!(style.background, background);
        assert_eq!(style.border_color, accent);
        assert_eq!(
            tree.style(tree.children(node)[0]).unwrap().text_color,
            accent
        );
    };
    let first = base
        .push_toast_with_tone(&mut tree, deck, Toast::new("Saving"), "info")
        .unwrap();
    let second = base
        .push_toast(&mut tree, deck, Toast::new("Sending"))
        .unwrap();
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    check(&tree, front, info);
    check(&tree, back, Color::BLACK);

    assert!(base.settle_toast(
        &mut tree,
        deck,
        first,
        ToastOutcome::Success,
        Toast::new("Saved")
    ));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    check(&tree, front, success);
    check(&tree, back, Color::BLACK);
    assert!(base.settle_toast(
        &mut tree,
        deck,
        second,
        ToastOutcome::Error,
        Toast::new("Failed")
    ));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    check(&tree, front, success);
    check(&tree, back, danger);

    let third = base
        .push_toast_with_tone(&mut tree, deck, Toast::new("Queued"), "info")
        .unwrap();
    assert!(base.dismiss_toast(&mut tree, deck, first));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert!(
        base.toast_presentations(deck)
            .map(|entry| (entry.id(), entry.node()))
            .eq([(second, Some(back)), (third, Some(front))])
    );
    check(&tree, front, info);
    check(&tree, back, danger);
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let idle = allocation_counter::measure(|| {
        for _ in 0..64 {
            base.flush_with_mount_deltas(&mut tree, &mut store, &mut mount, |_, _, _, _| {
                panic!("unchanged toast cards must not produce a mount delta")
            })
            .unwrap();
        }
    });
    assert_eq!(idle.bytes_total, 0, "{idle:?}");
    assert!(base.dismiss_toast(&mut tree, deck, third));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    check(&tree, front, Color::BLACK);
    check(&tree, back, danger);
}

#[test]
fn native_outputs_follow_controller_defaults_and_local_commits() {
    let source = r#"@fret(1)
export component Selection() {
    out checked: Bool = &inner.value
    switch &inner(default_value: true) {
        row(key: "authored-trigger") @wire(headless::Switch::Trigger) as export part trigger
    }
}
export component Main() {
    switch &implicit {
        row(key: "implicit-trigger") @wire(headless::Switch::Trigger) as export part trigger
    }
    Selection &authored
    row(key: "implicit-view", disabled: &implicit.value)
    row(key: "authored-view", disabled: &authored.checked)
    if &implicit.value {
        row(key: "enabled-content")
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::default();
    let mut base = BaseRuntime::default();
    let mut mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let implicit_view = find_by_key(&tree, &store, &mount, root, "implicit-view").unwrap();
    let authored_view = find_by_key(&tree, &store, &mount, root, "authored-view").unwrap();
    assert_eq!(
        mount.active_prop(&store, implicit_view, "disabled"),
        Some(UiValue::Bool(false))
    );
    assert_eq!(
        mount.active_prop(&store, authored_view, "disabled"),
        Some(UiValue::Bool(true))
    );
    assert!(find_by_key(&tree, &store, &mount, root, "enabled-content").is_none());

    for key in ["implicit-trigger", "authored-trigger"] {
        let target = find_by_key(&tree, &store, &mount, root, key).unwrap();
        base.handle(
            &mut tree,
            &mut store,
            root,
            ControlInput::new(
                target,
                ChangeSource::Keyboard,
                SeatId::PRIMARY,
                ControlEvent::Activate,
            ),
        );
    }
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(
        mount.active_prop(&store, implicit_view, "disabled"),
        Some(UiValue::Bool(true))
    );
    assert_eq!(
        mount.active_prop(&store, authored_view, "disabled"),
        Some(UiValue::Bool(false))
    );
    assert!(find_by_key(&tree, &store, &mount, root, "enabled-content").is_some());

    let reload = source.replace(
        "row(key: \"enabled-content\")",
        "row(key: \"reloaded-content\")",
    );
    base.reload(
        &mut tree,
        &mut store,
        &mut mount,
        parse_blueprint(&reload).unwrap(),
    )
    .unwrap();
    assert!(find_by_key(&tree, &store, &mount, root, "reloaded-content").is_some());
    assert_eq!(
        mount.active_prop(&store, authored_view, "disabled"),
        Some(UiValue::Bool(false))
    );

    base.hard_reset_mount_state(&mut tree, &mut store, &mut mount)
        .unwrap();
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert!(find_by_key(&tree, &store, &mount, root, "reloaded-content").is_none());
    assert_eq!(
        mount.active_prop(&store, authored_view, "disabled"),
        Some(UiValue::Bool(true))
    );
}

#[test]
fn native_output_uses_accepted_receipts_and_external_values() {
    let source = parse_blueprint(
        r#"@fret(1)
extern enabled: Bool
export component Main() {
    switch &control(value <=> enabled) {
        row(key: "trigger") @wire(headless::Switch::Trigger) as export part trigger
    }
    row(key: "mirror", disabled: &control.value)
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let value = store.path("enabled");
    assert!(store.set(value, UiValue::Bool(false)));
    let mut base = BaseRuntime::default();
    let mut mount = base
        .mount(&mut tree, &mut store, source, "Main", Default::default())
        .unwrap();
    let surface = mount.root();
    let mirror = find_by_key(&tree, &store, &mount, surface, "mirror").unwrap();
    let target = find_by_key(&tree, &store, &mount, surface, "trigger").unwrap();
    let activate = |base: &mut BaseRuntime, tree: &mut UiTree, store: &mut DataStore| {
        base.handle(
            tree,
            store,
            surface,
            ControlInput::new(
                target,
                ChangeSource::Keyboard,
                SeatId::PRIMARY,
                ControlEvent::Activate,
            ),
        )
        .unwrap()
    };
    let rejected = activate(&mut base, &mut tree, &mut store);
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(
        mount.active_prop(&store, mirror, "disabled"),
        Some(UiValue::Bool(false))
    );
    assert!(base.acknowledge_write(
        &mut tree,
        &mut store,
        rejected,
        WriteOutcome::Rejected(WriteRejection::new("locked".into(), "Locked".into())),
    ));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(
        mount.active_prop(&store, mirror, "disabled"),
        Some(UiValue::Bool(false))
    );

    let accepted = activate(&mut base, &mut tree, &mut store);
    let revision = store.revision(value).unwrap() + 1;
    assert!(base.acknowledge_write(
        &mut tree,
        &mut store,
        accepted,
        WriteOutcome::Accepted {
            canonical: UiValue::Bool(true),
            revision
        },
    ));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(
        mount.active_prop(&store, mirror, "disabled"),
        Some(UiValue::Bool(true))
    );
    assert_eq!(store.get(value), Some(&UiValue::Bool(false)));

    for enabled in [true, false] {
        assert!(store.set(value, UiValue::Bool(enabled)));
        base.flush(&mut tree, &mut store, &mut mount).unwrap();
        assert_eq!(
            mount.active_prop(&store, mirror, "disabled"),
            Some(UiValue::Bool(enabled))
        );
    }
}

#[test]
fn toast_slot_tones_survive_unrelated_branch_reload_and_update_when_changed() {
    use fret_base::{Toast, ToastOutcome};

    let source = r#"@fret(1)
extern readonly panel: Bool
component Deck() wraps headless::ToastViewport {
    col &deck(key: "deck", visible_count: 2) {
        row &slot0(key: "slot0") @wire(headless::ToastViewport::Item) as export part item {
            text(&deck.slot_tones?.[0] ?? "neutral")
        }
        row &slot1(key: "slot1") @wire(headless::ToastViewport::Item) as export part item {
            text(&deck.slot_tones?.[1] ?? "neutral")
        }
    }
}
export component Main() {
    col {
        if panel {
            text("extra-panel")
        }
        Deck()
    }
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let panel = store.path("panel");
    assert!(store.set(panel, UiValue::Bool(false)));
    let mut base = BaseRuntime::default();
    let mut mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let deck_node = find_by_key(&tree, &store, &mount, mount.root(), "deck").unwrap();
    let deck = base.control(deck_node).unwrap();
    let first = base
        .push_toast_with_tone(&mut tree, deck, Toast::new("Saving"), "info")
        .unwrap();
    base.push_toast_with_tone(&mut tree, deck, Toast::new("Alert"), "danger")
        .unwrap();
    base.flush(&mut tree, &mut store, &mut mount).unwrap();

    let slot_text =
        |tree: &UiTree, store: &DataStore, mount: &fret_data::runtime::MountedBundle, key| {
            let node = find_by_key(tree, store, mount, mount.root(), key).unwrap();
            tree.text_content(tree.children(node)[0])
                .unwrap()
                .as_str()
                .to_owned()
        };
    assert_eq!(slot_text(&tree, &store, &mount, "slot0"), "info");
    assert_eq!(slot_text(&tree, &store, &mount, "slot1"), "danger");

    // Flip an unrelated structural branch while toast tones stay unchanged.
    assert!(store.set(panel, UiValue::Bool(true)));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(slot_text(&tree, &store, &mount, "slot0"), "info");
    assert_eq!(slot_text(&tree, &store, &mount, "slot1"), "danger");

    // Flip the branch back AND settle the first toast tone simultaneously.
    assert!(store.set(panel, UiValue::Bool(false)));
    assert!(base.settle_toast(
        &mut tree,
        deck,
        first,
        ToastOutcome::Success,
        Toast::new("Saved")
    ));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(slot_text(&tree, &store, &mount, "slot0"), "success");
    assert_eq!(slot_text(&tree, &store, &mount, "slot1"), "danger");

    // Settled surface must park with zero follow-up mount deltas or heap allocations.
    let idle = allocation_counter::measure(|| {
        for _ in 0..16 {
            base.flush_with_mount_deltas(&mut tree, &mut store, &mut mount, |_, _, _, _| {
                panic!("converged surface must not emit mount deltas while idle")
            })
            .unwrap();
        }
    });
    assert_eq!(idle.bytes_total, 0, "{idle:?}");
}

#[test]
fn tooltip_and_hover_card_typed_outputs_track_lock_progress_and_stack_depth() {
    use std::time::Duration;
    use fret_core::{
        InputDeviceId, InputEvent, KeyCode, KeyStroke, Modifiers, PointerId,
        input::PointerPhase,
        layout::{LayoutPass, ViewportMetrics},
    };

    const MOUSE: InputDeviceId = InputDeviceId(73);
    for (tag, wire_prefix) in [("tooltip", "Tooltip"), ("hover_card", "HoverCard")] {
        let source = format!(
            r#"@fret(1)
export component Main() {{
    col(w: 480px, h: 360px, pad_start: 80px, pad_top: 60px) {{
        {tag} &tip(key: "tip", delay_ms: 0, lock_delay: 1000ms) {{
            row(key: "trigger", w: 100px, h: 30px) @wire(headless::{wire_prefix}::Trigger) as part trigger
            row(key: "panel", w: 120px, h: 70px) @wire(headless::{wire_prefix}::Content) as part content
        }}
        row(key: "locked_view", disabled: &tip.locked)
        row(key: "progress_view", opacity: &tip.lock_progress)
        text(f"{{&tip.stack_depth}}", key: "depth_view")
    }}
}}"#
        );
        let (mut tree, mut store, mut base) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let mut mount = base
            .mount(
                &mut tree,
                &mut store,
                parse_blueprint(&source).unwrap(),
                "Main",
                Default::default(),
            )
            .unwrap();
        let layout = |tree: &mut UiTree, base: &mut BaseRuntime| {
            let pass = || LayoutPass::new(ViewportMetrics::new([480.0, 360.0]));
            tree.layout(pass());
            base.sync_layout(tree);
            tree.layout(pass());
        };
        layout(&mut tree, &mut base);
        base.flush(&mut tree, &mut store, &mut mount).unwrap();

        let root = mount.root();
        let trigger = find_by_key(&tree, &store, &mount, root, "trigger").unwrap();
        let locked_view = find_by_key(&tree, &store, &mount, root, "locked_view").unwrap();
        let progress_view = find_by_key(&tree, &store, &mount, root, "progress_view").unwrap();
        let depth_view = find_by_key(&tree, &store, &mount, root, "depth_view").unwrap();

        assert_eq!(
            mount.active_prop(&store, locked_view, "disabled"),
            Some(UiValue::Bool(false)),
            "{tag}: initial locked"
        );
        assert_eq!(
            tree.style(progress_view).unwrap().opacity,
            0.0,
            "{tag}: initial progress"
        );
        assert_eq!(
            tree.text_content(depth_view).unwrap().as_str(),
            "0",
            "{tag}: initial depth"
        );

        let rect = tree.visual_bounds(trigger).unwrap();
        let center = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
        base.dispatch_for_pointer(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, center),
            Default::default(),
            (Some(MOUSE), None),
        );
        base.advance(
            &mut tree,
            &mut store,
            base.frame_counter() + 1,
            Duration::from_millis(1),
        );
        layout(&mut tree, &mut base);
        base.advance(
            &mut tree,
            &mut store,
            base.frame_counter() + 1,
            Duration::from_millis(250),
        );
        layout(&mut tree, &mut base);
        base.flush(&mut tree, &mut store, &mut mount).unwrap();

        assert_eq!(
            mount.active_prop(&store, locked_view, "disabled"),
            Some(UiValue::Bool(false)),
            "{tag}: dwelling locked"
        );
        let dwell_opacity = tree.style(progress_view).unwrap().opacity;
        assert!(
            dwell_opacity > 0.0 && dwell_opacity < 1.0,
            "{tag}: expected fractional lock_progress, got {dwell_opacity}"
        );
        assert_eq!(
            tree.text_content(depth_view).unwrap().as_str(),
            "1",
            "{tag}: open depth"
        );

        // Standalone Alt instant-locks and drives locked = true, lock_progress = 1.0.
        let alt = KeyStroke::logical(
            KeyCode::Modifier,
            Modifiers {
                alt: true,
                ..Default::default()
            },
        );
        base.dispatch_for_pointer(
            &mut tree,
            &mut store,
            root,
            InputEvent::KeyDown {
                stroke: alt,
                repeat: false,
            },
            Default::default(),
            (Some(InputDeviceId::DEFAULT), None),
        );
        base.flush(&mut tree, &mut store, &mut mount).unwrap();

        assert_eq!(
            mount.active_prop(&store, locked_view, "disabled"),
            Some(UiValue::Bool(true)),
            "{tag}: locked"
        );
        assert_eq!(
            tree.style(progress_view).unwrap().opacity,
            1.0,
            "{tag}: locked progress"
        );
        assert_eq!(
            tree.text_content(depth_view).unwrap().as_str(),
            "1",
            "{tag}: locked depth"
        );

        // Steady-state idle flushes allocate zero bytes.
        base.flush(&mut tree, &mut store, &mut mount).unwrap();
        let idle = allocation_counter::measure(|| {
            for _ in 0..16 {
                base.flush_with_mount_deltas(&mut tree, &mut store, &mut mount, |_, _, _, _| {
                    panic!("{tag}: idle hover outputs must not emit mount deltas")
                })
                .unwrap();
            }
        });
        assert_eq!(idle.bytes_total, 0, "{tag}: {idle:?}");
    }
}

#[test]
fn typewriter_typed_outputs_track_revealed_chars_progress_and_revealing() {
    use std::time::Duration;

    let source = r#"@fret(1)
export component Main() {
    col {
        typewriter &tw(key: "tw", text: "ABCD", speed: 10) {
            text("", key: "tw_text") @wire(headless::Typewriter::Text) as part text
        }
        text(f"{&tw.revealed_chars}", key: "chars_view")
        row(key: "progress_view", opacity: &tw.progress)
        row(key: "revealing_view", disabled: &tw.revealing)
    }
}"#;
    let (mut tree, mut store, mut base) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let mut mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    base.flush(&mut tree, &mut store, &mut mount).unwrap();

    let root = mount.root();
    let chars_view = find_by_key(&tree, &store, &mount, root, "chars_view").unwrap();
    let progress_view = find_by_key(&tree, &store, &mount, root, "progress_view").unwrap();
    let revealing_view = find_by_key(&tree, &store, &mount, root, "revealing_view").unwrap();

    assert_eq!(tree.text_content(chars_view).unwrap().as_str(), "0");
    assert_eq!(tree.style(progress_view).unwrap().opacity, 0.0);
    assert_eq!(
        mount.active_prop(&store, revealing_view, "disabled"),
        Some(UiValue::Bool(true))
    );

    // Advance 2 characters (200ms at 10 chars/sec).
    base.advance(&mut tree, &mut store, 1, Duration::from_millis(100));
    base.advance(&mut tree, &mut store, 2, Duration::from_millis(100));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();

    assert_eq!(tree.text_content(chars_view).unwrap().as_str(), "2");
    assert!((tree.style(progress_view).unwrap().opacity - 0.5).abs() < 1e-4);
    assert_eq!(
        mount.active_prop(&store, revealing_view, "disabled"),
        Some(UiValue::Bool(true))
    );

    // Advance remaining 2 characters to completion.
    base.advance(&mut tree, &mut store, 3, Duration::from_millis(100));
    base.advance(&mut tree, &mut store, 4, Duration::from_millis(100));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();

    assert_eq!(tree.text_content(chars_view).unwrap().as_str(), "4");
    assert_eq!(tree.style(progress_view).unwrap().opacity, 1.0);
    assert_eq!(
        mount.active_prop(&store, revealing_view, "disabled"),
        Some(UiValue::Bool(false))
    );

    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let idle = allocation_counter::measure(|| {
        for _ in 0..16 {
            base.flush_with_mount_deltas(&mut tree, &mut store, &mut mount, |_, _, _, _| {
                panic!("completed typewriter must not emit mount deltas while idle")
            })
            .unwrap();
        }
    });
    assert_eq!(idle.bytes_total, 0, "{idle:?}");
}

#[test]
fn slot_transfer_dragging_output_tracks_pickup_and_cancel() {
    use fret_core::{
        InputEvent, KeyCode, KeyStroke, Modifiers,
        layout::{LayoutPass, ViewportMetrics},
    };

    let source = r#"@fret(1)
export component Main() {
    col(w: 320px, h: 120px) {
        slot_transfer &st(key: "st") {
            row(key: "slot_a", item_key: "a", w: 48px, h: 48px) @wire(headless::SlotTransfer::Slot) as part slot
            row(key: "slot_b", item_key: "b", w: 48px, h: 48px) @wire(headless::SlotTransfer::Slot) as part slot
        }
        row(key: "drag_view", disabled: &st.dragging)
    }
}"#;
    let (mut tree, mut store, mut base) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let mut mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 120.0])));
    base.sync_layout(&mut tree);
    base.flush(&mut tree, &mut store, &mut mount).unwrap();

    let root = mount.root();
    let slot_a = find_by_key(&tree, &store, &mount, root, "slot_a").unwrap();
    let drag_view = find_by_key(&tree, &store, &mount, root, "drag_view").unwrap();

    assert_eq!(
        mount.active_prop(&store, drag_view, "disabled"),
        Some(UiValue::Bool(false))
    );

    assert!(tree.set_focus_in(root, slot_a));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Space, Modifiers::default()),
            repeat: false,
        },
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(
        mount.active_prop(&store, drag_view, "disabled"),
        Some(UiValue::Bool(true))
    );

    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
            repeat: false,
        },
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(
        mount.active_prop(&store, drag_view, "disabled"),
        Some(UiValue::Bool(false))
    );

    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let idle = allocation_counter::measure(|| {
        for _ in 0..16 {
            base.flush_with_mount_deltas(&mut tree, &mut store, &mut mount, |_, _, _, _| {
                panic!("idle slot_transfer must not emit mount deltas")
            })
            .unwrap();
        }
    });
    assert_eq!(idle.bytes_total, 0, "{idle:?}");
}

#[test]
fn tooltip_controlled_open_transitions_update_hover_outputs_with_zero_lag() {
    use fret_core::layout::{LayoutPass, ViewportMetrics};

    let source = r#"@fret(1)
extern readonly open: Bool
export component Main() {
    col(w: 480px, h: 360px, pad_start: 80px, pad_top: 60px) {
        tooltip &tip(key: "tip", open: open, lock_delay: 0ms) {
            row(key: "trigger", w: 100px, h: 30px) @wire(headless::Tooltip::Trigger) as part trigger
            row(key: "panel", w: 120px, h: 70px) @wire(headless::Tooltip::Content) as part content
        }
        row(key: "locked_view", disabled: &tip.locked)
        row(key: "progress_view", opacity: &tip.lock_progress)
        text(f"{&tip.stack_depth}", key: "depth_view")
    }
}"#;
    let (mut tree, mut store, mut base) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let open = store.path("open");
    assert!(store.set(open, UiValue::Bool(false)));
    let mut mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let layout = |tree: &mut UiTree, base: &mut BaseRuntime| {
        let pass = || LayoutPass::new(ViewportMetrics::new([480.0, 360.0]));
        tree.layout(pass());
        base.sync_layout(tree);
        tree.layout(pass());
    };
    layout(&mut tree, &mut base);
    base.flush(&mut tree, &mut store, &mut mount).unwrap();

    let root = mount.root();
    let locked_view = find_by_key(&tree, &store, &mount, root, "locked_view").unwrap();
    let progress_view = find_by_key(&tree, &store, &mount, root, "progress_view").unwrap();
    let depth_view = find_by_key(&tree, &store, &mount, root, "depth_view").unwrap();

    assert_eq!(
        mount.active_prop(&store, locked_view, "disabled"),
        Some(UiValue::Bool(false))
    );
    assert_eq!(tree.style(progress_view).unwrap().opacity, 0.0);
    assert_eq!(tree.text_content(depth_view).unwrap().as_str(), "0");

    // Controlled open: false -> true with lock_delay: 0ms stages locked outputs on the same flush.
    assert!(store.set(open, UiValue::Bool(true)));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(
        mount.active_prop(&store, locked_view, "disabled"),
        Some(UiValue::Bool(true))
    );
    assert_eq!(tree.style(progress_view).unwrap().opacity, 1.0);
    assert_eq!(tree.text_content(depth_view).unwrap().as_str(), "1");

    // Controlled open: true -> false stages closed outputs with zero lag on the same flush.
    assert!(store.set(open, UiValue::Bool(false)));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(
        mount.active_prop(&store, locked_view, "disabled"),
        Some(UiValue::Bool(false))
    );
    assert_eq!(tree.style(progress_view).unwrap().opacity, 0.0);
    assert_eq!(tree.text_content(depth_view).unwrap().as_str(), "0");

    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let idle = allocation_counter::measure(|| {
        for _ in 0..16 {
            base.flush_with_mount_deltas(&mut tree, &mut store, &mut mount, |_, _, _, _| {
                panic!("closed controlled tooltip must not emit mount deltas while idle")
            })
            .unwrap();
        }
    });
    assert_eq!(idle.bytes_total, 0, "{idle:?}");
}

#[test]
fn parent_tooltip_close_cascade_clears_child_stack_depth_and_locked() {
    use fret_core::layout::{LayoutPass, ViewportMetrics};

    let source = r#"@fret(1)
extern readonly parent_open: Bool
extern readonly child_open: Bool
export component Main() {
    col(w: 480px, h: 360px, pad_start: 40px, pad_top: 40px) {
        tooltip &parent(key: "parent", open: parent_open, lock_delay: 0ms) {
            row(key: "parent_trigger", w: 100px, h: 30px) @wire(headless::Tooltip::Trigger) as part trigger
            col(key: "parent_panel", w: 160px, h: 90px) @wire(headless::Tooltip::Content) as part content {
                tooltip &child(key: "child", open: child_open, lock_delay: 0ms) {
                    row(key: "child_trigger", w: 100px, h: 30px) @wire(headless::Tooltip::Trigger) as part trigger
                    row(key: "child_panel", w: 120px, h: 60px) @wire(headless::Tooltip::Content) as part content
                }
            }
        }
        row(key: "child_locked_view", disabled: &child.locked)
        row(key: "child_progress_view", opacity: &child.lock_progress)
        text(f"{&child.stack_depth}", key: "child_depth_view")
    }
}"#;
    let (mut tree, mut store, mut base) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let parent_open = store.path("parent_open");
    let child_open = store.path("child_open");
    assert!(store.set(parent_open, UiValue::Bool(true)));
    assert!(store.set(child_open, UiValue::Bool(false)));
    let mut mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let layout = |tree: &mut UiTree, base: &mut BaseRuntime| {
        let pass = || LayoutPass::new(ViewportMetrics::new([480.0, 360.0]));
        tree.layout(pass());
        base.sync_layout(tree);
        tree.layout(pass());
    };
    layout(&mut tree, &mut base);
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    layout(&mut tree, &mut base);

    let root = mount.root();
    let child_locked_view =
        find_by_key(&tree, &store, &mount, root, "child_locked_view").unwrap();
    let child_progress_view =
        find_by_key(&tree, &store, &mount, root, "child_progress_view").unwrap();
    let child_depth_view =
        find_by_key(&tree, &store, &mount, root, "child_depth_view").unwrap();

    // Open the nested child tooltip inside the open parent tooltip.
    assert!(store.set(child_open, UiValue::Bool(true)));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    layout(&mut tree, &mut base);
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(
        mount.active_prop(&store, child_locked_view, "disabled"),
        Some(UiValue::Bool(true))
    );
    assert_eq!(tree.style(child_progress_view).unwrap().opacity, 1.0);
    assert_eq!(tree.text_content(child_depth_view).unwrap().as_str(), "2");

    // Closing only the parent cascade-closes the child and clears its outputs on the same flush.
    assert!(store.set(parent_open, UiValue::Bool(false)));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(
        mount.active_prop(&store, child_locked_view, "disabled"),
        Some(UiValue::Bool(false))
    );
    assert_eq!(tree.style(child_progress_view).unwrap().opacity, 0.0);
    assert_eq!(tree.text_content(child_depth_view).unwrap().as_str(), "0");

    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(
        mount.active_prop(&store, child_locked_view, "disabled"),
        Some(UiValue::Bool(false))
    );
    assert_eq!(tree.style(child_progress_view).unwrap().opacity, 0.0);
    assert_eq!(tree.text_content(child_depth_view).unwrap().as_str(), "0");
    let idle = allocation_counter::measure(|| {
        for _ in 0..16 {
            base.flush_with_mount_deltas(&mut tree, &mut store, &mut mount, |_, _, _, _| {
                panic!("cascade-closed child tooltip must not emit mount deltas while idle")
            })
            .unwrap();
        }
    });
    assert_eq!(idle.bytes_total, 0, "{idle:?}");
}

#[test]
fn slot_transfer_disabling_mid_drag_clears_dragging_with_zero_lag() {
    use fret_core::{
        InputEvent, KeyCode, KeyStroke, Modifiers,
        layout::{LayoutPass, ViewportMetrics},
    };

    let source = r#"@fret(1)
extern readonly transfer_enabled: Bool
export component Main() {
    col(w: 320px, h: 120px) {
        slot_transfer &st(key: "st", enabled: transfer_enabled) {
            row(key: "slot_a", item_key: "a", w: 48px, h: 48px) @wire(headless::SlotTransfer::Slot) as part slot
            row(key: "slot_b", item_key: "b", w: 48px, h: 48px) @wire(headless::SlotTransfer::Slot) as part slot
        }
        row(key: "drag_view", disabled: &st.dragging)
    }
}"#;
    let (mut tree, mut store, mut base) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let enabled = store.path("transfer_enabled");
    assert!(store.set(enabled, UiValue::Bool(true)));
    let mut mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 120.0])));
    base.sync_layout(&mut tree);
    base.flush(&mut tree, &mut store, &mut mount).unwrap();

    let root = mount.root();
    let slot_a = find_by_key(&tree, &store, &mount, root, "slot_a").unwrap();
    let drag_view = find_by_key(&tree, &store, &mount, root, "drag_view").unwrap();

    assert!(tree.set_focus_in(root, slot_a));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Space, Modifiers::default()),
            repeat: false,
        },
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(
        mount.active_prop(&store, drag_view, "disabled"),
        Some(UiValue::Bool(true))
    );

    // Disabling slot_transfer mid-drag clears &st.dragging with zero lag on the same flush.
    assert!(store.set(enabled, UiValue::Bool(false)));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(
        mount.active_prop(&store, drag_view, "disabled"),
        Some(UiValue::Bool(false))
    );

    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let idle = allocation_counter::measure(|| {
        for _ in 0..16 {
            base.flush_with_mount_deltas(&mut tree, &mut store, &mut mount, |_, _, _, _| {
                panic!("disabled slot_transfer must not emit mount deltas while idle")
            })
            .unwrap();
        }
    });
    assert_eq!(idle.bytes_total, 0, "{idle:?}");
}

#[test]
fn typewriter_rich_text_initial_mount_and_paused_reduced_motion_outputs() {
    use std::time::Duration;

    let source = r#"@fret(1)
export component Main() {
    col {
        typewriter &tw(key: "tw", speed: 10, paused: true) {
            rich_text(rich([span("Hello "), span("World", font_weight: 600)]), key: "tw_text") @wire(headless::Typewriter::Text) as part text
        }
        text(f"{&tw.revealed_chars}", key: "chars_view")
        row(key: "progress_view", opacity: &tw.progress)
        row(key: "revealing_view", disabled: &tw.revealing)
    }
}"#;
    let (mut tree, mut store, mut base) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let mut mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();

    let root = mount.root();
    let chars_view = find_by_key(&tree, &store, &mount, root, "chars_view").unwrap();
    let progress_view = find_by_key(&tree, &store, &mount, root, "progress_view").unwrap();
    let revealing_view = find_by_key(&tree, &store, &mount, root, "revealing_view").unwrap();

    // Initial mount stages (0, 0.0, true) for RichText without waiting for a second flush.
    assert_eq!(tree.text_content(chars_view).unwrap().as_str(), "0");
    assert_eq!(tree.style(progress_view).unwrap().opacity, 0.0);
    assert_eq!(
        mount.active_prop(&store, revealing_view, "disabled"),
        Some(UiValue::Bool(true))
    );

    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    base.advance(&mut tree, &mut store, 1, Duration::from_millis(500));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(tree.text_content(chars_view).unwrap().as_str(), "0");
    assert_eq!(tree.style(progress_view).unwrap().opacity, 0.0);
    assert_eq!(
        mount.active_prop(&store, revealing_view, "disabled"),
        Some(UiValue::Bool(true))
    );

    // Enabling reduced motion while paused completes the reveal during advance().
    tree.set_reduced_motion(true);
    base.advance(&mut tree, &mut store, 2, Duration::from_millis(16));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert_eq!(tree.text_content(chars_view).unwrap().as_str(), "11");
    assert_eq!(tree.style(progress_view).unwrap().opacity, 1.0);
    assert_eq!(
        mount.active_prop(&store, revealing_view, "disabled"),
        Some(UiValue::Bool(false))
    );

    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    let idle = allocation_counter::measure(|| {
        for _ in 0..16 {
            base.flush_with_mount_deltas(&mut tree, &mut store, &mut mount, |_, _, _, _| {
                panic!("completed rich_text typewriter must not emit mount deltas while idle")
            })
            .unwrap();
        }
    });
    assert_eq!(idle.bytes_total, 0, "{idle:?}");
}
