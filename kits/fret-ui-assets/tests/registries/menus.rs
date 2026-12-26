use std::{sync::Arc, time::Duration};

use fret_core::{
    ChangeReason, ChangeSource, EditMode, EditPhase, InputEvent, KeyCode, KeyStroke, PseudoState,
    SeatId, UiAction, semantics::SemanticsRole,
};
use fret_data::{DataStore, UiValue};
use fret_test::{Finder, FretTester};

use crate::{
    craft_harness::{key_down as key, mount_tracked, record},
    fixtures::{
        ExpectedWrite, accept_write, assert_trigger, keyed, mount_registry_fixture,
        mount_studio_component, set_list, tags, text,
    },
    gallery::{CAMERA_KEY, app_menu_item, gallery_data},
    outliner::{attach_outliner, outliner},
    package_fixtures,
};

#[test]
fn official_command_palette_executes_against_the_outliner_before_it_opened() {
    use fret_core::{
        ChangeSource, CommandContext, CommandDescriptor, ContextTag, KeyChord, SeatId,
        semantics::SemanticsFlags,
    };

    let source = package_fixtures::fixture(
        r#"@fret(1)

import "@fret_ui/stories/app/_command_palette.fret" as app

import "@fret_ui/stories/studio/workspace.fret" as studio

export import "@fret_ui/studio" as outline_rows

import "@fret_ui/app/themes" as app_theme

import "@fret_ui/studio/themes" as studio_theme

export component Fixture() {
    row(w: 100%, h: 100%) {
        studio::Gallery &workspace()
        app::GalleryCommandPalette &palette()
    }
}
"#,
    );
    let mut store = gallery_data();
    let open = store.path("showcase.palette_open");
    assert!(store.set(open, UiValue::Bool(false)));
    set_list(&mut store, "showcase.palette_results", []);
    let open_palette = store.action_interner_mut().intern("showcase.palette.open");
    let rename = store
        .action_interner_mut()
        .intern("fret-ui-studio.outliner.rename");
    let mut ui = mount_tracked(source, "Fixture", (888., 648.), &tags(), store);
    attach_outliner(&mut ui);
    ui.tree
        .commands_mut()
        .register(CommandDescriptor::new(open_palette, "Open command palette"));
    ui.tree.commands_mut().register(
        CommandDescriptor::new(rename, "Rename")
            .with_argument_resolver(|_, context| context.entity().cloned())
            .with_enablement(|_, context, args| {
                context.tags().iter().any(|tag| tag.0 == "Outliner")
                    && args.and_then(UiValue::as_str) == Some("camera")
            }),
    );
    ui.pump(Duration::ZERO).unwrap();
    let root = ui.root();
    let row = outliner(&ui).row_node_by_key(&CAMERA_KEY.into()).unwrap();
    let outline = keyed(&ui, "outline");
    let console = package_fixtures::part(&ui, "console");
    ui.tree
        .set_key_context(outline, Some(ContextTag("Outliner".into())));
    ui.tree
        .set_key_context(console, Some(ContextTag("LogConsole".into())));
    let [clear] = Finder::Role(SemanticsRole::Button)
        .and(Finder::Label("Clear"))
        .within(Finder::Id(console))
        .find(&ui.snapshot())
        .try_into()
        .unwrap();
    let panel = ui.tree.find_by_key(root, "command_palette_panel").unwrap();
    let result = Finder::Role(SemanticsRole::Option)
        .and(Finder::Label("Rename"))
        .within(Finder::Id(panel));
    ui.tree.set_command_entity(row, Some(text("camera")));

    let open_from = |ui: &mut FretTester, seat, focus| {
        assert!(ui.tree.set_focus_for_seat(root, seat, focus));
        let original = ui.tree.capture_command_context(root, seat, None).unwrap();
        assert!(
            ui.tree
                .execute_command(open_palette, &original, None, ChangeSource::Gamepad)
        );
        let actions = ui.take_output().actions;
        let [
            UiAction::Trigger {
                action,
                command_context: Some(captured),
                ..
            },
        ] = actions.as_slice()
        else {
            panic!("expected the registered open action")
        };
        assert_eq!(*action, open_palette);
        assert_eq!(**captured, original);
        assert!(
            ui.tree
                .set_next_layer_command_context(panel, Arc::clone(captured))
        );
        assert!(ui.store.set(open, UiValue::Bool(true)));
        ui.pump(Duration::ZERO).unwrap();
        captured.clone()
    };
    let render_result = |ui: &mut FretTester, context: &CommandContext, expected_shortcut: &str| {
        let command = ui.tree.commands().get(rename).unwrap();
        let opening = ui
            .tree
            .layer_command_context(panel, context.seat())
            .expect("palette captures the opening seat's command context");
        assert_eq!(opening.focus(), context.focus());
        let shortcut = ui
            .tree
            .effective_command_shortcut(rename, context)
            .map(|chord| chord.label(ui.tree.shortcut_platform()))
            .unwrap_or_default();
        let disabled = ui
            .tree
            .evaluate_overlay_command(panel, rename, opening, None)
            != fret_core::CommandAvailability::Enabled;
        let entry = record([
            ("id", UiValue::U64(u64::from(command.action.0))),
            ("label", text(&command.label)),
            ("shortcut", text(&shortcut)),
            ("disabled", UiValue::Bool(disabled)),
            ("detail", UiValue::Null),
            ("disabled_reason", UiValue::Null),
            ("icon", UiValue::Null),
            ("keywords", UiValue::Null),
            ("always_visible", UiValue::Bool(false)),
            ("has_submenu", UiValue::Bool(false)),
        ]);
        set_list(&mut ui.store, "showcase.palette_results", [entry]);
        ui.pump(Duration::ZERO).unwrap();
        let [result] = result.find(&ui.snapshot()).try_into().unwrap();
        let shortcut = package_fixtures::parts(ui, "shortcut")
            .find(|&node| {
                std::iter::successors(ui.tree.parent(node), |&node| ui.tree.parent(node))
                    .any(|node| node == result)
            })
            .and_then(|node| ui.tree.text_content(node));
        assert_eq!(
            shortcut.map(|t| t.as_str()),
            (!expected_shortcut.is_empty()).then_some(expected_shortcut)
        );
        result
    };

    let log = open_from(&mut ui, SeatId::PRIMARY, clear);
    assert_eq!(log.focus(), Some(clear));
    assert!(log.tags().iter().any(|tag| tag.0 == "LogConsole"));
    let disabled = render_result(&mut ui, &log, "");
    assert!(
        ui.tree
            .semantic_flags(disabled)
            .contains(SemanticsFlags::DISABLED)
    );
    ui.click(&result, false).unwrap();
    assert!(ui.take_output().actions.is_empty());
    assert!(ui.store.set(open, UiValue::Bool(false)));
    ui.pump_until_settled().unwrap();
    assert_eq!(ui.tree.layer_surface(panel), None);

    let seat = SeatId(7);
    let captured = open_from(&mut ui, seat, row);
    assert_eq!(captured.seat(), seat);
    assert_eq!(captured.surface(), root);
    assert_eq!(captured.focus(), Some(row));
    assert!(captured.tags().iter().any(|tag| tag.0 == "Outliner"));
    assert_eq!(captured.entity(), Some(&text("camera")));
    let pick = render_result(&mut ui, &captured, "F2");
    assert!(
        !ui.tree
            .semantic_flags(pick)
            .contains(SemanticsFlags::DISABLED)
    );
    let search = keyed(&ui, "command_palette_search");
    assert_eq!(ui.tree.focused_for_seat(seat), Some(search));
    assert!(ui.tree.commands_mut().remap(
        rename,
        Some(KeyChord::single(KeyStroke::logical(
            KeyCode::Function(4),
            Default::default()
        )))
    ));
    assert_eq!(render_result(&mut ui, &captured, "F4"), pick);
    ui.click(&result, true).unwrap();
    let output = ui.take_output();
    assert_trigger(&ui, &output.actions, pick, "showcase.palette.pick");
    let [
        UiAction::Trigger {
            payload: Some(UiValue::U64(id)),
            command_context: Some(opening),
            ..
        },
    ] = output.actions.as_slice()
    else {
        panic!("expected a palette pick with its opening context");
    };
    assert_eq!(*id, u64::from(rename.0));
    assert_eq!(opening.seat(), seat);
    assert!(
        ui.tree
            .execute_overlay_command(panel, rename, opening, None, ChangeSource::Mouse)
    );
    assert_eq!(ui.tree.focused_for_seat(seat), Some(row));
    assert!(
        matches!(ui.take_output().actions.as_slice(), [UiAction::Trigger { source, action, payload: Some(entity), seat: origin, surface, command_context: Some(context), .. }]
        if (*source, *action, *origin) == (row, rename, seat)
            && *surface == ui.tree.surface_origin(root)
            && entity.as_str() == Some("camera")
            && *context == captured)
    );
}

#[test]
fn checkable_menu_entries_can_override_the_enclosing_close_policy() {
    for (registry, template, theme, label_param, trigger_slot) in [
        ("app", "Menu", "dark", "trigger_label", ""),
        (
            "studio",
            "ContextMenu",
            "studio_dark",
            "label",
            r#"fill target {
                button(key: "context_target", w: 80px, h: 24px, a11y_label: "Options")
            }"#,
        ),
    ] {
        let mut ui = mount_registry_fixture(
            registry,
            "Fixture",
            format!(
                r#"@fret(1)

import {{ {template}, {theme} }} from "@fret_ui/{registry}"

export component Fixture() {{
    col(w: 320px, h: 240px) @theme(apply: {theme}) {{
        {template}({label_param}: "Options", close_on_select: false, items: [
                            {{ id: 1u64, label: "Show guides", kind: .Checkbox, default_checked: false }},
                            {{ id: 2u64, label: "Snap to grid", kind: .Radio, close_on_select: true }},
                        ]) {{ {trigger_slot} }}
    }}
}}
"#
            ),
            (320.0, 240.0),
            DataStore::new(),
        );
        ui.pump(Duration::ZERO).unwrap();
        open_test_menu(&mut ui, registry);
        ui.pump(Duration::from_millis(160)).unwrap();
        let [checkbox] = Finder::Role(SemanticsRole::MenuItemCheckBox)
            .find(&ui.snapshot())
            .try_into()
            .unwrap();
        let menu = Finder::Role(SemanticsRole::Menu);
        assert_eq!(ui.tree.focused(), Some(checkbox));
        key(&mut ui, KeyCode::Enter);
        ui.pump(Duration::ZERO).unwrap();
        assert!(
            ui.tree
                .pseudo_state(checkbox)
                .contains(PseudoState::CHECKED)
        );
        assert_eq!(menu.find(&ui.snapshot()).len(), 1);

        ui.click(&Finder::Role(SemanticsRole::MenuItemRadio), true)
            .unwrap();
        ui.pump(Duration::from_millis(160)).unwrap();
        assert!(menu.find(&ui.snapshot()).is_empty());
    }
}

fn open_test_menu(ui: &mut FretTester, registry: &str) {
    if registry == "app" {
        ui.click(&Finder::Key("menu_trigger"), true).unwrap();
    } else {
        let target = keyed(ui, "context_target");
        assert!(ui.tree.set_focus_in(ui.root(), target));
        ui.dispatch(InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Function(10),
                fret_core::input::Modifiers {
                    shift: true,
                    ..Default::default()
                },
            ),
            repeat: false,
        });
    }
}

#[test]
fn menu_checks_settle_with_host_receipts_and_local_defaults() {
    use fret_base::{WriteOutcome, WriteRejection};
    use fret_core::semantics::{SemanticsFlags, SemanticsRole};

    fn entry(name: &str) -> Finder<'_> {
        let role = if name.contains("radio") {
            SemanticsRole::MenuItemRadio
        } else {
            SemanticsRole::MenuItemCheckBox
        };
        Finder::Role(role).and(Finder::Label(name))
    }

    let items = |registry, host_check, host_radio: bool, local_default| {
        let item = |id: u64, label, radio, group: &str, checked, default_checked: UiValue| {
            if registry == "app" {
                app_menu_item(
                    id,
                    label,
                    [
                        ("kind", (if radio { 2u64 } else { 1u64 }).into()),
                        (
                            "group",
                            if group.is_empty() {
                                UiValue::Null
                            } else {
                                text(group)
                            },
                        ),
                        ("checked", checked),
                        ("default_checked", default_checked),
                    ],
                )
            } else {
                record([
                    // MenuEntryKind::Checkbox and MenuEntryKind::Radio.
                    ("kind", (if radio { 2u64 } else { 1u64 }).into()),
                    ("id", id.into()),
                    ("label", text(label)),
                    ("shortcut", UiValue::Null),
                    ("icon", UiValue::Null),
                    ("disabled", false.into()),
                    ("separator", false.into()),
                    ("checked", checked),
                    ("close_on_select", UiValue::Null),
                    ("items", UiValue::List([].into())),
                    ("group", text(group)),
                    (
                        "default_checked",
                        default_checked.as_bool().unwrap_or(false).into(),
                    ),
                    ("destructive", false.into()),
                ])
            }
        };
        [
            item(
                10,
                "Host check",
                false,
                "",
                UiValue::Bool(host_check),
                true.into(),
            ),
            item(
                11,
                "Host radio A",
                true,
                "host",
                (!host_radio).into(),
                UiValue::Null,
            ),
            item(
                12,
                "Host radio B",
                true,
                "host",
                host_radio.into(),
                UiValue::Null,
            ),
            item(
                13,
                "Local check",
                false,
                "",
                UiValue::Null,
                UiValue::Bool(local_default),
            ),
            item(
                14,
                "Local radio A",
                true,
                "local",
                UiValue::Null,
                true.into(),
            ),
            item(
                15,
                "Local radio B",
                true,
                "local",
                UiValue::Null,
                UiValue::Null,
            ),
        ]
    };
    for (registry, item_type, component, theme, menu) in [
        (
            "app",
            "MenuItem",
            "Menu",
            "dark",
            r#"Menu(trigger_label: "Options", items: entries) {
                on check_request(request) => emit check(request)
            }"#,
        ),
        (
            "studio",
            "MenuEntry",
            "ContextMenu",
            "studio_dark",
            r#"
ContextMenu(label: "Options", items: entries) {
    on check(request) => emit check(request)
    fill target {
        button(key: "context_target", w: 80px, h: 24px, a11y_label: "Options")
    }
}
"#,
        ),
    ] {
        let items = |host_check, host_radio, local_default| {
            items(registry, host_check, host_radio, local_default)
        };
        let mut store = DataStore::new();
        set_list(&mut store, "entries", items(false, false, true));
        let entries = store.path("entries");
        let mut ui = mount_registry_fixture(
            registry,
            "Fixture",
            format!(
                r#"@fret(1)

import {{ {component}, {item_type}, MenuCheckRequest, {theme} }} from "@fret_ui/{registry}"

extern readonly entries: List<{item_type}>

action check(MenuCheckRequest) = "test.menu.check"

export component Fixture() {{
    col(w: 100%, h: 100%, align_x: .start) @theme(apply: {theme}) {{
        {menu}
    }}
}}
"#,
            ),
            (420.0, 380.0),
            store,
        );
        let open = |ui: &mut FretTester| {
            open_test_menu(ui, registry);
            ui.pump_until_settled().unwrap();
            assert!(ui.take_output().actions.is_empty());
        };
        let check_state = |ui: &FretTester, name, checked| {
            let [node] = entry(name).find(&ui.snapshot()).try_into().unwrap();
            assert_eq!(
                ui.tree
                    .semantic_flags(node)
                    .contains(SemanticsFlags::CHECKED),
                checked,
                "{registry}: {name}"
            );
            node
        };
        let request = |ui: &mut FretTester, name, source, id, next| {
            ui.click(&entry(name), true).unwrap();
            let actions = ui.take_output().actions;
            assert!(
                matches!(actions.as_slice(),
                    [UiAction::Trigger { action, source: actual, payload: Some(payload), .. }]
                        if *actual == source
                            && ui.store.action_interner().resolve(*action) == Some("test.menu.check")
                            && *payload == record([("key", UiValue::U64(id)), ("checked", UiValue::Bool(next))])
                ),
                "{registry}: {actions:?}"
            );
            actions.into_iter().next().unwrap()
        };
        ui.pump(Duration::ZERO).unwrap();
        open(&mut ui);
        let host_check = check_state(&ui, "Host check", false);
        let action = request(&mut ui, "Host check", host_check, 10, true);
        check_state(&ui, "Host check", false);
        assert!(ui.acknowledge_base_write(
            &action,
            WriteOutcome::Rejected(WriteRejection {
                code: "veto".into(),
                message: "Rejected".into()
            })
        ));
        ui.pump(Duration::ZERO).unwrap();
        check_state(&ui, "Host check", false);
        let action = request(&mut ui, "Host check", host_check, 10, true);
        set_list(&mut ui.store, "entries", items(true, false, false));
        assert!(ui.acknowledge_base_write(
            &action,
            WriteOutcome::Accepted {
                canonical: true.into(),
                revision: ui.store.revision(entries).unwrap(),
            }
        ));
        ui.pump(Duration::ZERO).unwrap();
        check_state(&ui, "Host check", true);
        check_state(&ui, "Local check", true);
        ui.click(&entry("Local check"), true).unwrap();
        check_state(&ui, "Local check", false);
        check_state(&ui, "Local radio A", true);
        ui.click(&entry("Local radio B"), true).unwrap();
        check_state(&ui, "Local radio A", false);
        check_state(&ui, "Local radio B", true);
        assert!(ui.take_output().actions.is_empty());

        let host_radio = check_state(&ui, "Host radio B", false);
        let action = request(&mut ui, "Host radio B", host_radio, 12, true);
        check_state(&ui, "Host radio A", true);
        check_state(&ui, "Host radio B", false);
        assert!(ui.acknowledge_base_write(
            &action,
            WriteOutcome::Rejected(WriteRejection {
                code: "veto".into(),
                message: "Rejected".into()
            })
        ));
        set_list(&mut ui.store, "entries", items(false, true, true));
        ui.pump(Duration::ZERO).unwrap();
        key(&mut ui, KeyCode::Escape);
        ui.pump_until_settled().unwrap();
        open(&mut ui);
        check_state(&ui, "Host check", false);
        check_state(&ui, "Host radio A", false);
        check_state(&ui, "Host radio B", true);
        check_state(&ui, "Local check", false);
        check_state(&ui, "Local radio B", true);
    }
}

#[test]
fn studio_context_menu_opens_at_the_keyboard_target_and_dispatches_the_command_id() {
    use fret_core::{
        CommandDescriptor, PseudoState, behaviors::PlacementTarget, input::Modifiers,
        semantics::SemanticsFlags,
    };

    let mut store = DataStore::new();
    let command = store.action_interner_mut().intern("scene.rename");
    let command_id = UiValue::U64(u64::from(command.0));
    let open = store.path("menu_open");
    assert!(store.set(open, false.into()));
    let id = store.path("command_id");
    assert!(store.set(id, command_id.clone()));
    let label = store.path("command_label");
    assert!(store.set(label, text("Rename")));
    let mut tester = mount_studio_component(
        r#"
ContextMenu(key: "context", open <=> context_open, items: [
    { id: command_id, label: command_label, icon: $Icons.edit, shortcut: "F2" },
    { id: command_id + 1u64, separator: true },
    { id: command_id + 2u64, label: "Lock", kind: .Checkbox, checked: true, disabled: true },
]) {
    on dismiss => emit close_menu()
    on select(id) => emit menu_choose(id)
    fill target {
        button &source(key: "source", a11y_label: "Scene", w: 80px, h: 24px)
    }
}
"#,
        store,
    );
    tester
        .tree
        .commands_mut()
        .register(CommandDescriptor::new(command, "Rename"));
    let source = keyed(&tester, "source");
    let root = tester.root();
    tester.tree.set_command_entity(source, Some(text("camera")));
    assert!(tester.tree.set_focus_in(root, source));
    let bounds = tester.tree.visual_bounds(source).unwrap();
    let point = [bounds.x, bounds.y + bounds.height];
    let modifiers = Modifiers {
        shift: true,
        ..Default::default()
    };
    assert!(
        tester
            .dispatch(InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Function(10), modifiers),
                repeat: false,
            })
            .consumed
    );
    assert!(tester.tree.surface_layers(root).next().is_none());
    let control_node = keyed(&tester, "context");
    let control = tester.base.control(control_node).unwrap();
    let state = tester.base.state(control).unwrap();
    let panel = state.part(fret_base::PartId("content")).unwrap();
    accept_write(
        &mut tester,
        control_node,
        open,
        true,
        ExpectedWrite::Base(false.into()),
        (ChangeSource::Keyboard, ChangeReason::Programmatic),
    );
    let layer = tester.tree.surface_layers(root).next().unwrap();
    assert_eq!(layer.placement_target, Some(PlacementTarget::Point(point)));
    assert_eq!(layer.root, panel);
    let context = tester
        .tree
        .layer_command_context(panel, SeatId::PRIMARY)
        .unwrap();
    assert_eq!(context.entity(), Some(&text("camera")));
    assert_eq!(context.focus(), Some(source));
    assert_eq!(
        Finder::Role(SemanticsRole::Separator)
            .find(&tester.snapshot())
            .len(),
        1
    );
    let [check] = Finder::Role(SemanticsRole::MenuItemCheckBox)
        .find(&tester.snapshot())
        .try_into()
        .unwrap();
    assert_eq!(
        tester.tree.semantic_node(check).unwrap().role,
        SemanticsRole::MenuItemCheckBox
    );
    assert!(
        tester
            .tree
            .semantic_flags(check)
            .contains(SemanticsFlags::DISABLED | SemanticsFlags::CHECKED)
    );
    let [rename_item] = Finder::Role(SemanticsRole::MenuItem)
        .and(Finder::Label("Rename"))
        .find(&tester.snapshot())
        .try_into()
        .unwrap();
    assert!(tester.mounted().unwrap().live_nodes().any(|node| {
        std::iter::successors(Some(node), |&node| tester.tree.parent(node))
            .any(|node| node == rename_item)
            && matches!(tester.tree.kind(node), Some(fret_core::NodeKind::Icon(icon)) if !icon.paths().is_empty())
    }), "the Rename command must render its registered icon");
    assert!(
        matches!(tester.tree.text_content(package_fixtures::part(&tester, "shortcut")), Some(fret_core::text::TextContent::Plain(shortcut)) if shortcut == "F2")
    );
    let _ = tester.take_output();
    key(&mut tester, KeyCode::Enter);
    let chosen = tester.take_output();
    let opening = chosen
        .actions
        .iter()
        .find_map(|action| match action {
            UiAction::Trigger {
                action,
                payload: Some(id),
                command_context,
                ..
            } if tester.store.action_interner().resolve(*action) == Some("menu.choose")
                && id == &command_id =>
            {
                command_context.as_deref()
            }
            _ => None,
        })
        .unwrap_or_else(|| {
            panic!(
                "expected menu choice with opening context: {:?}",
                chosen.actions
            )
        });
    assert!(tester.tree.queue_overlay_command(
        panel,
        command,
        opening,
        fret_core::ChangeSource::Keyboard
    ));
    let close_write = chosen
        .actions
        .iter()
        .rfind(|action| {
            matches!(
                action,
                UiAction::SetPath {
                    path,
                    mode: EditMode::Absolute(UiValue::Bool(false)),
                    phase: EditPhase::Commit,
                    ..
                } if *path == open
            )
        })
        .unwrap_or_else(|| panic!("expected context menu close write: {:?}", chosen.actions));
    assert!(tester.store.set(open, false.into()));
    let revision = tester.store.revision(open).unwrap();
    assert!(tester.acknowledge_base_write(
        close_write,
        fret_base::WriteOutcome::Accepted {
            canonical: false.into(),
            revision,
        },
    ));
    tester.pump(Duration::ZERO).unwrap();
    assert!(
        tester
            .tree
            .pseudo_state(panel)
            .contains(PseudoState::EXITING)
    );
    tester.pump_until_settled().unwrap();
    assert!(tester.tree.surface_layers(root).next().is_none());
    assert_eq!(tester.tree.focused(), Some(source));
}

#[test]
fn studio_menu_bar_switches_to_the_hovered_menu() {
    let mut tester = mount_studio_component(
        r#"MenuBar(menus: [
    { id: 1u64, label: "File", items: [{ id: 3u64, label: "New" }] },
    { id: 2u64, label: "Edit", items: [
        { id: 4u64, label: "Copy" },
        { id: 5u64, label: "Snap", kind: .Checkbox, default_checked: false },
    ] },
]) {
    on select(id) => emit studio_command(id)
}"#,
        DataStore::new(),
    );
    let trigger = |label| Finder::Role(SemanticsRole::MenuItem).and(Finder::Label(label));
    tester.click(&trigger("File"), true).unwrap();
    tester.pump(Duration::ZERO).unwrap();
    assert!(!Finder::Label("New").find(&tester.snapshot()).is_empty());
    tester.hover(&trigger("Edit"), false).unwrap();
    tester.pump(Duration::ZERO).unwrap();
    assert!(Finder::Label("New").find(&tester.snapshot()).is_empty());
    let [copy] = Finder::Role(SemanticsRole::MenuItem)
        .and(Finder::Label("Copy"))
        .find(&tester.snapshot())
        .try_into()
        .unwrap();
    assert_eq!(tester.tree.focused(), Some(copy));
    key(&mut tester, KeyCode::Arrow(fret_core::NavDirection::Down));
    let [snap] = Finder::Role(SemanticsRole::MenuItemCheckBox)
        .and(Finder::Label("Snap"))
        .find(&tester.snapshot())
        .try_into()
        .unwrap();
    assert_eq!(tester.tree.focused(), Some(snap));
    key(&mut tester, KeyCode::Enter);
    assert!(
        tester
            .tree
            .pseudo_state(snap)
            .contains(PseudoState::CHECKED)
    );
    let output = tester.take_output();
    assert!(output.actions.iter().any(|action| matches!(action,
        UiAction::Trigger { source, action, payload: Some(payload), .. }
            if *source == snap && tester.store.action_interner().resolve(*action) == Some("studio.command")
                && payload.as_u64() == Some(5)
    )), "expected the Snap command ID, got {:?}", output.actions);
}

#[test]
fn command_palettes_deliver_one_typed_selection_per_activation() {
    use fret_core::semantics::{SemanticActionRequest, SemanticsActions};
    for (registry, component, args, body) in [
        (
            "app",
            "CommandPalette",
            r#"items: [{ id: 42u64, label: "Run" }]"#,
            "",
        ),
        (
            "studio",
            "CommandPalette",
            r#"commands: [{ id: 42u64, label: "Run" }]"#,
            "",
        ),
        (
            "app",
            "CommandDialog",
            "",
            r#"ui::CommandInput()
            ui::CommandList() { ui::CommandItem(value: 42u64, label: "Run") }"#,
        ),
    ] {
        let source = format!(
            r#"@fret(1)
import "@fret_ui/{registry}" as ui
action picked(RowKey) = "picked"
export component Fixture() {{
    state shown: Bool = true
    col(w: 100%, h: 100%) {{
        ui::{component}(open <=> shown, {args}) {{
            on select(id) => emit picked(id)
            {body}
        }}
    }}
}}"#
        );
        let mut ui =
            package_fixtures::mount(&source, "Fixture", (800., 600.), &tags(), DataStore::new());
        ui.pump(Duration::ZERO).unwrap();
        let [option] = ui
            .find_all(&Finder::Role(SemanticsRole::Option))
            .try_into()
            .unwrap();
        let editor = ui.tree.focused().unwrap();
        for path in 0..3 {
            ui.pump(Duration::from_millis(16)).unwrap();
            match path {
                0 => {
                    ui.click(&Finder::Id(option), true).unwrap();
                }
                1 => {
                    let _ = ui.tree.set_focus_in(ui.root(), editor);
                    key(&mut ui, KeyCode::Home);
                    key(&mut ui, KeyCode::Enter);
                }
                _ => assert!(ui.run_semantic_action(SemanticActionRequest {
                    target: option,
                    semantics_id: ui.tree.semantics_id(option),
                    action: SemanticsActions::ACTIVATE,
                    numeric: None
                })),
            }
            ui.pump(Duration::ZERO).unwrap();
            let actions = ui.take_output().actions;
            let keys = actions
                .iter()
                .filter_map(|a| match a {
                    UiAction::Trigger {
                        action, payload, ..
                    } if ui.store.action_interner().resolve(*action) == Some("picked") => {
                        Some(payload.clone())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                keys,
                [Some(UiValue::U64(42))],
                "{registry}::{component} path {path}: {actions:?}"
            );
        }
    }
}
