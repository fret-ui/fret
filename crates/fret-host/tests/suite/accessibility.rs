use fret_core::EventKind;
use fret_core::input::CaptureRequest;
use std::sync::Arc;

use accesskit::{Action, ActionData, ActionRequest, Node, NodeId as AccessId, TreeId, TreeUpdate};
use accesskit_consumer::{NodeRef, Tree, TreeChangeHandler};
use fret_base::BaseRuntime;
use fret_core::{
    ActionId, ChangeSource, CommitPolicy, EditMode, EditPhase, NodeId, NodeKind, NodeStyle, PathId,
    UiAction, UiTree, UiValue, WriteBinding,
    behaviors::{Layer, LayerKind, PlacementTarget},
    layout::ViewportMetrics,
    semantics::{SemanticActionRequest, SemanticsActions, SemanticsNode, SemanticsNumeric},
    text::{Blob, GenericFamily, TextLayoutCache},
};
use fret_data::{DataStore, frame::SurfaceFrameInput, parse_blueprint, runtime::MountedBundle};
use fret_host::{
    SurfaceId,
    a11y::{Accessibility, GraftTarget},
    session::{HostApp, HostedSurface},
};
use fret_render::{Rect, UiSurface};

#[track_caller]
fn access_id(bridge: &Accessibility, id: NodeId) -> AccessId {
    bridge.published_id(id).expect("published AccessKit ID")
}

fn node(update: &TreeUpdate, id: AccessId) -> &Node {
    &update.nodes.iter().find(|(key, _)| *key == id).unwrap().1
}

fn spawn_box(tree: &mut UiTree) -> NodeId {
    tree.spawn(NodeKind::Box, NodeStyle::default())
}

fn spawn_input(tree: &mut UiTree, parent: NodeId, value: &str) -> NodeId {
    let input = tree.spawn(
        NodeKind::Text(value.into()),
        NodeStyle::default().with(|style| {
            style.focus_mode = fret_core::FocusMode::All;
        }),
    );
    tree.append_child(parent, input).unwrap();
    tree.set_text_input(input, Some(Default::default()));
    input
}

fn update(
    bridge: &mut Accessibility,
    tree: &UiTree,
    root: NodeId,
    text: &mut TextLayoutCache,
) -> TreeUpdate {
    let updates = bridge.update(tree, root, text, GraftTarget::new(TreeId::ROOT, 1.0));
    let [update]: [TreeUpdate; 1] = updates.try_into().unwrap();
    update
}

#[track_caller]
fn request(
    bridge: &Accessibility,
    id: NodeId,
    action: Action,
    data: Option<ActionData>,
) -> ActionRequest {
    ActionRequest {
        action,
        target_tree: TreeId::ROOT,
        target_node: access_id(bridge, id),
        data,
    }
}

#[test]
fn replacement_chrome_preserves_pointer_focus_actions_and_accessibility() {
    use fret_core::{
        input::{PointerButton, PointerId, PointerPhase},
        layout::{LayoutPass, ViewportMetrics},
    };
    use fret_data::{DataStore, parse_blueprint};

    for (source, template, id) in [
        (
            r#"
@fret(1)

action select() = "select"
export component TabRail() {
    button &tab(key: "tab", a11y_label: "Document", w: 80dp, h: 24dp) {
        on click => emit select()
    }
}
"#,
            "TabRail",
            "tab",
        ),
        (
            r#"
                @fret(1)

                action select() = "select"
                export component PanelBar() {
                    frame(pad: 12dp) {
                        frame {
                            button &entry(key: "entry", a11y_label: "Document", w: 120dp, h: 36dp) {
                                on click => emit select()
                            }
                        }
                    }
                }
                "#,
            "PanelBar",
            "entry",
        ),
    ] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mount = parse_blueprint(source)
            .unwrap()
            .compile(fret_base::CONTROL_TAGS)
            .unwrap()
            .mount(&mut tree, &mut store, template, Default::default())
            .unwrap();
        let root = mount.root();
        let tab = tree.find_by_key(root, id).unwrap();
        let mut text = TextLayoutCache::new();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([400.0, 300.0])).with_text(&mut text, 1.0),
        );
        let button = tree.bounds(tab).unwrap();
        let point = [
            button.x + button.width * 0.5,
            button.y + button.height * 0.5,
        ];
        for phase in [
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            let _ = tree.dispatch(root, phase.at(PointerId::Mouse, point), Default::default());
        }
        assert_eq!(tree.focused(), Some(tab));
        let actions = store.drain_actions(&mut tree);
        assert!(matches!(actions.as_slice(), [UiAction::Trigger { source, .. }] if *source == tab));

        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        let projected = update(&mut bridge, &tree, root, &mut text);
        assert_eq!(projected.focus, access_id(&bridge, tab));
        assert_eq!(
            node(&projected, access_id(&bridge, tab)).role(),
            accesskit::Role::Button
        );
    }
}

#[test]
fn property_row_custom_slot_keeps_the_control_labelled() {
    use fret_core::layout::{LayoutPass, ViewportMetrics};

    let source = r#"
        @fret(1)
        import { PropertyRow } from "@fret_ui/studio"

        export component Inspector() {
            PropertyRow(label: "Exposure") {
                fill label { text &custom_label("EV", key: "custom_label") }
                fill control(_, _, _, _) {
                    text_input &editor(key: "editor", labelled_by: &custom_label)
                }
            }
        }
        "#;
    let blueprint = package::compile(
        "property-row-test.fret",
        &[("property-row-test.fret", source)],
        &[("studio", "fret-ui-studio")],
        fret_base::CONTROL_TAGS,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = blueprint
        .compile(fret_base::CONTROL_TAGS)
        .unwrap()
        .mount(&mut tree, &mut store, "Inspector", Default::default())
        .unwrap();
    let root = mount.root();
    let column = mount
        .live_nodes()
        .find(|&node| mount.part(node) == Some("label_column"))
        .unwrap();
    let custom = tree.find_by_key(root, "custom_label").unwrap();
    let editor = tree.find_by_key(root, "editor").unwrap();
    assert_eq!(tree.parent(custom), Some(column));
    let mut text = TextLayoutCache::new();
    tree.layout(LayoutPass::new(ViewportMetrics::new([300.0, 60.0])).with_text(&mut text, 1.0));
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let projected = update(&mut bridge, &tree, root, &mut text);
    assert_eq!(
        node(&projected, access_id(&bridge, editor)).labelled_by(),
        [access_id(&bridge, custom)]
    );
    assert_eq!(
        node(&projected, access_id(&bridge, custom)).value(),
        Some("EV")
    );
}

#[derive(Default)]
struct SemanticHost {
    requests: Vec<SemanticActionRequest>,
    claim: bool,
    finish_gesture: bool,
    scroll_before_fallback: Option<(NodeId, [f32; 2])>,
}

impl HostApp for SemanticHost {
    fn handle_semantic_action(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        action: SemanticActionRequest,
    ) -> bool {
        self.requests.push(action);
        if self.finish_gesture {
            ui.tree.reset_interactive_state(action.target);
        }
        if let Some((viewport, offset)) = self.scroll_before_fallback.take() {
            assert!(ui.tree.set_scroll_offset(viewport, offset));
        }
        self.claim
    }
}

struct HostedAccessibility {
    ui: HostedSurface,
    mount: MountedBundle,
    bridge: Accessibility,
    text: TextLayoutCache,
}

impl HostedAccessibility {
    fn new(body: &str) -> Self {
        Self::with_actions("", body)
    }

    fn with_actions(actions: &str, body: &str) -> Self {
        Self::with_store(actions, body, DataStore::new())
    }

    fn with_store(actions: &str, body: &str, mut store: DataStore) -> Self {
        let mut tree = UiTree::new();
        let mut controls = BaseRuntime::default();
        let source =
            format!("@fret(1)\n{actions}\nexport component Surface() {{ col {{ {body} }} }}");
        let mount = controls
            .mount(
                &mut tree,
                &mut store,
                parse_blueprint(&source).unwrap(),
                "Surface",
                Default::default(),
            )
            .unwrap();
        let root = mount.root();
        let text = test_text();
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        Self {
            ui: HostedSurface::new(tree, store, controls, root),
            mount,
            bridge,
            text,
        }
    }

    fn node(&self, key: &str) -> NodeId {
        self.mount
            .live_nodes()
            .find(|&node| self.ui.tree.key(node) == Some(key))
            .unwrap()
    }

    fn frame_input(&self, seconds: f32) -> SurfaceFrameInput {
        SurfaceFrameInput::new(
            self.ui.root,
            ViewportMetrics::new([320.0, 240.0]),
            1.0,
            seconds,
        )
    }

    fn tick(&mut self, seconds: f32) {
        self.ui
            .step(self.frame_input(seconds), &mut self.text, [&mut self.mount])
            .unwrap();
    }

    fn publish(&mut self) -> TreeUpdate {
        self.ui
            .layout(self.frame_input(0.0).render_surface(), &mut self.text)
            .unwrap();
        update(
            &mut self.bridge,
            &self.ui.tree,
            self.ui.root,
            &mut self.text,
        )
    }

    #[track_caller]
    fn send(&mut self, id: NodeId, action: Action, data: Option<ActionData>) {
        let mut app = SemanticHost::default();
        assert!(
            self.ui.accessibility_action(
                SurfaceId::ROOT,
                &mut app,
                &self.bridge,
                request(&self.bridge, id, action, data),
            ),
            "{action:?} was not handled for {id:?}; host requests: {:?}",
            app.requests
        );
    }

    fn assert_trigger(&mut self, target: NodeId, name: &str, argument: Option<&str>) {
        let actions = self.ui.store.drain_actions(&mut self.ui.tree);
        let [
            UiAction::Trigger {
                source,
                action,
                payload,
                source_kind: ChangeSource::Programmatic,
                ..
            },
        ] = actions.as_slice()
        else {
            panic!("expected one {name} trigger, got {actions:?}");
        };
        assert_eq!(*source, target);
        assert_eq!(self.ui.store.action_interner().resolve(*action), Some(name));
        assert_eq!(payload.as_ref().and_then(UiValue::as_str), argument);
    }
}

struct IgnoreAccessibilityChanges;

impl TreeChangeHandler for IgnoreAccessibilityChanges {
    fn node_added(&mut self, _: &NodeRef) {}
    fn node_updated(&mut self, _: &NodeRef, _: &NodeRef) {}
    fn focus_moved(&mut self, _: Option<&NodeRef>, _: Option<&NodeRef>) {}
    fn node_removed(&mut self, _: &NodeRef) {}
}

#[test]
fn native_hold_click_wakes_an_idle_surface_and_confirms_once_after_a_tick() {
    let mut surface = HostedAccessibility::with_actions(
        "action seal()",
        r#"
        hold_button(hold_duration: 250ms) {
            on press => emit seal()
            frame &trigger(key: "trigger", w: 100dp, h: 34dp, a11y_label: "Seal") @wire(headless::HoldButton::Trigger) as part trigger
        }
        "#,
    );
    let trigger = surface.node("trigger");
    surface.tick(0.0);
    let snapshot = surface.publish();
    assert!(node(&snapshot, access_id(&surface.bridge, trigger)).supports_action(Action::Click));
    assert_eq!(
        surface.ui.wake_demand(0).demand,
        fret_core::WakeDemand::Parked
    );

    surface.send(trigger, Action::Click, None);
    assert_eq!(
        surface.ui.tree.state_attr(trigger, "data-state"),
        Some("holding")
    );
    assert_eq!(
        surface.ui.wake_demand(0).demand,
        fret_core::WakeDemand::ContinuousFrame
    );
    assert!(surface.ui.tree.pending_actions().is_empty());

    for _ in 0..4 {
        surface.tick(0.05);
        assert_eq!(
            surface.ui.wake_demand(0).demand,
            fret_core::WakeDemand::ContinuousFrame
        );
    }
    surface.tick(0.05);
    assert_eq!(
        surface.ui.tree.state_attr(trigger, "data-state"),
        Some("ready")
    );
    assert!(surface.ui.tree.pending_actions().is_empty());
    surface.publish();

    surface.send(trigger, Action::Click, None);
    surface.assert_trigger(trigger, "seal", None);
    assert_eq!(
        surface.ui.tree.state_attr(trigger, "data-state"),
        Some("idle")
    );
    surface.tick(0.25);
    assert_eq!(
        surface.ui.wake_demand(0).demand,
        fret_core::WakeDemand::Parked
    );
    assert!(surface.ui.tree.pending_actions().is_empty());
}

#[test]
fn native_edits_open_and_refilter_editable_collections_in_the_published_tree() {
    for (kind, controller) in [("combobox", "Combobox"), ("autocomplete", "Autocomplete")] {
        let mut surface = HostedAccessibility::new(&format!(
            r#"
            {kind} {{
                text_input &editor(key: "editor", w: 160dp, h: 24dp, a11y_label: "Tree species") @wire(headless::{controller}::Input) as part input
                col &popup(key: "popup", w: 160dp) @wire(headless::{controller}::Content) as part content {{
                    text &cedar("Cedar", key: "cedar", item_key: "cedar", h: 24dp) @wire(headless::{controller}::Option) as part option
                    text &maple("Maple", key: "maple", item_key: "maple", h: 24dp) @wire(headless::{controller}::Option) as part option
                }}
            }}
            "#,
        ));
        let editor = surface.node("editor");
        let popup = surface.node("popup");
        let cedar = surface.node("cedar");
        let maple = surface.node("maple");
        let mut consumer = Tree::new(surface.publish(), true);
        let editor_node = consumer
            .state()
            .node_by_tree_local_id(access_id(&surface.bridge, editor), TreeId::ROOT)
            .unwrap();
        assert_eq!(
            editor_node.role(),
            accesskit::Role::EditableComboBox,
            "{kind}"
        );
        assert_eq!(editor_node.data().is_expanded(), Some(false), "{kind}");
        assert!(editor_node.active_descendant().is_none(), "{kind}");
        assert!(
            editor_node.data().supports_action(Action::SetValue),
            "{kind}"
        );
        assert!(surface.bridge.published_id(popup).is_none(), "{kind}");

        surface.send(
            editor,
            Action::SetValue,
            Some(ActionData::Value("Cedar".into())),
        );
        consumer.update_and_process_changes(surface.publish(), &mut IgnoreAccessibilityChanges);
        let assert_results =
            |consumer: &Tree, bridge: &Accessibility, value: &str, active, filtered| {
                let editor_node = consumer
                    .state()
                    .node_by_tree_local_id(access_id(bridge, editor), TreeId::ROOT)
                    .unwrap();
                assert_eq!(editor_node.value().as_deref(), Some(value), "{kind}");
                assert_eq!(editor_node.data().is_expanded(), Some(true), "{kind}");
                let list = editor_node.controls().next().unwrap();
                assert_eq!(list.locate().0, access_id(bridge, popup), "{kind}");
                assert_eq!(list.role(), accesskit::Role::ListBox, "{kind}");
                let option = editor_node.active_descendant().unwrap();
                assert_eq!(option.locate().0, access_id(bridge, active), "{kind}");
                assert_eq!(option.role(), accesskit::Role::ListBoxOption, "{kind}");
                assert!(bridge.published_id(filtered).is_none(), "{kind}");
            };
        assert_results(&consumer, &surface.bridge, "Cedar", cedar, maple);
        let cedar_id = access_id(&surface.bridge, cedar);

        let editor_node = consumer
            .state()
            .node_by_tree_local_id(access_id(&surface.bridge, editor), TreeId::ROOT)
            .unwrap();
        assert!(
            editor_node
                .data()
                .supports_action(Action::ReplaceSelectedText)
        );
        let end = editor_node.data().text_selection().unwrap().focus;
        let selection = accesskit::TextSelection {
            anchor: accesskit::TextPosition {
                character_index: 0,
                ..end
            },
            focus: end,
        };
        surface.send(
            editor,
            Action::SetTextSelection,
            Some(ActionData::SetTextSelection(selection)),
        );
        consumer.update_and_process_changes(surface.publish(), &mut IgnoreAccessibilityChanges);
        surface.send(
            editor,
            Action::ReplaceSelectedText,
            Some(ActionData::Value("Maple".into())),
        );
        consumer.update_and_process_changes(surface.publish(), &mut IgnoreAccessibilityChanges);
        assert_results(&consumer, &surface.bridge, "Maple", maple, cedar);
        assert!(
            consumer
                .state()
                .node_by_tree_local_id(cedar_id, TreeId::ROOT)
                .is_none()
        );
    }
}

#[test]
fn native_text_replacements_commit_and_invalidate_field_feedback() {
    for (action, replacement, expected) in [
        (Action::SetValue, "Updated", "Updated"),
        (Action::ReplaceSelectedText, " title", "Draft title"),
    ] {
        let mut store = DataStore::new();
        let path = store.path("title");
        assert!(store.set(path, UiValue::from("Draft")));
        let mut surface = HostedAccessibility::with_store(
            "extern title: String",
            r#"
            field &title(key: "title", value <=> title using .enter) {
                text_input &editor(key: "editor", w: 160dp, h: 28dp) @wire(headless::Field::Input) as part input
            }
            "#,
            store,
        );
        surface.tick(0.0);
        let field = surface.node("title");
        let control = surface.ui.controls.control(field).unwrap();
        let editor = surface.node("editor");
        let validation = surface
            .ui
            .controls
            .begin_field_validation(&mut surface.ui.tree, control)
            .unwrap();
        assert!(surface.ui.tree.set_text_selection_utf16(editor, [5, 5]));
        surface.publish();

        surface.send(editor, action, Some(ActionData::Value(replacement.into())));

        assert_eq!(
            surface.ui.tree.state_attr(field, "data-dirty"),
            Some("true")
        );
        assert!(!surface.ui.controls.resolve_field_validation(
            &mut surface.ui.tree,
            validation,
            Ok(()),
        ));
        let actions: Vec<_> = surface.ui.tree.drain_actions().collect();
        assert!(actions.iter().any(|action| matches!(action,
            UiAction::SetPath { path: target, phase: EditPhase::Commit, mode: EditMode::Absolute(value), .. }
                if *target == path && value.as_str() == Some(expected)
        )), "{actions:?}");
    }
}

#[test]
fn native_number_field_set_value_commits_text_and_numeric_requests_as_edits() {
    for (data, pending_draft) in [
        (ActionData::Value("7".into()), false),
        (ActionData::NumericValue(7.0), false),
        (ActionData::Value("7".into()), true),
    ] {
        let mut surface = HostedAccessibility::new(
            r#"
            field &field(key: "field") {
                frame @wire(headless::Field::Input) as part input {
                    drag_number &number(key: "number", default_value: 1, min: 0, max: 10) {
                        text_input &editor(key: "editor", w: 160dp, h: 28dp) @wire(headless::DragNumber::Input) as part input
                    }
                }
            }
        "#,
        );
        let field = surface.node("field");
        let editor = surface.node("editor");
        let field_control = surface.ui.controls.control(field).unwrap();
        let number = surface.ui.controls.control(surface.node("number")).unwrap();
        assert_eq!(
            surface.ui.controls.state(number).unwrap().accepted_value(),
            &UiValue::I64(1)
        );
        let validation = surface
            .ui
            .controls
            .begin_field_validation(&mut surface.ui.tree, field_control)
            .unwrap();
        let draft_revision = pending_draft.then(|| {
            let ui = &mut surface.ui;
            assert!(ui.tree.set_focus_in(ui.root, editor));
            assert!(ui.tree.set_text_selection_utf16(editor, [0, 1]));
            ui.controls.dispatch(
                &mut ui.tree,
                &mut ui.store,
                ui.root,
                fret_core::InputEvent::TextCommit("7".into()),
                Default::default(),
            );
            let edit = ui.tree.text_edit(editor).unwrap();
            assert_eq!(edit.draft(), "7");
            assert_eq!(
                ui.controls.state(number).unwrap().accepted_value(),
                &UiValue::I64(1)
            );
            edit.content_revision()
        });
        surface.publish();

        surface.send(editor, Action::SetValue, Some(data));

        assert_eq!(
            surface
                .ui
                .controls
                .state(number)
                .unwrap()
                .accepted_value()
                .as_f64(),
            Some(7.0)
        );
        assert_eq!(surface.ui.tree.text_edit(editor).unwrap().draft(), "7");
        if let Some(revision) = draft_revision {
            assert_eq!(
                surface
                    .ui
                    .tree
                    .text_edit(editor)
                    .unwrap()
                    .content_revision(),
                revision
            );
        }
        assert_eq!(
            surface.ui.tree.state_attr(field, "data-dirty"),
            Some("true")
        );
        assert!(!surface.ui.controls.resolve_field_validation(
            &mut surface.ui.tree,
            validation,
            Ok(())
        ));
    }
}

#[test]
fn native_select_click_delivers_the_closing_trigger_and_option_actions_once() {
    let mut surface = HostedAccessibility::with_actions(
        "action toggle_options()\naction pick_two()",
        r#"
        select &select(key: "select", default_value: "one") {
            button &trigger(key: "trigger", a11y_label: "Options", w: 100dp, h: 24dp) @wire(headless::Select::Trigger) as part trigger {
                on click => emit toggle_options()
            }
            col(w: 100dp) @wire(headless::Select::Content) as part content {
                button(a11y_label: "One", item_key: "one", h: 24dp) @wire(headless::Select::Option) as part option
                button &two(key: "two", a11y_label: "Two", item_key: "two", h: 24dp) @wire(headless::Select::Option) as part option {
                    on click => emit pick_two()
                }
            }
        }
        "#,
    );
    let trigger = surface.node("trigger");
    let option = surface.node("two");
    surface.publish();
    surface.send(trigger, Action::Click, None);
    surface.assert_trigger(trigger, "toggle_options", None);
    assert!(
        surface
            .ui
            .tree
            .layers()
            .top_overlay(surface.ui.root)
            .is_some()
    );
    surface.publish();
    surface.send(trigger, Action::Click, None);
    surface.assert_trigger(trigger, "toggle_options", None);
    assert!(
        surface
            .ui
            .tree
            .layers()
            .top_overlay(surface.ui.root)
            .is_none()
    );

    surface.publish();
    surface.send(trigger, Action::Click, None);
    surface.assert_trigger(trigger, "toggle_options", None);
    surface.publish();
    surface.send(option, Action::Click, None);
    surface.assert_trigger(option, "pick_two", None);
    assert!(
        surface
            .ui
            .tree
            .layers()
            .top_overlay(surface.ui.root)
            .is_none()
    );
    let control = surface.ui.controls.control(surface.node("select")).unwrap();
    assert_eq!(
        surface
            .ui
            .controls
            .state(control)
            .unwrap()
            .accepted_value()
            .as_str(),
        Some("two")
    );
}

#[test]
fn native_listbox_option_click_selects_and_delivers_the_authored_action_once() {
    let mut surface = HostedAccessibility::with_actions(
        "action pick_two()",
        r#"
        listbox &list(default_value: "one") {
            col(w: 100dp) @wire(headless::Listbox::Content) as part content {
                button(a11y_label: "One", item_key: "one", h: 24dp) @wire(headless::Listbox::Option) as part option
                button &two(key: "two", a11y_label: "Two", item_key: "two", h: 24dp) @wire(headless::Listbox::Option) as part option {
                    on click => emit pick_two()
                }
            }
        }
        "#,
    );
    let option = surface.node("two");
    surface.publish();
    surface.send(option, Action::Click, None);
    surface.assert_trigger(option, "pick_two", None);
    let snapshot = surface.publish();
    assert_eq!(
        node(&snapshot, access_id(&surface.bridge, option)).is_selected(),
        Some(true)
    );
}

#[test]
fn native_custom_palette_option_click_delivers_the_authored_action_once() {
    let mut surface = HostedAccessibility::with_actions(
        "action pick_command(RowKey)",
        r#"
        command_palette &palette(authored_results: true) {
            button &trigger(key: "trigger", a11y_label: "Commands", w: 100dp, h: 24dp) @wire(headless::CommandPalette::Trigger) as part trigger
            col(w: 160dp) @wire(headless::CommandPalette::Content) as part content {
                text_input(w: 160dp, h: 24dp) @wire(headless::CommandPalette::Input) as part input
                col @wire(headless::CommandPalette::Results) as part results {
                    button &run(key: "run", a11y_label: "Run", item_key: 1u64, h: 24dp) @wire(headless::CommandPalette::Option) as part option {
                        on click => emit pick_command(1u64)
                    }
                }
            }
        }
        "#,
    );
    let trigger = surface.node("trigger");
    let option = surface.node("run");
    surface.publish();
    surface.send(trigger, Action::Click, None);
    let snapshot = surface.publish();
    assert!(node(&snapshot, access_id(&surface.bridge, option)).supports_action(Action::Click));
    surface.send(option, Action::Click, None);
    let batch = surface
        .ui
        .publish_with_mount_deltas(&mut surface.text, [&mut surface.mount], |_, _, _, _| {})
        .unwrap();
    let actions: Vec<_> = batch.into_actions().collect();
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Trigger { source, action, payload: Some(UiValue::U64(1)), .. }]
                if *source == option && surface.ui.store.action_interner().resolve(*action) == Some("pick_command")
        ),
        "{actions:?}"
    );
}

#[test]
fn native_show_context_menu_opens_and_relocates_the_same_menu() {
    let mut store = DataStore::new();
    let height = store.path("spacer_height");
    assert!(store.set(height, 24.into()));
    let mut surface = HostedAccessibility::with_store(
        "extern readonly spacer_height: Int",
        r#"
        frame(h: 1dp * spacer_height)
        context_menu(w: 180dp, h: 40dp) {
            frame &trigger(key: "trigger", w: 180dp, h: 40dp, a11y_label: "Scene") @wire(headless::ContextMenu::Trigger) as part trigger
            frame &menu(key: "menu", w: 110dp, h: 32dp) @wire(headless::ContextMenu::Content) as part content {
                frame(a11y_label: "Rename", w: 110dp, h: 32dp) @wire(headless::ContextMenu::Entry) as part entry
            }
        }
        "#,
        store,
    );
    let trigger = surface.node("trigger");
    let menu = surface.node("menu");
    let placement = |ui: &HostedSurface| {
        let mut menus = ui
            .tree
            .surface_layers(ui.root)
            .filter(|layer| layer.kind == LayerKind::Menu);
        let layer = menus.next().unwrap();
        assert_eq!(layer.root, menu);
        assert!(menus.next().is_none());
        layer.placement_target
    };
    let anchor = |ui: &HostedSurface| {
        let bounds = ui.tree.bounds(trigger).unwrap();
        Some(PlacementTarget::Point([bounds.x, bounds.y + bounds.height]))
    };
    let snapshot = surface.publish();
    assert!(
        node(&snapshot, access_id(&surface.bridge, trigger))
            .supports_action(Action::ShowContextMenu)
    );
    assert!(
        surface
            .ui
            .tree
            .layers()
            .top_overlay(surface.ui.root)
            .is_none()
    );
    let original_anchor = anchor(&surface.ui);
    surface.send(trigger, Action::ShowContextMenu, None);
    assert_eq!(placement(&surface.ui), original_anchor);

    assert!(surface.ui.store.set(height, 64.into()));
    surface.tick(0.0);
    surface.publish();
    let new_anchor = anchor(&surface.ui);
    assert_ne!(new_anchor, original_anchor);
    assert_eq!(placement(&surface.ui), original_anchor);
    surface.send(trigger, Action::ShowContextMenu, None);
    assert_eq!(placement(&surface.ui), new_anchor);
}

#[test]
fn native_context_menu_routes_from_the_requested_row_to_its_outliner_handler() {
    use fret_core::{ContextTag, SeatId, semantics::SemanticsRole};

    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let outliner = spawn_box(&mut tree);
    let row = spawn_box(&mut tree);
    let focus = spawn_box(&mut tree);
    tree.append_child(root, outliner).unwrap();
    tree.append_child(outliner, row).unwrap();
    tree.append_child(root, focus).unwrap();
    for (id, bounds) in [
        (root, Rect::new(0.0, 0.0, 200.0, 140.0)),
        (outliner, Rect::new(4.0, 8.0, 180.0, 60.0)),
        (row, Rect::new(12.0, 20.0, 120.0, 24.0)),
        (focus, Rect::new(4.0, 80.0, 180.0, 40.0)),
    ] {
        tree.node_mut(id).unwrap().set_bounds(bounds).unwrap();
    }
    tree.node_mut(row)
        .and_then(|mut node| node.set_semantics(Some(SemanticsNode::new(SemanticsRole::TreeItem))))
        .unwrap();
    tree.set_event_actions(outliner, &[(EventKind::ContextMenu, ActionId(17))]);
    tree.set_key_context(outliner, Some(ContextTag("Outliner".into())));
    tree.set_command_entity(outliner, Some(UiValue::I64(1)));
    tree.set_command_entity(row, Some(UiValue::I64(73)));
    tree.node_mut(focus)
        .unwrap()
        .edit_style(|style| style.focus_mode = fret_core::FocusMode::All)
        .unwrap();
    assert!(tree.set_focus_in(root, focus));

    let mut ui = HostedSurface::new(tree, Default::default(), BaseRuntime::default(), root);
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let snapshot = update(&mut bridge, &ui.tree, root, &mut text);
    assert!(node(&snapshot, access_id(&bridge, row)).supports_action(Action::ShowContextMenu));
    assert!(ui.accessibility_action(
        SurfaceId::ROOT,
        &mut SemanticHost::default(),
        &bridge,
        request(&bridge, row, Action::ShowContextMenu, None),
    ));

    let [
        UiAction::Trigger {
            source,
            action: ActionId(17),
            seat: SeatId::PRIMARY,
            point: Some(point),
            surface,
            command_context: Some(context),
            ..
        },
    ] = ui.tree.pending_actions()
    else {
        panic!(
            "expected a context menu request: {:?}",
            ui.tree.pending_actions()
        );
    };
    assert_eq!(*source, outliner);
    assert_eq!(*point, [12.0, 44.0]);
    assert_eq!(*surface, ui.surface_origin());
    assert_eq!(context.target(), row);
    assert_eq!(context.focus(), Some(focus));
    assert_eq!(context.entity(), Some(&UiValue::I64(73)));
    assert_eq!(context.tags(), &[ContextTag("Outliner".into())]);
}

#[test]
fn the_host_remeasures_intrinsic_text_after_a_font_change() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Text("Hello world".into()), NodeStyle::default());
    let mut ui = HostedSurface::new(
        tree,
        fret_data::DataStore::new(),
        BaseRuntime::default(),
        root,
    );
    let mut text = TextLayoutCache::new();
    let surface = UiSurface::ScreenOverlay {
        width: 400.0,
        height: 80.0,
        scale_factor: 1.0,
    };
    let register = |cache: &mut TextLayoutCache, bytes: &'static [u8]| {
        let fonts = cache.font_collection_mut();
        fonts.clear();
        let family = fonts.register_fonts(Blob::new(Arc::new(bytes)), None);
        fonts.set_generic_families(
            GenericFamily::SansSerif,
            family.into_iter().map(|(id, _)| id),
        );
    };
    register(&mut text, ttf_noto_sans::REGULAR);
    ui.layout(surface, &mut text).unwrap();
    let original = ui.tree.bounds(root).unwrap().width;
    assert!(original > 0.0);
    ui.tree.clear_dirty();
    let mut cursor = ui.tree.subscribe_a11y();
    text.font_collection_mut().clear();
    ui.layout(surface, &mut text).unwrap();
    assert!((ui.tree.bounds(root).unwrap().width - original).abs() > 0.5);
    assert!(cursor.pull(&ui.tree).unwrap().any(|(id, _)| id == root));

    let revision = text.font_db_rev();
    text = TextLayoutCache::new();
    text.font_collection_mut().clear();
    register(&mut text, ttf_noto_sans::REGULAR);
    assert_eq!(text.font_db_rev(), revision);
    ui.layout(surface, &mut text).unwrap();
    assert_eq!(ui.tree.bounds(root).unwrap().width, original);
}

#[test]
fn host_gets_first_claim_before_all_bound_widget_actions() {
    use SemanticsActions as A;
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    tree.node_mut(root)
        .and_then(|mut node| {
            node.set_semantics(Some(SemanticsNode::default().with(|node| {
                node.actions = A::all();
                node.numeric = Some(SemanticsNumeric {
                    value: 5.0,
                    min: 0.0,
                    max: 10.0,
                    step: 1.0,
                });
            })))
        })
        .unwrap();
    tree.set_event_actions(
        root,
        &[
            (EventKind::Click, ActionId(1)),
            (EventKind::Expand, ActionId(2)),
            (EventKind::Collapse, ActionId(3)),
        ],
    );
    tree.set_write_bindings(
        root,
        &[(
            "value".into(),
            WriteBinding {
                path: PathId(7),
                commit: CommitPolicy::Change,
            },
        )],
    );
    let mut ui = HostedSurface::new(tree, Default::default(), BaseRuntime::default(), root);
    let mut text = TextLayoutCache::new();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    update(&mut bridge, &ui.tree, root, &mut text);
    let mut app = SemanticHost::default();
    for (native, action, numeric, trigger) in [
        (Action::Click, A::ACTIVATE, None, Some(ActionId(1))),
        (Action::SetValue, A::SET_VALUE, Some(10.0), None),
        (Action::Increment, A::INCREMENT, Some(6.0), None),
        (Action::Decrement, A::DECREMENT, Some(4.0), None),
        (Action::Expand, A::EXPAND, None, Some(ActionId(2))),
        (Action::Collapse, A::COLLAPSE, None, Some(ActionId(3))),
    ] {
        for claim in [true, false] {
            app.claim = claim;
            let data = (native == Action::SetValue).then_some(ActionData::NumericValue(100.0));
            assert!(ui.accessibility_action(
                SurfaceId(1),
                &mut app,
                &bridge,
                request(&bridge, root, native, data)
            ));
            assert_eq!(
                app.requests.pop(),
                Some(SemanticActionRequest {
                    target: root,
                    semantics_id: ui.tree.semantics_id(root),
                    action,
                    numeric
                })
            );
            let origin = ui.surface_origin();
            let mut actions = ui.tree.drain_actions();
            if !claim {
                if let Some(action) = trigger {
                    assert!(matches!(actions.next(), Some(UiAction::Trigger {
                        source, action: actual, payload: None, source_kind: ChangeSource::Programmatic, ..
                    }) if (source, actual) == (root, action)));
                } else {
                    assert!(matches!(actions.next(), Some(UiAction::SetPath {
                        source, path: PathId(7), mode: EditMode::Absolute(UiValue::F64(value)),
                        phase: EditPhase::Commit, source_kind: ChangeSource::Programmatic,
                        surface, channel: None, .. }) if source == root && surface == origin && Some(value) == numeric));
                }
            }
            assert!(actions.next().is_none());
        }
    }
    ui.tree.set_event_actions(root, &[]);
    assert!(!ui.accessibility_action(
        SurfaceId(1),
        &mut app,
        &bridge,
        request(&bridge, root, Action::Click, None)
    ));

    use fret_core::{PointerButton, PointerId, input::PointerCapture};
    assert!(
        ui.tree
            .capture_pointer(CaptureRequest::pointer(PointerCapture {
                id: PointerId::Mouse,
                target: root,
                button: PointerButton::Primary,
                pointer_lock: true,
                cancel_on_escape: true
            }))
    );
    assert_eq!(ui.tree.take_pointer_lock_request(), Some(true));
    app.claim = true;
    app.finish_gesture = true;
    assert!(ui.accessibility_action(
        SurfaceId(1),
        &mut app,
        &bridge,
        request(&bridge, root, Action::Click, None)
    ));
    assert!(ui.tree.pointer_capture(PointerId::Mouse).is_none());
    assert_eq!(ui.tree.take_pointer_lock_request(), Some(false));
}

#[test]
fn accessibility_can_close_an_open_select_via_only_its_trigger() {
    let mut tree = UiTree::new();
    let mut store = fret_data::DataStore::new();
    let mut controls = BaseRuntime::default();
    let mount = controls
        .mount(
            &mut tree,
            &mut store,
            fret_data::parse_blueprint(
                r#"
    @fret(1)

    action activate_peer() = "peer"
    export component Surface() {
        col(w: 200dp, h: 140dp) {
            select(default_value: "One") {
                button &trigger(key: "trigger", a11y_label: "Options", w: 80dp, h: 24dp) @wire(headless::Select::Trigger) as part trigger
                col @wire(headless::Select::Content) as part content {
                    button(a11y_label: "One", item_key: "One") @wire(headless::Select::Option) as part option
                    button(a11y_label: "Two", item_key: "Two") @wire(headless::Select::Option) as part option
                }
            }
            button &peer(key: "peer", a11y_label: "Peer", w: 80dp, h: 24dp) {
                on click => emit activate_peer()
            }
        }
    }
    "#,
            )
            .unwrap(),
            "Surface",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let menu = tree.find_by_key(root, "trigger").unwrap();
    let peer = tree.find_by_key(root, "peer").unwrap();
    let mut ui = HostedSurface::new(tree, store, controls, root);
    let mut text = test_text();
    ui.layout(
        UiSurface::ScreenOverlay {
            width: 200.0,
            height: 140.0,
            scale_factor: 1.0,
        },
        &mut text,
    )
    .unwrap();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    update(&mut bridge, &ui.tree, root, &mut text);
    let mut app = SemanticHost::default();
    let menu_click = request(&bridge, menu, Action::Click, None);
    assert!(ui.accessibility_action(SurfaceId(1), &mut app, &bridge, menu_click.clone()));
    assert_eq!(
        ui.tree.layers().top_overlay(ui.root).unwrap().kind,
        LayerKind::Popover
    );
    update(&mut bridge, &ui.tree, root, &mut text);
    let peer_click = request(&bridge, peer, Action::Click, None);
    assert!(ui.accessibility_action(SurfaceId(1), &mut app, &bridge, peer_click));
    assert!(ui.tree.layers().top_overlay(ui.root).is_some());
    assert!(ui.accessibility_action(SurfaceId(1), &mut app, &bridge, menu_click));
    assert!(ui.tree.layers().top_overlay(ui.root).is_none());
    assert!(
        matches!(ui.store.drain_actions(&mut ui.tree).as_slice(), [UiAction::Trigger { source, .. }] if *source == peer)
    );
    assert_eq!(
        app.requests.iter().map(|r| r.target).collect::<Vec<_>>(),
        [menu, peer, menu]
    );
}

#[test]
fn host_and_default_scrollbar_handler_use_live_signed_offsets_between_frames() {
    let mut tree = UiTree::new();
    let mut store = fret_data::DataStore::new();
    let mut controls = BaseRuntime::default();
    let mount = controls
        .mount(
            &mut tree,
            &mut store,
            fret_data::parse_blueprint(
                r#"
    @fret(1)

    component SignedScrollBar() wraps headless::ScrollBar {
        col(orientation: .horizontal, w: 100dp, h: 140dp, step: 40, visibility: .always) {
            scroll_view &viewport(key: "viewport", w: 100dp, h: 120dp, axis: .x, direction: .rtl) @wire(headless::ScrollBar::Viewport) {
                frame(w: 200dp, h: 100%)
            }
            frame(w: 100dp, h: 14dp) @wire(headless::ScrollBar::Track) {
                frame &thumb(key: "thumb", w: 12dp, h: 14dp, a11y_label: "Scroll") @wire(headless::ScrollBar::Thumb)
            }
        }
    }

    export component Surface() {
        SignedScrollBar()
    }
    "#,
            )
            .unwrap(),
            "Surface",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let viewport = tree.find_by_key(root, "viewport").unwrap();
    let bar = tree.find_by_key(root, "thumb").unwrap();
    let mut ui = HostedSurface::new(tree, store, controls, root);
    let mut text = TextLayoutCache::new();
    ui.layout(
        UiSurface::ScreenOverlay {
            width: 220.0,
            height: 180.0,
            scale_factor: 1.0,
        },
        &mut text,
    )
    .unwrap();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    assert_eq!(ui.tree.scroll_limit(viewport), [-100.0, 0.0]);
    let first = update(&mut bridge, &ui.tree, root, &mut text);
    assert_eq!(
        node(&first, access_id(&bridge, bar)).numeric_value(),
        Some(0.0)
    );
    assert!(ui.tree.set_scroll_offset(viewport, [-80.0, 0.0]));

    let mut app = SemanticHost {
        claim: true,
        ..Default::default()
    };
    for (claim, action, proposed, offset) in [
        (true, Action::Increment, -40.0, -80.0),
        (true, Action::Decrement, -100.0, -80.0),
        (false, Action::Increment, -40.0, -40.0),
        (false, Action::Decrement, -80.0, -80.0),
    ] {
        app.claim = claim;
        assert!(ui.accessibility_action(
            SurfaceId(1),
            &mut app,
            &bridge,
            request(&bridge, bar, action, None)
        ));
        assert_eq!(app.requests.pop().unwrap().numeric, Some(proposed));
        assert_eq!(ui.tree.scroll_offset(viewport), [offset, 0.0]);
    }
    app.scroll_before_fallback = Some((viewport, [-60.0, 0.0]));
    assert!(ui.accessibility_action(
        SurfaceId(1),
        &mut app,
        &bridge,
        request(&bridge, bar, Action::Increment, None),
    ));
    assert_eq!(app.requests.pop().unwrap().numeric, Some(-40.0));
    assert_eq!(ui.tree.scroll_offset(viewport), [-20.0, 0.0]);
}

#[test]
fn modal_and_focus_scope_block_every_background_semantic_request() {
    use fret_core::behaviors::FocusScope;
    let mut tree = UiTree::new();
    let root = spawn_box(&mut tree);
    let field = spawn_input(&mut tree, root, "before");
    tree.node_mut(field)
        .and_then(|mut node| {
            node.set_semantics(Some(SemanticsNode::default().with(|node| {
                node.actions = SemanticsActions::all();
                node.numeric = Some(SemanticsNumeric {
                    value: 4.0,
                    min: 0.0,
                    max: 10.0,
                    step: 1.0,
                });
            })))
        })
        .unwrap();
    let trap = spawn_box(&mut tree);
    let inside = spawn_input(&mut tree, trap, "inside");
    tree.append_child(root, trap).unwrap();
    let mut ui = HostedSurface::new(tree, Default::default(), BaseRuntime::default(), root);
    let mut text = test_text();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    let first = update(&mut bridge, &ui.tree, root, &mut text);
    let selection = *node(&first, access_id(&bridge, field))
        .text_selection()
        .unwrap();
    let mut app = SemanticHost {
        claim: true,
        ..Default::default()
    };
    ui.tree.set_focus(Some(inside));
    ui.tree.set_focus_scope(
        trap,
        Some(FocusScope {
            trap: true,
            ..Default::default()
        }),
    );
    for modal in [false, true] {
        if modal {
            ui.tree
                .open_presentation(fret_core::behaviors::OpenPresentation::surface(
                    ui.root,
                    Layer::new(trap, LayerKind::Modal).with(|layer| {
                        layer.block_shortcuts = true;
                    }),
                ))
                .unwrap();
        }
        for (action, data) in [
            (Action::Click, None),
            (Action::Focus, None),
            (Action::SetValue, Some(ActionData::Value("blocked".into()))),
            (Action::SetValue, Some(ActionData::NumericValue(9.0))),
            (
                Action::SetTextSelection,
                Some(ActionData::SetTextSelection(selection)),
            ),
            (
                Action::ReplaceSelectedText,
                Some(ActionData::Value("blocked".into())),
            ),
            (Action::Increment, None),
            (Action::Decrement, None),
            (Action::Expand, None),
            (Action::Collapse, None),
        ] {
            assert!(
                !ui.accessibility_action(
                    SurfaceId(1),
                    &mut app,
                    &bridge,
                    request(&bridge, field, action, data)
                ),
                "{action:?}"
            );
        }
        assert_eq!(ui.tree.focused(), Some(inside));
        assert_eq!(ui.tree.kind(field), Some(&NodeKind::Text("before".into())));
        assert!(ui.tree.pending_actions().is_empty());
        assert!(app.requests.is_empty());
    }
}
#[test]
fn hosted_surface_auto_publishes_mounted_virtual_viewports_with_stub_bounds() {
    use fret_data::{
        ValueKey,
        patch::{KeyedVecAdapter, VirtualAdapters, VirtualRowSize},
        runtime::{BundleMountOptions, FretBundle},
    };
    use fret_host::LiveMount;

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 240px, h: 120px, role: .list) {
        for item in @virtual(rows, capacity: 8, overscan: 0) {
            row(key: f"{item}", role: .list_item, h: item % 2 == 0 ? 32px : 64px) {
                text(f"Row {item}")
            }
        }
    }
}
"#,
    )
    .unwrap();
    let mut adapter = KeyedVecAdapter::new(
        1,
        (0..24usize).collect(),
        VirtualRowSize::Estimated(32.0),
        |&index| ValueKey::U64(index as u64),
        |&index| Some((index as i64).into()),
    );
    adapter.set_visible(0..4).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", adapter.snapshot().unwrap())
        .unwrap();

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut controls = BaseRuntime::default();
    let live = LiveMount::mount_bundle(
        (&mut tree, &mut store, &mut controls),
        &bundle,
        "Main",
        BundleMountOptions::default().with_virtual_adapters(&adapters),
    )
    .unwrap();
    let list = live.named_node("list").unwrap();
    let mut ui = HostedSurface::from_live_mount(tree, store, controls, live);
    let mut text = test_text();
    let frame = ui
        .step_with_app(
            SurfaceId(1),
            SurfaceFrameInput::new(ui.root, ViewportMetrics::new([240.0, 120.0]), 1.0, 0.0),
            &mut text,
            &mut (),
        )
        .unwrap();
    assert_eq!(frame.wake, fret_core::WakeDemand::Parked);

    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    ui.publish_mounted_virtual_viewports(&mut bridge);
    let projected = update(&mut bridge, &ui.tree, ui.root, &mut text);
    let list_id = access_id(&bridge, list);
    let mut items_parent = node(&projected, list_id);
    // Scrollable containers can wrap virtual items inside clip/scroll geometry shells.
    while items_parent.children().len() == 1 {
        items_parent = node(&projected, items_parent.children()[0]);
    }
    // 4 visible rows + overscan stubs published by fret-a11y's VirtualWindows.
    assert!(
        items_parent.children().len() >= 5,
        "{:?}",
        items_parent.children()
    );
    // Rows 0..4 have intrinsic measured heights 32, 64, 32, 64 -> total 192px.
    // Unrealized stub for index 4 ("Row 5") must carry non-zero estimated bounds at y = 192.
    let stub_id = items_parent.children()[4];
    let stub_node = node(&projected, stub_id);
    assert_eq!(stub_node.label(), Some("Row 5"));
    let bounds = stub_node
        .bounds()
        .expect("unrealized virtual stub must carry estimated bounds");
    assert!(bounds.y1 - bounds.y0 >= 31.5, "stub height: {bounds:?}");
    assert!(
        (bounds.y0 - 192.0).abs() <= 1.0,
        "expected stub y0 near 192.0 after measured rows 0..4, got {bounds:?}"
    );
}

#[test]
fn auto_virtual_viewport_skips_2d_grid_clears_on_exit_and_respects_host_owned_containers() {
    use fret_data::{
        ValueKey,
        patch::{
            KeyedVecAdapter, VirtualAdapters, VirtualAxis, VirtualAxisSize, VirtualAxisWindow,
            VirtualKeyOracle, VirtualRevision, VirtualRowSize, VirtualWindowItem,
            VirtualWindowSnapshot,
        },
        runtime::{BundleMountOptions, FretBundle},
    };
    use fret_host::LiveMount;

    // 1. P1-10: 2x2 virtual grid must NOT be overwritten by 1D row-only auto-publish; all 4 cells stay exposed!
    #[derive(Debug)]
    struct GridOracle(VirtualRevision);
    impl VirtualKeyOracle for GridOracle {
        fn revision(&self) -> VirtualRevision {
            self.0
        }
        fn key_at(
            &self,
            _rev: VirtualRevision,
            axis: VirtualAxis,
            index: usize,
        ) -> Result<Option<ValueKey>, fret_data::patch::VirtualAdapterError> {
            let prefix = if axis == VirtualAxis::Row { "r" } else { "c" };
            Ok((index < 2).then(|| ValueKey::from(format!("{prefix}{index}"))))
        }
        fn index_of(
            &self,
            _rev: VirtualRevision,
            _axis: VirtualAxis,
            key: &ValueKey,
        ) -> Result<Option<usize>, fret_data::patch::VirtualAdapterError> {
            let ValueKey::Str(s) = key else {
                return Ok(None);
            };
            Ok(s.get(1..).and_then(|n| n.parse::<usize>().ok()))
        }
    }
    let rev = VirtualRevision {
        generation: 1,
        revision: 1,
    };
    let mut cells = Vec::new();
    for r in 0..2 {
        for c in 0..2 {
            cells.push(VirtualWindowItem {
                row: r,
                column: Some(c),
                value: format!("Cell {r},{c}").into(),
                fields: vec![],
            });
        }
    }
    let grid_snap = VirtualWindowSnapshot::new(
        rev,
        Arc::new(GridOracle(rev)),
        VirtualAxisWindow {
            count: 2,
            visible: 0..2,
            sticky: vec![],
            pinned: vec![],
            sizes: VirtualAxisSize::Fixed(32.0),
        },
        Some(VirtualAxisWindow {
            count: 2,
            visible: 0..2,
            sticky: vec![],
            pinned: vec![],
            sizes: VirtualAxisSize::Fixed(80.0),
        }),
        cells,
    )
    .unwrap();
    let grid_bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly grid: VirtualAdapter<String>
export component Main() {
    scroll_view &grid_view(w: 200px, h: 100px, axis: .both) {
        for cell, (r, c) in @virtual(grid, row_extent: 2rem, col_extent: 5rem, capacity: 4, rows: 2, cols: 2, overscan: 0) {
            row(key: f"{r}_{c}", role: .cell, a11y_label: cell.value) { text(cell.value) }
        }
    }
}
"#,
    )
    .unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("grid", grid_snap).unwrap();
    let (mut tree, mut store, mut controls) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let live = LiveMount::mount_bundle(
        (&mut tree, &mut store, &mut controls),
        &grid_bundle,
        "Main",
        BundleMountOptions::default().with_virtual_adapters(&adapters),
    )
    .unwrap();
    let mut ui = HostedSurface::from_live_mount(tree, store, controls, live);
    let mut text = test_text();
    ui.step_with_app(
        SurfaceId(1),
        SurfaceFrameInput::new(ui.root, ViewportMetrics::new([200.0, 100.0]), 1.0, 0.0),
        &mut text,
        &mut (),
    )
    .unwrap();
    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    ui.publish_mounted_virtual_viewports(&mut bridge);
    let projected = update(&mut bridge, &ui.tree, ui.root, &mut text);
    let labels: Vec<&str> = projected
        .nodes
        .iter()
        .filter_map(|(_, n)| n.label())
        .collect();
    for expected in ["Cell 0,0", "Cell 0,1", "Cell 1,0", "Cell 1,1"] {
        assert!(
            labels.contains(&expected),
            "2x2 virtual grid must preserve all 4 cells including col 1 ({expected}): {labels:?}"
        );
    }

    // 2. P1-11 + P2-13 + P2-14: container exiting @virtual clears viewport, unchanged publish allocates 0 B,
    //    and host-managed custom virtual viewports are never overwritten!
    let toggle_bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
extern readonly show_virtual: Bool
export component Main() {
    scroll_view &list(w: 240px, h: 120px, role: .list) {
        if show_virtual {
            for item in @virtual(rows, capacity: 8, overscan: 0) {
                row(key: f"{item}", role: .list_item, h: 32px) { text(f"Row {item}") }
            }
        } else {
            text("Empty state", role: .status)
        }
    }
}
"#,
    )
    .unwrap();
    let mut adapter = KeyedVecAdapter::new(
        1,
        (0..12usize).collect(),
        VirtualRowSize::Estimated(32.0),
        |&i| ValueKey::U64(i as u64),
        |&i| Some((i as i64).into()),
    );
    adapter.set_visible(0..4).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", adapter.snapshot().unwrap())
        .unwrap();
    let (mut tree, mut store, mut controls) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let show = store.path("show_virtual");
    assert!(store.set(show, true.into()));
    let live = LiveMount::mount_bundle(
        (&mut tree, &mut store, &mut controls),
        &toggle_bundle,
        "Main",
        BundleMountOptions::default()
            .with_extern_paths(&[show])
            .with_virtual_adapters(&adapters),
    )
    .unwrap();
    let list = live.named_node("list").unwrap();
    let mut ui = HostedSurface::from_live_mount(tree, store, controls, live);
    ui.step_with_app(
        SurfaceId(2),
        SurfaceFrameInput::new(ui.root, ViewportMetrics::new([240.0, 120.0]), 1.0, 0.0),
        &mut text,
        &mut (),
    )
    .unwrap();

    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    ui.publish_mounted_virtual_viewports(&mut bridge);
    let _ = update(&mut bridge, &ui.tree, ui.root, &mut text);

    // P2-13: Warmed unchanged host virtual viewport publish allocates 0 B!
    let alloc = allocation_counter::measure(|| {
        ui.publish_mounted_virtual_viewports(&mut bridge);
    });
    assert_eq!(
        alloc.bytes_total, 0,
        "unchanged host publish_mounted_virtual_viewports must allocate 0 B: {alloc:?}"
    );

    // P1-11: Exit @virtual on the SAME scroll_view -> clear_virtual_viewport exposes "Empty state"!
    assert!(ui.store.set(show, false.into()));
    ui.step_with_app(
        SurfaceId(2),
        SurfaceFrameInput::new(ui.root, ViewportMetrics::new([240.0, 120.0]), 1.0, 0.0),
        &mut text,
        &mut (),
    )
    .unwrap();
    ui.publish_mounted_virtual_viewports(&mut bridge);
    let after_exit = update(&mut bridge, &ui.tree, ui.root, &mut text);
    assert!(
        after_exit
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Empty state")),
        "exiting @virtual on same scroll_view must clear virtual viewport and expose Empty state"
    );

    // P2-14: Re-enter @virtual, claim container via HostApp manual publish FIRST -> auto-publish skips it!
    assert!(ui.store.set(show, true.into()));
    ui.step_with_app(
        SurfaceId(2),
        SurfaceFrameInput::new(ui.root, ViewportMetrics::new([240.0, 120.0]), 1.0, 0.0),
        &mut text,
        &mut (),
    )
    .unwrap();
    bridge.begin_virtual_viewport_publish();
    bridge.set_virtual_viewport(
        &ui.tree,
        fret_host::a11y::VirtualViewport::new(list, 99, 0..1),
        |idx| {
            Some(fret_host::a11y::VirtualItem::new(
                format!("host:{idx}"),
                None,
            ))
        },
    );
    ui.publish_mounted_virtual_viewports_in_pass(&mut bridge);
    bridge.finish_auto_virtual_viewport_pass();
    let host_owned = update(&mut bridge, &ui.tree, ui.root, &mut text);
    let list_node = node(&host_owned, access_id(&bridge, list));
    let first_stub_id = list_node.children()[0];
    // Repeat pass: host-owned stub AccessId must remain stable (no overwrite churn!).
    bridge.begin_virtual_viewport_publish();
    bridge.set_virtual_viewport(
        &ui.tree,
        fret_host::a11y::VirtualViewport::new(list, 99, 0..1),
        |idx| {
            Some(fret_host::a11y::VirtualItem::new(
                format!("host:{idx}"),
                None,
            ))
        },
    );
    ui.publish_mounted_virtual_viewports_in_pass(&mut bridge);
    bridge.finish_auto_virtual_viewport_pass();
    let host_owned_2 = bridge.update(
        &ui.tree,
        ui.root,
        &mut text,
        GraftTarget::new(TreeId::ROOT, 1.0),
    );
    assert!(
        host_owned_2.is_empty(),
        "repeat pass with host-owned viewport must emit zero dirty churn updates, got {} updates",
        host_owned_2.len()
    );
    let _ = first_stub_id;
}

#[test]
fn auto_virtual_viewport_preserves_sticky_offscreen_focus_disjoint_keys_provider_swap_and_rtl() {
    use fret_data::{
        ValueKey,
        patch::{
            VirtualAdapters, VirtualAxis, VirtualAxisSize, VirtualAxisWindow, VirtualKeyOracle,
            VirtualRevision, VirtualWindowItem, VirtualWindowSnapshot,
        },
        runtime::{BundleMountOptions, FretBundle},
    };
    use fret_host::LiveMount;

    // 1. P1-12 + P1-13: Sticky row 0 while scrolled to 100..104, offscreen focused row,
    //    disjoint ValueKey encoding (Str("u:1") vs U64(1)), and provider generation swap!
    #[derive(Debug)]
    struct CollisionOracle(VirtualRevision);
    impl VirtualKeyOracle for CollisionOracle {
        fn revision(&self) -> VirtualRevision {
            self.0
        }
        fn key_at(
            &self,
            _rev: VirtualRevision,
            _axis: VirtualAxis,
            index: usize,
        ) -> Result<Option<ValueKey>, fret_data::patch::VirtualAdapterError> {
            Ok(match index {
                0 => Some(ValueKey::from("u:1")),
                1 => Some(ValueKey::U64(1)),
                i if i < 120 => Some(ValueKey::U64(i as u64 + 10)),
                _ => None,
            })
        }
        fn index_of(
            &self,
            _rev: VirtualRevision,
            _axis: VirtualAxis,
            key: &ValueKey,
        ) -> Result<Option<usize>, fret_data::patch::VirtualAdapterError> {
            Ok(match key {
                ValueKey::Str(s) if s.as_ref() == "u:1" => Some(0),
                ValueKey::U64(1) => Some(1),
                ValueKey::U64(n) if *n >= 10 && (*n as usize - 10) < 120 => Some(*n as usize - 10),
                _ => None,
            })
        }
    }
    let make_snap = |generation: u64,
                     revision: u64,
                     visible: std::ops::Range<usize>,
                     sticky: Vec<usize>,
                     pinned: Vec<usize>| {
        let rev = VirtualRevision {
            generation,
            revision,
        };
        let mut indices: Vec<usize> = sticky.iter().chain(pinned.iter()).copied().collect();
        indices.extend(visible.clone());
        indices.sort_unstable();
        indices.dedup();
        let items = indices.into_iter().map(|row| VirtualWindowItem {
            row,
            column: None,
            value: (row as i64).into(),
            fields: vec![],
        });
        VirtualWindowSnapshot::new(
            rev,
            Arc::new(CollisionOracle(rev)),
            VirtualAxisWindow {
                count: 120,
                visible,
                sticky,
                pinned,
                sizes: VirtualAxisSize::Estimated {
                    estimate: 32.0,
                    measured: Default::default(),
                },
            },
            None,
            items,
        )
        .unwrap()
    };
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 240px, h: 128px, role: .list) {
        for item in @virtual(rows, capacity: 16, overscan: 0) {
            row(key: f"r{item}", role: .list_item, a11y_label: f"Item {item}", h: 32px, focusable: true) {
                text(f"Item {item}")
            }
        }
    }
}
"#,
    )
    .unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("rows", make_snap(1, 1, 0..4, vec![0], vec![]))
        .unwrap();
    let (mut tree, mut store, mut controls) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let live = LiveMount::mount_bundle(
        (&mut tree, &mut store, &mut controls),
        &bundle,
        "Main",
        BundleMountOptions::default().with_virtual_adapters(&adapters),
    )
    .unwrap();
    let list = live.named_node("list").unwrap();
    let mut ui = HostedSurface::from_live_mount(tree, store, controls, live);
    let mut text = test_text();
    ui.step_with_app(
        SurfaceId(3),
        SurfaceFrameInput::new(ui.root, ViewportMetrics::new([240.0, 128.0]), 1.0, 0.0),
        &mut text,
        &mut (),
    )
    .unwrap();

    // Focus row 1 (offscreen once we scroll to 100..104, kept mounted via pinned=[1] / focus lease).
    let row0_node = ui.tree.find_by_key(list, "r0").unwrap();
    let row1_node = ui.tree.find_by_key(list, "r1").unwrap();
    assert!(ui.tree.set_focus_in(ui.root, row1_node));

    let mut bridge = Accessibility::default();
    bridge.set_active(true);
    ui.publish_mounted_virtual_viewports(&mut bridge);
    let u1 = update(&mut bridge, &ui.tree, ui.root, &mut text);
    // Str("u:1") and U64(1) must NOT collide!
    assert_ne!(access_id(&bridge, row0_node), access_id(&bridge, row1_node));
    assert!(u1.nodes.iter().any(|(_, n)| n.label() == Some("Item 0")));
    assert!(u1.nodes.iter().any(|(_, n)| n.label() == Some("Item 1")));

    let mut consumer = Tree::new(u1, true);
    let list_id = access_id(&bridge, list);
    let rows = [
        (access_id(&bridge, row0_node), "Item 0"),
        (access_id(&bridge, row1_node), "Item 1"),
    ];
    let item_ids = |tree: &Tree| {
        let mut parent = tree
            .state()
            .node_by_tree_local_id(list_id, TreeId::ROOT)
            .unwrap();
        while parent.data().children().len() == 1 {
            parent = parent.children().next().unwrap();
        }
        parent.data().children().to_vec()
    };
    // Scroll to 100..104 with sticky row 0 and pinned focused row 1!
    let _ = ui.tree.set_scroll_offset(list, [0.0, 100.0 * 32.0]);
    {
        let (tree, store, _, bundle) = ui.mount_parts_mut().unwrap();
        bundle
            .set_virtual_adapter(
                tree,
                store,
                "rows",
                make_snap(1, 2, 100..104, vec![0], vec![1]),
            )
            .unwrap();
    }
    ui.step_with_app(
        SurfaceId(3),
        SurfaceFrameInput::new(ui.root, ViewportMetrics::new([240.0, 128.0]), 1.0, 0.0),
        &mut text,
        &mut (),
    )
    .unwrap();
    ui.publish_mounted_virtual_viewports(&mut bridge);
    let u2 = update(&mut bridge, &ui.tree, ui.root, &mut text);
    // Unchanged shells can be absent from the delta. Check the retained list and original IDs.
    consumer.update_and_process_changes(u2, &mut IgnoreAccessibilityChanges);
    let children = item_ids(&consumer);
    for (id, label) in rows {
        assert!(children.contains(&id), "{label} missing from the list");
        assert_eq!(
            consumer
                .state()
                .node_by_tree_local_id(id, TreeId::ROOT)
                .unwrap()
                .data()
                .label(),
            Some(label)
        );
    }
    // A provider generation swap must revoke old stub addresses.
    let old_stub_id = *children.last().unwrap();
    assert!(
        consumer
            .state()
            .node_by_tree_local_id(old_stub_id, TreeId::ROOT)
            .is_some()
    );
    {
        let (tree, store, _, bundle) = ui.mount_parts_mut().unwrap();
        bundle
            .set_virtual_adapter(
                tree,
                store,
                "rows",
                make_snap(2, 1, 100..104, vec![0], vec![]),
            )
            .unwrap();
    }
    ui.step_with_app(
        SurfaceId(3),
        SurfaceFrameInput::new(ui.root, ViewportMetrics::new([240.0, 128.0]), 1.0, 0.0),
        &mut text,
        &mut (),
    )
    .unwrap();
    ui.publish_mounted_virtual_viewports(&mut bridge);
    let u3 = update(&mut bridge, &ui.tree, ui.root, &mut text);
    consumer.update_and_process_changes(u3, &mut IgnoreAccessibilityChanges);
    assert!(!item_ids(&consumer).contains(&old_stub_id));
    assert!(
        consumer
            .state()
            .node_by_tree_local_id(old_stub_id, TreeId::ROOT)
            .is_none(),
        "provider generation swap must revoke stale stub AccessIds"
    );

    // 2. P2-12: Horizontal RTL realized-vs-stub spatial parity!
    let rtl_bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &hlist(w: 200px, h: 60px, axis: .x, direction: .rtl, role: .list) {
        for item in @virtual(rows, capacity: 8, overscan: 0) {
            row(key: f"h{item}", role: .list_item, a11y_label: f"Col {item}", w: 50px, h: 60px) {
                text(f"Col {item}")
            }
        }
    }
}
"#,
    )
    .unwrap();
    let mut rtl_adapters = VirtualAdapters::default();
    rtl_adapters
        .insert("rows", make_snap(1, 1, 0..2, vec![], vec![]))
        .unwrap();
    let (mut rtl_tree, mut rtl_store, mut rtl_controls) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let rtl_live = LiveMount::mount_bundle(
        (&mut rtl_tree, &mut rtl_store, &mut rtl_controls),
        &rtl_bundle,
        "Main",
        BundleMountOptions::default().with_virtual_adapters(&rtl_adapters),
    )
    .unwrap();
    let hlist = rtl_live.named_node("hlist").unwrap();
    let mut rtl_ui = HostedSurface::from_live_mount(rtl_tree, rtl_store, rtl_controls, rtl_live);
    rtl_ui
        .step_with_app(
            SurfaceId(4),
            SurfaceFrameInput::new(rtl_ui.root, ViewportMetrics::new([200.0, 60.0]), 1.0, 0.0),
            &mut text,
            &mut (),
        )
        .unwrap();
    let mut rtl_bridge = Accessibility::default();
    rtl_bridge.set_active(true);
    rtl_ui.publish_mounted_virtual_viewports(&mut rtl_bridge);
    let rtl_update = update(&mut rtl_bridge, &rtl_ui.tree, rtl_ui.root, &mut text);
    let mut hlist_node = node(&rtl_update, access_id(&rtl_bridge, hlist));
    while hlist_node.children().len() == 1 {
        hlist_node = node(&rtl_update, hlist_node.children()[0]);
    }
    assert!(
        hlist_node.children().len() >= 3,
        "expected >= 3 children (realized + stub) on RTL hlist, got {:?}",
        hlist_node.children()
    );
    // In horizontal RTL (viewport_width = 200px), item 0 is at right edge (150..200),
    // item 1 is at (100..150), and unrealized stub item 2 must sit to the LEFT of item 1!
    let item1 = node(&rtl_update, hlist_node.children()[1]);
    let stub2 = node(&rtl_update, hlist_node.children()[2]);
    let b1 = item1.bounds().expect("realized RTL item 1 bounds");
    let b2 = stub2.bounds().expect("unrealized RTL stub 2 bounds");
    let b1_tx = item1.transform().map_or(0.0, |t| t.as_coeffs()[4]);
    let b2_tx = stub2.transform().map_or(0.0, |t| t.as_coeffs()[4]);
    let item1_x0 = b1.x0 + b1_tx;
    let stub2_x1 = b2.x1 + b2_tx;
    assert!(
        (stub2_x1 - item1_x0).abs() <= 0.5,
        "horizontal RTL stub 2 ({}..{}) must sit flush to the left of realized item 1 ({}..{})",
        b2.x0 + b2_tx,
        stub2_x1,
        item1_x0,
        b1.x1 + b1_tx
    );
}

use super::common::test_text;
use super::package;
