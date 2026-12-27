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
        base.push_toast_with_tone(&mut tree, deck, Toast::new(tone, None), tone)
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
    let [front, back] = [cards[0].node, cards[1].node];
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
        .push_toast_with_tone(&mut tree, deck, Toast::new("Saving", None), "info")
        .unwrap();
    let second = base
        .push_toast(&mut tree, deck, Toast::new("Sending", None))
        .unwrap();
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    check(&tree, front, info);
    check(&tree, back, Color::BLACK);

    assert!(base.settle_toast(
        &mut tree,
        deck,
        first,
        ToastOutcome::Success,
        Toast::new("Saved", None)
    ));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    check(&tree, front, success);
    check(&tree, back, Color::BLACK);
    assert!(base.settle_toast(
        &mut tree,
        deck,
        second,
        ToastOutcome::Error,
        Toast::new("Failed", None)
    ));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    check(&tree, front, success);
    check(&tree, back, danger);

    let third = base
        .push_toast_with_tone(&mut tree, deck, Toast::new("Queued", None), "info")
        .unwrap();
    assert!(base.dismiss_toast(&mut tree, deck, first));
    base.flush(&mut tree, &mut store, &mut mount).unwrap();
    assert!(
        base.toast_presentations(deck)
            .map(|entry| (entry.id, entry.node))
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
            ControlInput {
                target,
                source: ChangeSource::Keyboard,
                seat: SeatId::PRIMARY,
                event: ControlEvent::Activate,
            },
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
            ControlInput {
                target,
                source: ChangeSource::Keyboard,
                seat: SeatId::PRIMARY,
                event: ControlEvent::Activate,
            },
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
        WriteOutcome::Rejected(WriteRejection {
            code: "locked".into(),
            message: "Locked".into()
        }),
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
        .push_toast_with_tone(&mut tree, deck, Toast::new("Saving", None), "info")
        .unwrap();
    base.push_toast_with_tone(&mut tree, deck, Toast::new("Alert", None), "danger")
        .unwrap();
    base.flush(&mut tree, &mut store, &mut mount).unwrap();

    let slot_text =
        |tree: &UiTree, store: &DataStore, mount: &fret_data::patch::MountedBlueprint, key| {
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
        Toast::new("Saved", None)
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
