use fret_core::{
    ActionId, ChangeSource, CommandDescriptor, EditMode, EditPhase, KeyCode, OccupantId, SeatId,
    TransactionId, UiAction,
};
use fret_data::{UiValue, frame::SettlementOutcome};

use super::Scene;

const RUN: ActionId = ActionId(710);
const PALETTE: &str = r#"@fret(1)
extern shown: Bool
export component Main() {
    col {
        button(key: "editor", w: 130px, h: 24px)
        button(key: "outside", w: 130px, h: 24px)
        command_palette(key: "palette", open <=> shown) {
            button(key: "launcher", w: 130px, h: 24px) @wire(headless::CommandPalette::Trigger) as export part trigger
            col(key: "panel", w: 160px, h: 70px) @wire(headless::CommandPalette::Content) as export part content {
                text_input(key: "search", w: 160px, h: 24px) @wire(headless::CommandPalette::Input) as export part input
                col @wire(headless::CommandPalette::Results) as export part results {
                    text(key: "result", w: 160px, h: 24px) @wire(headless::CommandPalette::Option) as export part option
                }
            }
        }
    }
}
"#;

fn palette() -> Scene {
    let mut scene = Scene::new(PALETTE, &[("shown", false.into())]);
    for (key, value) in [("editor", 11), ("outside", 22), ("launcher", 33)] {
        let node = scene.node(key);
        scene
            .tree
            .set_command_entity(node, Some(UiValue::I64(value)));
    }
    scene
        .tree
        .commands_mut()
        .register(CommandDescriptor::new(RUN, "Run command"));
    scene
}

fn opening(scene: &Scene) -> Option<u64> {
    scene.tree.layer_open_generation(scene.node("panel"))
}

fn open_receipt(scene: &mut Scene) -> (OccupantId, TransactionId) {
    let actions = scene.actions();
    let [
        UiAction::SetPath {
            source,
            tx,
            path,
            phase: EditPhase::Commit,
            mode: EditMode::Absolute(UiValue::Bool(true)),
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("expected one open request, got {actions:?}")
    };
    assert_eq!(*source, scene.node("palette"));
    assert_eq!(*path, scene.store.path("shown"));
    (scene.tree.occupant_id(*source).unwrap(), *tx)
}

fn accept_visibility(scene: &mut Scene, (owner, tx): (OccupantId, TransactionId), shown: bool) {
    let path = scene.store.path("shown");
    assert!(scene.store.set(path, shown.into()));
    let revision = scene.store.revision(path).unwrap();
    assert!(scene.base.settle_collection_open_request(
        &scene.tree,
        owner,
        tx,
        SettlementOutcome::Applied { revision }
    ));
    scene.flush();
}

#[test]
fn palette_plain_open_receipt_cannot_take_focus_after_the_invocation_stales() {
    for return_to_invoker in [false, true] {
        let mut scene = palette();
        scene.focus("launcher");
        assert!(scene.key(KeyCode::Enter).consumed);
        let request = open_receipt(&mut scene);
        assert_eq!(opening(&scene), None);
        scene.focus("outside");
        let focus = if return_to_invoker {
            "launcher"
        } else {
            "outside"
        };
        scene.focus(focus);
        accept_visibility(&mut scene, request, true);
        scene.advance_to(300);
        scene.flush();
        assert_eq!(opening(&scene), None);
        assert_eq!(scene.tree.focused(), Some(scene.node(focus)));
        assert!(scene.actions().is_empty());

        let id = scene.control("palette");
        assert!(scene.base.open_collection(
            &mut scene.tree,
            scene.mount.root(),
            id,
            SeatId::PRIMARY
        ));
        assert!(opening(&scene).is_some());
        assert_eq!(scene.tree.focused(), Some(scene.node("search")));
        let context = scene
            .tree
            .layer_command_context(scene.node("panel"), SeatId::PRIMARY)
            .unwrap();
        assert_eq!(context.target(), scene.node(focus));
    }
}

#[test]
fn controlled_palette_uses_the_invocation_context_snapshot_on_acceptance() {
    let mut scene = palette();
    scene.focus("editor");
    let id = scene.control("palette");
    assert!(
        scene
            .base
            .open_collection(&mut scene.tree, scene.mount.root(), id, SeatId::PRIMARY)
    );
    let request = open_receipt(&mut scene);
    let editor = scene.node("editor");
    accept_visibility(&mut scene, request, true);
    assert!(opening(&scene).is_some());
    let context = scene
        .tree
        .layer_command_context(scene.node("panel"), SeatId::PRIMARY)
        .unwrap();
    assert_eq!(context.target(), editor);
    assert_eq!(context.entity(), Some(&UiValue::I64(11)));
}

#[test]
fn controlled_palette_drops_an_open_with_a_stale_invocation_context() {
    let mut scene = palette();
    scene.focus("editor");
    let id = scene.control("palette");
    assert!(
        scene
            .base
            .open_collection(&mut scene.tree, scene.mount.root(), id, SeatId::PRIMARY)
    );
    let request = open_receipt(&mut scene);
    let editor = scene.node("editor");
    let focus_revision = scene.tree.focus_revision_for_seat(SeatId::PRIMARY);
    scene
        .tree
        .set_command_entity(editor, Some(UiValue::I64(99)));
    assert_eq!(
        scene.tree.focus_revision_for_seat(SeatId::PRIMARY),
        focus_revision
    );
    accept_visibility(&mut scene, request, true);
    assert_eq!(opening(&scene), None);
    assert_eq!(scene.tree.focused(), Some(editor));
    assert!(scene.actions().is_empty());
}

#[test]
fn palette_close_veto_preserves_the_opening_and_allows_exactly_one_new_execution() {
    let mut scene = palette();
    scene.focus("editor");
    let shown = scene.store.path("shown");
    assert!(scene.store.set(shown, true.into()));
    scene.flush();
    let live = opening(&scene).unwrap();
    let editor = scene.node("editor");
    let search = scene.node("search");
    assert_eq!(scene.tree.focused(), Some(search));
    assert_eq!(
        scene.tree.semantic_node(search).unwrap().active_descendant,
        Some(scene.node("result"))
    );
    let command_and_close = |scene: &mut Scene| {
        let actions = scene.actions();
        let [
            UiAction::Trigger {
                action: RUN,
                source,
                source_kind: ChangeSource::Keyboard,
                command_context: Some(context),
                ..
            },
            UiAction::SetPath {
                source: root,
                path,
                tx,
                phase: EditPhase::Commit,
                mode: EditMode::Absolute(UiValue::Bool(false)),
                ..
            },
        ] = actions.as_slice()
        else {
            panic!("expected one command and one close request, got {actions:?}")
        };
        assert_eq!(*source, editor);
        assert_eq!(context.entity(), Some(&UiValue::I64(11)));
        assert_eq!(*path, shown);
        (scene.tree.occupant_id(*root).unwrap(), *tx)
    };

    assert!(scene.key(KeyCode::Enter).consumed);
    let (owner, denied) = command_and_close(&mut scene);
    scene.key(KeyCode::Enter);
    scene.advance_to(16);
    scene.key(KeyCode::Enter);
    assert!(scene.actions().is_empty());
    assert_eq!(opening(&scene), Some(live));
    assert!(scene.base.settle_collection_open_request(
        &scene.tree,
        owner,
        denied,
        SettlementOutcome::Rejected
    ));
    scene.flush();
    assert_eq!(opening(&scene), Some(live));
    assert_eq!(scene.tree.focused(), Some(search));
    assert!(scene.actions().is_empty());

    assert!(scene.key(KeyCode::Enter).consumed);
    let (retry_owner, retry) = command_and_close(&mut scene);
    assert_eq!(retry_owner, owner);
    assert_ne!(retry, denied);
    assert!(!scene.base.settle_collection_open_request(
        &scene.tree,
        owner,
        denied,
        SettlementOutcome::Rejected
    ));
    assert_eq!(opening(&scene), Some(live));
    scene.advance_to(32);
    scene.key(KeyCode::Enter);
    assert!(scene.actions().is_empty());
    accept_visibility(&mut scene, (owner, retry), false);
    assert_eq!(opening(&scene), None);
    assert_eq!(scene.tree.focused(), Some(editor));
    assert!(scene.actions().is_empty());

    assert!(scene.store.set(shown, true.into()));
    scene.flush();
    assert!(opening(&scene).is_some_and(|generation| generation != live));
    assert_eq!(scene.tree.focused(), Some(search));
    assert!(scene.actions().is_empty());
}

const CMDK_PALETTE: &str = r#"@fret(1)
struct ItemMeta {
    id: RowKey
    keywords: String? = null
    always_visible: Bool = false
}
extern shown: Bool
extern has_parent: Bool
extern query: String
extern meta: List<ItemMeta>
action go_back() = "palette.back"
export component Main() {
    col {
        button(key: "outside", w: 130px, h: 24px)
        command_palette(
            key: "palette",
            open <=> shown,
            query: query,
            authored_results: true,
            wrap_navigation: true,
            has_parent_page: has_parent,
            item_metadata: meta,
        ) {
            on back => emit go_back()
            button(key: "launcher", w: 130px, h: 24px) @wire(headless::CommandPalette::Trigger) as export part trigger
            col(key: "panel", w: 320px, h: 240px) @wire(headless::CommandPalette::Content) as export part content {
                text_input(key: "search", w: 300px, h: 24px) @wire(headless::CommandPalette::Input) as export part input
                col(key: "results") @wire(headless::CommandPalette::Results) as export part results {
                    text("No matches", key: "empty") @wire(headless::CommandPalette::Empty) as export part empty
                    col(key: "grp_nav") @wire(headless::CommandPalette::Group) as export part group {
                        text("Navigation", key: "grp_nav_lbl") @wire(headless::CommandPalette::GroupLabel) as export part group_label
                        row(key: "opt_tasks", item_key: 1u64, w: 300px, h: 24px) @wire(headless::CommandPalette::Option) as export part option {
                            text("Go to Tasks", key: "lbl_tasks") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                        }
                        row(key: "opt_analytics", item_key: 2u64, w: 300px, h: 24px) @wire(headless::CommandPalette::Option) as export part option {
                            text("Open Analytics", key: "lbl_analytics") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                        }
                    }
                    col(key: "grp_pref") @wire(headless::CommandPalette::Group) as export part group {
                        text("Preferences", key: "grp_pref_lbl") @wire(headless::CommandPalette::GroupLabel) as export part group_label
                        row(key: "opt_theme", item_key: 3u64, w: 300px, h: 24px) @wire(headless::CommandPalette::Option) as export part option {
                            text("切换深色主题", key: "lbl_theme") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                        }
                        row(key: "opt_fallback", item_key: 4u64, w: 300px, h: 24px) @wire(headless::CommandPalette::Option) as export part option {
                            text("Search workspace", key: "lbl_fallback") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                        }
                    }
                }
            }
        }
    }
}
"#;

fn cmdk_meta() -> UiValue {
    let record = |pairs: &[(&str, UiValue)]| {
        UiValue::Object(std::sync::Arc::new(
            pairs
                .iter()
                .map(|(k, v)| ((*k).into(), v.clone()))
                .collect(),
        ))
    };
    UiValue::List(std::sync::Arc::from([
        record(&[
            ("id", 3u64.into()),
            ("keywords", "dark theme appearance".into()),
            ("always_visible", false.into()),
        ]),
        record(&[
            ("id", 4u64.into()),
            ("keywords", UiValue::Null),
            ("always_visible", true.into()),
        ]),
    ]))
}

#[test]
fn cmdk_groups_auto_hide_highlights_keywords_and_always_visible_fallback() {
    use fret_core::text::{FontWeight, TextContent};
    let mut scene = Scene::new(
        CMDK_PALETTE,
        &[
            ("shown", true.into()),
            ("has_parent", false.into()),
            ("query", "".into()),
            ("meta", cmdk_meta()),
        ],
    );
    let grp_nav = scene.node("grp_nav");
    let grp_pref = scene.node("grp_pref");
    assert!(scene.tree.eligibility(grp_nav).is_painted());
    assert!(scene.tree.eligibility(grp_pref).is_painted());
    assert_eq!(
        scene.tree.state_attr(grp_nav, "data-group-position"),
        Some("first")
    );
    assert_eq!(
        scene.tree.state_attr(grp_pref, "data-group-position"),
        Some("subsequent")
    );

    // Cross-field Chinese + English keyword query hides Navigation group completely,
    // promotes Preferences to "first", highlights "主题" in bold, and keeps fallback visible.
    let q = scene.store.path("query");
    assert!(scene.store.set(q, "dark 主题".into()));
    scene.flush();
    assert!(!scene.tree.eligibility(grp_nav).is_painted());
    assert!(scene.tree.eligibility(grp_pref).is_painted());
    assert_eq!(
        scene.tree.state_attr(grp_pref, "data-group-position"),
        Some("first")
    );
    assert!(!scene.tree.eligibility(scene.node("empty")).is_painted());
    assert!(scene.tree.eligibility(scene.node("opt_theme")).is_painted());
    assert!(
        scene
            .tree
            .eligibility(scene.node("opt_fallback"))
            .is_painted()
    );
    assert_eq!(
        scene
            .tree
            .state_attr(scene.node("opt_theme"), "data-match-graphemes"),
        Some("4:6")
    );
    match scene.tree.text_content(scene.node("lbl_theme")) {
        Some(TextContent::Rich(rich)) => {
            assert_eq!(rich.text.as_str(), "切换深色主题");
            assert_eq!(rich.spans.len(), 1);
            assert_eq!(&rich.text[rich.spans[0].range.clone()], "主题");
            assert_eq!(rich.spans[0].weight, Some(FontWeight::new(700.0)));
        }
        other => panic!("expected bold RichText highlight, got {other:?}"),
    }

    // Unmatched query still retains always_visible fallback row and hides empty state.
    assert!(scene.store.set(q, "zzz-no-match".into()));
    scene.flush();
    assert!(!scene.tree.eligibility(scene.node("opt_theme")).is_painted());
    assert!(
        scene
            .tree
            .eligibility(scene.node("opt_fallback"))
            .is_painted()
    );
    assert!(!scene.tree.eligibility(scene.node("empty")).is_painted());

    // Clearing query restores plain text and both groups.
    assert!(scene.store.set(q, "".into()));
    scene.flush();
    assert!(scene.tree.eligibility(grp_nav).is_painted());
    assert!(matches!(
        scene.tree.text_content(scene.node("lbl_theme")),
        Some(TextContent::Plain("切换深色主题"))
    ));
}

#[test]
fn cmdk_wrap_navigation_ctrl_np_and_alt_group_jump() {
    use fret_core::{InputEvent, KeyStroke, Modifiers, input::NavDirection};
    let mut scene = Scene::new(
        CMDK_PALETTE,
        &[
            ("shown", true.into()),
            ("has_parent", false.into()),
            ("query", "".into()),
            ("meta", cmdk_meta()),
        ],
    );
    let search = scene.node("search");
    let active = |scene: &Scene| scene.tree.semantic_node(search).unwrap().active_descendant;
    assert_eq!(active(&scene), Some(scene.node("opt_tasks")));

    // Wrap backward from first item to last item.
    assert!(scene.key(KeyCode::Arrow(NavDirection::Up)).consumed);
    assert_eq!(active(&scene), Some(scene.node("opt_fallback")));

    // Wrap forward from last item to first item via Ctrl+N.
    let ctrl_n = InputEvent::KeyDown {
        stroke: KeyStroke::logical(
            KeyCode::Character("n".into()),
            Modifiers {
                ctrl: true,
                ..Default::default()
            },
        ),
        repeat: false,
    };
    assert!(scene.send(ctrl_n).consumed);
    assert_eq!(active(&scene), Some(scene.node("opt_tasks")));

    // Alt+Down jumps straight to the first item of the second group ("opt_theme").
    let alt_down = InputEvent::KeyDown {
        stroke: KeyStroke::logical(
            KeyCode::Arrow(NavDirection::Down),
            Modifiers {
                alt: true,
                ..Default::default()
            },
        ),
        repeat: false,
    };
    assert!(scene.send(alt_down).consumed);
    assert_eq!(active(&scene), Some(scene.node("opt_theme")));

    // Ctrl+P moves up one item back into group 1 ("opt_analytics").
    let ctrl_p = InputEvent::KeyDown {
        stroke: KeyStroke::logical(
            KeyCode::Character("p".into()),
            Modifiers {
                ctrl: true,
                ..Default::default()
            },
        ),
        repeat: false,
    };
    assert!(scene.send(ctrl_p).consumed);
    assert_eq!(active(&scene), Some(scene.node("opt_analytics")));
}

#[test]
fn cmdk_nested_page_back_on_escape_and_empty_backspace_plus_custom_matcher() {
    use fret_base::{CommandMatcher, DefaultCommandMatcher, FuzzyMatch};
    use smol_str::SmolStr;
    use std::sync::Arc;

    struct PinyinMatcher;
    impl CommandMatcher for PinyinMatcher {
        fn match_command(
            &self,
            label: &str,
            aliases: &[SmolStr],
            query: &str,
        ) -> Option<FuzzyMatch> {
            if label == "切换深色主题" && query.eq_ignore_ascii_case("qhszt") {
                return Some(FuzzyMatch {
                    score: 500,
                    byte_ranges: std::iter::once(0..label.len()).collect(),
                    grapheme_ranges: std::iter::once(0..6).collect(),
                });
            }
            DefaultCommandMatcher.match_command(label, aliases, query)
        }
    }

    let mut scene = Scene::new(
        CMDK_PALETTE,
        &[
            ("shown", true.into()),
            ("has_parent", true.into()),
            ("query", "".into()),
            ("meta", cmdk_meta()),
        ],
    );
    let back_action = scene.store.action_interner_mut().intern("palette.back");
    assert!(opening(&scene).is_some());

    // Escape in nested page emits `back` without closing the modal.
    assert!(scene.key(KeyCode::Escape).consumed);
    assert!(opening(&scene).is_some());
    assert!(matches!(
        scene.actions().as_slice(),
        [UiAction::Trigger { action, .. }] if *action == back_action
    ));

    // Backspace on empty query emits `back` without closing the modal.
    assert!(scene.key(KeyCode::Backspace).consumed);
    assert!(opening(&scene).is_some());
    assert!(matches!(
        scene.actions().as_slice(),
        [UiAction::Trigger { action, .. }] if *action == back_action
    ));

    // Once popped to root (has_parent = false), Escape requests modal close instead of `back`.
    let has_parent = scene.store.path("has_parent");
    assert!(scene.store.set(has_parent, false.into()));
    scene.flush();
    assert!(scene.key(KeyCode::Escape).consumed);
    assert!(scene.actions().iter().all(|action| !matches!(
        action,
        UiAction::Trigger { action, .. } if *action == back_action
    )));

    // Inject custom Pinyin CommandMatcher live while open.
    let q = scene.store.path("query");
    assert!(scene.store.set(q, "qhszt".into()));
    scene.flush();
    assert!(!scene.tree.eligibility(scene.node("opt_theme")).is_painted());

    scene
        .base
        .set_command_matcher(&mut scene.tree, Arc::new(PinyinMatcher));
    scene.flush();
    assert!(scene.tree.eligibility(scene.node("opt_theme")).is_painted());
    assert_eq!(
        scene
            .tree
            .state_attr(scene.node("opt_theme"), "data-match-graphemes"),
        Some("0:6")
    );
}
