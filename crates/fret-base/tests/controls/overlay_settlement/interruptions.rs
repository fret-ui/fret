use super::*;
use fret_base::OverlayExitReason;
use fret_core::behaviors::MotionProperty;
use fret_data::frame::SettlementOutcome;

#[test]
fn t07_rejected_child_dismiss_can_retry_and_never_restores_a_recycled_trigger() {
    for (delete, move_focus) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut s = Scene::new(
            r#"@fret(1)
extern shown: Bool
export component Main() {
    dialog(default_open: true) {
        col(key: "dialog", w: 300px, h: 180px) @wire(headless::Dialog::Content) as export part content {
            button(key: "other", w: 100px, h: 24px)
            button(key: "fallback", autofocus: true, w: 120px, h: 30px) @wire(headless::Dialog::Close) as export part close
            row(key: "row") {
                select(key: "select", open <=> shown) {
                    button(key: "trigger", w: 120px, h: 30px) @wire(headless::Select::Trigger) as export part trigger
                    col(key: "options", w: 140px, h: 40px) @wire(headless::Select::Content) as export part content {
                        text("A", item_key: "a") @wire(headless::Select::Option) as export part option
                    }
                }
            }
        }
    }
}
"#,
        );
        let (dialog, options, trigger, fallback) = (
            s.node("dialog"),
            s.node("options"),
            s.node("trigger"),
            s.node("fallback"),
        );
        let parent = s.tree.opening_id(dialog).unwrap();
        assert!(s.tree.set_focus_in(s.root(), trigger));
        s.set("shown", true);
        s.flush();
        s.layout();
        let child = s.tree.opening_id(options).unwrap();
        let mut observer = s.base.observe_overlay_exit(&s.tree, child).unwrap();
        let mut prior = None;
        for outcome in [
            SettlementOutcome::Rejected,
            SettlementOutcome::Applied { revision: 2 },
        ] {
            s.input(crate::common::key_down(KeyCode::Escape));
            let actions = s
                .store
                .publish_frame(&mut s.tree, [])
                .unwrap()
                .into_actions()
                .collect::<Vec<_>>();
            let [
                UiAction::SetPath {
                    source,
                    tx,
                    mode: EditMode::Absolute(UiValue::Bool(false)),
                    ..
                },
            ] = actions.as_slice()
            else {
                panic!("{actions:?}")
            };
            assert_eq!(*source, s.node("select"));
            assert_ne!(prior, Some(*tx));
            prior = Some(*tx);
            assert_eq!(s.tree.opening_id(dialog), Some(parent));
            assert_eq!(s.tree.opening_id(options), Some(child));
            assert!(observer.take_completed(&s.tree).is_none());
            if move_focus && matches!(outcome, SettlementOutcome::Applied { .. }) {
                let other = s.node("other");
                assert!(s.tree.set_focus_in(s.root(), other));
                assert_eq!(s.tree.focused(), Some(other));
                assert_eq!(s.tree.opening_id(options), Some(child));
            }
            let writer = s.tree.occupant_id(*source).unwrap();
            assert!(
                s.base
                    .settle_collection_open_request(&s.tree, writer, *tx, outcome)
            );
            s.input(InputEvent::KeyUp {
                stroke: KeyStroke::logical(KeyCode::Escape, Default::default()),
            });
        }
        if delete {
            assert!(s.tree.remove_subtree(trigger));
        } else {
            assert!(s.tree.retire_occupant(trigger).is_some());
        }
        s.set("shown", false);
        s.flush();
        s.layout();
        assert_eq!(s.tree.opening_id(dialog), Some(parent));
        assert_eq!(s.tree.opening_id(options), None);
        assert_eq!(observer.take_completed(&s.tree).unwrap().opening(), child);
        let expected = if move_focus {
            s.node("other")
        } else {
            fallback
        };
        assert_eq!(
            s.tree.focused(),
            Some(expected),
            "delete={delete} move_focus={move_focus}"
        );
        s.input(crate::common::key_down(KeyCode::Escape));
        assert_eq!(s.tree.opening_id(dialog), None);
    }
}

const MOTION: &str = r#"@fret(1)
extern shown: Bool
keyframes enter { from { opacity: 0.0 } to { opacity: 1.0 } }
keyframes exit { from { opacity: 1.0 } to { opacity: 0.0 } }
action dismissed() = "dismissed"
export component Main() {
    col(w: 480px, h: 360px, pad: 24px) {
        @CONTROL@ {
            button(key: "trigger", w: 90px, h: 30px) @wire(headless::POPUP_TYPE::Trigger) as export part trigger
            col(key: "panel", w: 120px, h: 60px, hit: .opaque)
                @animation(frames: enter, duration: 120ms, track: "popup.enter", curve: .ease_out, phase: .enter)
                @animation(frames: exit, duration: 100ms, track: "popup.exit", curve: .ease_in, phase: .exit)
                @wire(headless::POPUP_TYPE::Content) as export part content {
                on dismiss => emit dismissed()
                text("Ready", key: "status", aria_live: .polite, h: 12px)
                @BODY@
            }
        }
    }
}
"#;

const CADENCES: [u64; 3] = [16_666_667, 8_333_333, 100_000_000];

struct Clock {
    epoch: u64,
    now: u64,
    cadence: u64,
    live_root: Option<NodeId>,
    live_changes: Vec<(fret_core::OccupantId, String)>,
}
impl Clock {
    fn new(cadence: u64) -> Self {
        Self {
            epoch: 0,
            now: 8 * SECOND,
            cadence,
            live_root: None,
            live_changes: Vec::new(),
        }
    }
    fn step(&mut self, s: &mut Scene, ms: u64) {
        let mut remaining = ms * 1_000_000;
        loop {
            let dt = remaining.min(self.cadence);
            self.now += dt;
            self.epoch += 1;
            s.step_with_delta(self.epoch, self.now, dt as f32 / SECOND as f32);
            if let Some(root) = self.live_root {
                // Live regions publish semantic changes. A stable label on the
                // same occupant must survive motion without a new publication.
                for &node in s.tree.children(root) {
                    let Some(semantic) = s.tree.semantic_node(node) else {
                        continue;
                    };
                    if !matches!(
                        semantic.live,
                        Some(
                            fret_core::semantics::LiveRegion::Polite
                                | fret_core::semantics::LiveRegion::Assertive
                        )
                    ) || semantic
                        .flags
                        .contains(fret_core::semantics::SemanticsFlags::HIDDEN)
                    {
                        continue;
                    }
                    let Some(label) = semantic
                        .label
                        .as_deref()
                        .or_else(|| s.tree.text_content(node).map(|text| text.as_str()))
                    else {
                        continue;
                    };
                    let owner = s.tree.occupant_id(node).unwrap();
                    if self
                        .live_changes
                        .iter()
                        .rev()
                        .find(|(id, _)| *id == owner)
                        .is_none_or(|(_, previous)| previous != label)
                    {
                        self.live_changes.push((owner, label.to_owned()));
                    }
                }
            }
            remaining -= dt;
            if remaining == 0 {
                break;
            }
        }
    }
    fn idle(&mut self, s: &mut Scene) {
        // The tooltip warm group retains a one-shot 400 ms grace deadline.
        self.step(s, 500);
        for _ in 0..2 {
            self.step(s, 0);
            assert_eq!(
                s.tree.surface_wake_demand(s.root(), self.now).demand,
                WakeDemand::Parked
            );
            assert_eq!(
                s.base
                    .surface_timer_wake_demand(&s.tree, s.root(), self.now)
                    .demand,
                WakeDemand::Parked
            );
        }
    }
}

fn held_escape(s: &mut Scene) {
    let stroke = KeyStroke::logical(KeyCode::Escape, Default::default());
    s.input(InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: true,
    });
    s.input(InputEvent::KeyUp { stroke });
}

#[test]
fn t08_t20_reversing_floating_exits_are_isolated_by_opening() {
    for (kind, controller) in [
        ("tooltip", "Tooltip"),
        ("popover", "Popover"),
        ("menu", "Menu"),
        ("drawer", "Drawer"),
    ] {
        for cadence in CADENCES {
            for reduced in [false, true] {
                let body = match kind {
                    "menu" => {
                        "menu_item(key: \"entry\", h: 30px) @wire(headless::Menu::Entry) as export part entry"
                    }
                    "drawer" => {
                        "button(key: \"entry\", h: 30px) @wire(headless::Drawer::Close) as export part close"
                    }
                    _ => "text(\"Info\")",
                };
                let src = MOTION
                    .replace("@CONTROL@", &format!("{kind}(open: shown)"))
                    .replace("POPUP_TYPE", controller)
                    .replace("@BODY@", body);
                let mut s = Scene::new(&src);
                s.tree.set_reduced_motion(reduced);
                let mut clock = Clock::new(cadence);
                let panel = s.node("panel");
                clock.live_root = Some(panel);
                let mut messages = s.tree.subscribe_a11y_announcements(s.root());
                s.set("shown", true);
                clock.step(&mut s, 0);
                clock.step(&mut s, 150);
                assert_eq!(
                    clock.live_changes.len(),
                    1,
                    "{kind} {:?}",
                    clock.live_changes
                );
                assert_eq!(clock.live_changes[0].1, "Ready");
                for cycle in 0..3 {
                    let old = s
                        .base
                        .floating_opening(&s.tree, panel)
                        .unwrap_or_else(|| panic!("{kind} {cycle}"));
                    let mut observer = s.base.observe_overlay_exit(&s.tree, old).unwrap();
                    assert!(observer.take_completed(&s.tree).is_none());
                    let point = s.point("panel");
                    s.input(crate::common::key_down(KeyCode::Escape));
                    let actions = s
                        .store
                        .publish_frame(&mut s.tree, [])
                        .unwrap()
                        .into_actions()
                        .collect::<Vec<_>>();
                    if kind == "drawer" {
                        assert!(
                            matches!(actions.as_slice(), [UiAction::Trigger { .. }]),
                            "{actions:?}"
                        );
                        assert_eq!(s.tree.opening_id(panel), Some(old));
                    }
                    s.set("shown", false);
                    clock.step(&mut s, 0);
                    clock.step(&mut s, 35);
                    assert_eq!(s.tree.opening_id(panel), None);
                    let hit = s.tree.hit_test(s.root(), point);
                    assert!(
                        !std::iter::successors(hit, |&node| s.tree.parent(node))
                            .any(|node| node == panel)
                    );
                    let opacity = |s: &mut Scene| {
                        s.tree
                            .motion_sample(panel, MotionProperty::Opacity)
                            .unwrap()[0]
                    };
                    let before = if reduced {
                        assert_eq!(
                            observer.take_completed(&s.tree).unwrap().reason(),
                            OverlayExitReason::Finished
                        );
                        None
                    } else {
                        assert_eq!(
                            s.tree.retained_opening_id(panel),
                            Some(old),
                            "{kind} {cycle}"
                        );
                        assert!(observer.take_completed(&s.tree).is_none());
                        let sample = opacity(&mut s);
                        assert!(sample > 0.0 && sample < 1.0, "{kind} {sample}");
                        Some(sample)
                    };
                    s.set("shown", true);
                    clock.step(&mut s, 0);
                    let current = s.tree.opening_id(panel).unwrap();
                    assert_ne!(old, current);
                    if let Some(before) = before {
                        assert!(
                            (opacity(&mut s) - before).abs() < 0.01,
                            "{kind} {before} -> {}",
                            opacity(&mut s)
                        );
                        let completion = observer.take_completed(&s.tree).unwrap();
                        assert_eq!(completion.root(), panel);
                        assert_eq!(completion.opening(), old);
                        assert_eq!(completion.reason(), OverlayExitReason::Superseded);
                    }
                    assert!(observer.take_completed(&s.tree).is_none());
                    assert!(!s.tree.close_presentation(old));
                    held_escape(&mut s);
                    assert!(
                        s.store
                            .publish_frame(&mut s.tree, [])
                            .unwrap()
                            .actions
                            .is_empty()
                    );
                    clock.step(&mut s, 150);
                    assert_eq!(s.tree.opening_id(panel), Some(current));
                    assert_eq!(s.tree.style(panel).unwrap().opacity, 1.0);
                    assert!(messages.pull(&s.tree).is_empty());
                    assert_eq!(clock.live_changes.len(), 1, "{kind} {cycle}");
                }
                let opening = s.tree.opening_id(panel).unwrap();
                let mut observer = s.base.observe_overlay_exit(&s.tree, opening).unwrap();
                s.set("shown", false);
                clock.idle(&mut s);
                let completed = observer.take_completed(&s.tree).unwrap();
                assert_eq!(completed.opening(), opening);
                assert_eq!(completed.reason(), OverlayExitReason::Finished);
                assert!(observer.take_completed(&s.tree).is_none());
            }
        }
    }
}

#[test]
fn t20_toast_slot_exit_is_inert_and_old_deadline_cannot_dismiss_a_new_alert() {
    const CARDS: &str = r#"@fret(1)
keyframes enter { from { opacity: 0.0 } to { opacity: 1.0 } }
keyframes exit { from { opacity: 1.0 } to { opacity: 0.0 } }
export component Main() {
    col(w: 480px, h: 360px) {
        toast_viewport(key: "deck", w: 200px, h: 100px) {
            @CARD@
            @CARD@
        }
    }
}
"#;
    let src = CARDS.replace(
        "@CARD@",
        r#"row(w: 160px, h: 40px, hit: .opaque)
        @animation(frames: enter, duration: 120ms, track: "card.enter", phase: .enter)
        @animation(frames: exit, duration: 100ms, track: "card.exit", phase: .exit)
        @wire(headless::ToastViewport::Item) as export part item"#,
    );
    for cadence in CADENCES {
        for reduced in [false, true] {
            let mut s = Scene::new(&src);
            s.tree.set_reduced_motion(reduced);
            let mut clock = Clock::new(cadence);
            clock.live_root = Some(s.node("deck"));
            let deck = s.base.control(s.node("deck")).unwrap();
            clock.step(&mut s, 0);
            for cycle in 0..3 {
                let old = s
                    .base
                    .push_toast(
                        &mut s.tree,
                        deck,
                        Toast::new("Old", Some(Duration::from_millis(230))),
                    )
                    .unwrap();
                clock.step(&mut s, 0);
                clock.step(&mut s, 150);
                let card = s
                    .base
                    .toast_presentations(deck)
                    .next()
                    .unwrap()
                    .node
                    .unwrap();
                let owner = s.tree.occupant_id(card).unwrap();
                let point = crate::common::center(&s.tree, card);
                assert_eq!(s.tree.hit_test(s.root(), point), Some(card));
                assert!(s.base.dismiss_toast(&mut s.tree, deck, old));
                clock.step(&mut s, 0);
                clock.step(&mut s, 35);
                assert_ne!(s.tree.hit_test(s.root(), point), Some(card));
                let exiting_opacity = (!reduced).then(|| {
                    let sample = s.tree.motion_sample(card, MotionProperty::Opacity).unwrap()[0];
                    assert!(sample > 0.0 && sample < 1.0);
                    sample
                });
                let message = format!("New {cycle}");
                let mut alert = Toast::new(message.as_str(), None);
                alert.urgent = true;
                let new = s.base.push_toast(&mut s.tree, deck, alert).unwrap();
                assert_ne!(old, new);
                clock.step(&mut s, 0);
                let next = s
                    .base
                    .toast_presentations(deck)
                    .next()
                    .unwrap()
                    .node
                    .unwrap();
                assert_ne!(s.tree.occupant_id(next), Some(owner));
                if let Some(before) = exiting_opacity {
                    assert_ne!(next, card);
                    let after = s.tree.motion_sample(card, MotionProperty::Opacity).unwrap()[0];
                    assert!((after - before).abs() < 0.01, "{before} -> {after}");
                    assert_ne!(s.tree.hit_test(s.root(), point), Some(card));
                }
                assert!(s.tree.set_accessibility_focus(s.root(), next));
                held_escape(&mut s);
                assert!(!s.base.dismiss_toast(&mut s.tree, deck, old));
                clock.step(&mut s, 160);
                let live = s.base.toast_presentations(deck).next().unwrap();
                assert_eq!(
                    (live.id, live.interactive, live.timer),
                    (new, true, ToastTimer::Persistent)
                );
                assert_eq!(live.node, Some(next));
                assert_eq!(
                    s.tree
                        .children(s.node("deck"))
                        .iter()
                        .filter_map(|&node| s.tree.semantic_node(node))
                        .filter(|node| node.live
                            == Some(fret_core::semantics::LiveRegion::Assertive)
                            && node.label.as_deref() == Some(message.as_str()))
                        .count(),
                    1
                );
                assert_eq!(
                    clock
                        .live_changes
                        .iter()
                        .filter(|(_, label)| label == &message)
                        .count(),
                    1
                );
                assert!(s.base.dismiss_toast(&mut s.tree, deck, new));
                clock.idle(&mut s);
                assert_eq!(s.base.toast_presentations(deck).count(), 0);
            }
        }
    }
}

#[test]
fn observers_are_independent_across_foreign_trees_delayed_reopens_and_removal() {
    let src = MOTION
        .replace("@CONTROL@", "popover(open: shown)")
        .replace("POPUP_TYPE", "Popover")
        .replace("@BODY@", "");
    let mut s = Scene::new(&src);
    let foreign = UiTree::new();
    let panel = s.node("panel");
    let mut clock = Clock::new(CADENCES[0]);
    s.set("shown", true);
    clock.step(&mut s, 150);
    let first = s.tree.opening_id(panel).unwrap();
    assert!(s.base.observe_overlay_exit(&foreign, first).is_none());
    let mut immediate = s.base.observe_overlay_exit(&s.tree, first).unwrap();
    let mut delayed = s.base.observe_overlay_exit(&s.tree, first).unwrap();
    for cycle in 0..3 {
        s.set("shown", false);
        clock.step(&mut s, 35);
        s.set("shown", true);
        clock.step(&mut s, 150);
        if cycle == 0 {
            let completion = immediate.take_completed(&s.tree).unwrap();
            assert_eq!(completion.opening(), first);
            assert_eq!(completion.reason(), OverlayExitReason::Superseded);
        }
        assert!(immediate.take_completed(&s.tree).is_none());
    }
    assert!(delayed.take_completed(&foreign).is_none());
    let completion = delayed.take_completed(&s.tree).unwrap();
    assert_eq!(completion.opening(), first);
    assert_eq!(completion.reason(), OverlayExitReason::Superseded);
    assert!(delayed.take_completed(&s.tree).is_none());
    let current = s.tree.opening_id(panel).unwrap();
    let mut removed = s.base.observe_overlay_exit(&s.tree, current).unwrap();
    assert!(s.tree.remove_subtree(panel));
    let completion = removed.take_completed(&s.tree).unwrap();
    assert_eq!(completion.reason(), OverlayExitReason::Removed);
    assert_eq!(completion.opening(), current);
    assert!(removed.take_completed(&s.tree).is_none());
}

#[test]
fn t20_single_slot_reuse_interleaves_short_timeouts_and_urgent_announcements() {
    for cadence in CADENCES {
        let mut s = Scene::new(
            r#"@fret(1)
export component Main() {
    toast_viewport(key: "deck", w: 200px, h: 100px) {
        row(key: "card", w: 160px, h: 40px, hit: .opaque) @wire(headless::ToastViewport::Item) as export part item
    }
}"#,
        );
        let mut clock = Clock::new(cadence);
        clock.live_root = Some(s.node("deck"));
        let deck = s.base.control(s.node("deck")).unwrap();
        let slot = s.node("card");
        clock.step(&mut s, 0);
        for timeout in [40, 65, 90] {
            let old = s
                .base
                .push_toast(
                    &mut s.tree,
                    deck,
                    Toast::new("Short", Some(Duration::from_millis(timeout))),
                )
                .unwrap();
            clock.step(&mut s, 0);
            let owner = s.tree.occupant_id(slot).unwrap();
            assert_eq!(
                s.base.toast_presentations(deck).next().unwrap().node,
                Some(slot)
            );
            clock.step(&mut s, 35);
            let message = format!("Urgent {timeout}");
            let mut alert = Toast::new(message.as_str(), None);
            alert.urgent = true;
            let next = s.base.push_toast(&mut s.tree, deck, alert).unwrap();
            clock.step(&mut s, timeout - 35);
            clock.step(&mut s, 110);
            assert!(!s.base.dismiss_toast(&mut s.tree, deck, old));
            let live = s.base.toast_presentations(deck).next().unwrap();
            assert_eq!(
                (live.node, live.id, live.timer),
                (Some(slot), next, ToastTimer::Persistent)
            );
            assert_ne!(s.tree.occupant_id(slot), Some(owner));
            assert!(s.base.dismiss_toast(&mut s.tree, deck, next));
            clock.idle(&mut s);
            assert_eq!(
                clock
                    .live_changes
                    .iter()
                    .filter(|(_, label)| label == &message)
                    .count(),
                1
            );
        }
    }
}
