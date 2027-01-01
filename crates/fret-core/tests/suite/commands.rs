use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use fret_core::behaviors::{Layer, LayerKind, NavTarget};
use fret_core::input::CaptureRequest;
use fret_core::input::PointerCapture;
use fret_core::{
    ActionId, ChangeSource, CommandAvailability, CommandContext, CommandDescriptor, CommandRoute,
    ContextDomain, ContextFallback, ContextLookup, ContextOrigin, ContextSlotValue, ContextTag,
    EventKind, InputEvent, KeyBinding, KeyChord, KeyCode, KeyRoutePolicy, KeyStroke, Modifiers,
    NodeId, NodeKind, NodeStyle, PointerButton, PointerId, PseudoState, SeatId, ShortcutPlatform,
    ShortcutStroke, UiAction, UiTree, UiValue, UndoPolicy, WakeDemand,
};
use fret_render::Rect;

const RENAME: ActionId = ActionId(1);

fn node(tree: &mut UiTree, parent: Option<NodeId>, bounds: Rect) -> NodeId {
    let node = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All),
    );
    tree.node_mut(node).unwrap().set_bounds(bounds).unwrap();
    if let Some(parent) = parent {
        tree.append_child(parent, node).unwrap();
    }
    node
}

fn function(tree: &mut UiTree, surface: NodeId, code: u8) -> bool {
    key(tree, surface, KeyCode::Function(code))
}

fn key(tree: &mut UiTree, surface: NodeId, code: KeyCode) -> bool {
    tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(code, Modifiers::default()),
            repeat: false,
        },
        Default::default(),
    )
    .consumed
}

fn setup() -> (UiTree, NodeId, NodeId, NodeId) {
    let mut tree = UiTree::new();
    let surface = node(&mut tree, None, Rect::new(0.0, 0.0, 180.0, 160.0));
    let outliner = node(&mut tree, Some(surface), Rect::new(0.0, 0.0, 160.0, 65.0));
    let console = node(&mut tree, Some(surface), Rect::new(0.0, 80.0, 160.0, 65.0));
    tree.set_key_context(outliner, Some(ContextTag("Outliner".into())));
    tree.set_key_context(console, Some(ContextTag("LogConsole".into())));
    tree.set_focus(Some(outliner));
    tree.set_command_entity(outliner, Some(UiValue::I64(73)));
    let mut rename = CommandDescriptor::new(RENAME, "Rename").with_enablement(|_, ctx, args| {
        ctx.tags().iter().any(|tag| tag.0 == "Outliner")
            && ctx.entity() == Some(&UiValue::I64(73))
            && matches!(
                args.and_then(UiValue::as_str),
                Some("entity-name" | "shortcut-name")
            )
    });
    rename =
        rename.with_checked(|_, _, args| args.and_then(UiValue::as_str) == Some("shortcut-name"));
    rename.default_args = Some("entity-name".into());
    tree.commands_mut().register(rename);
    (tree, surface, outliner, console)
}

#[test]
fn menu_groups_prune_hidden_and_missing_entries_before_inserting_separators() {
    use fret_core::{
        MenuEntryKind::Command, MenuPlacement, MenuRegistry, MenuSurfaceKind, ProjectedMenuItem,
    };
    let (mut tree, root, target, _) = setup();
    let hidden = ActionId(2);
    let locked = ActionId(3);
    tree.commands_mut().register(
        CommandDescriptor::new(hidden, "Hidden")
            .with_availability(|_, _, _| CommandAvailability::Hidden),
    );
    tree.commands_mut().register(
        CommandDescriptor::new(locked, "Lock")
            .with_icon("padlock")
            .with_argument_resolver(|_, context| context.entity().cloned())
            .with_checked(|_, _, args| args == Some(&UiValue::I64(73)))
            .with_availability(|_, _, _| disabled("Read only")),
    );
    let mut registry = MenuRegistry::new();
    registry.register_surface("edit", MenuSurfaceKind::ContextMenu);
    for (group, order) in [
        ("tail", 10),
        ("first", -2),
        ("middle", 0),
        ("empty", 0),
        ("last", 10),
        ("leading", -3),
        ("trailing", 20),
    ] {
        registry.register_group("edit", group, order);
    }
    for (group, order, action) in [
        ("leading", 0, hidden),
        ("tail", 0, locked),
        ("first", 3, RENAME),
        ("first", 3, locked),
        ("first", -1, locked),
        ("middle", 0, hidden),
        ("empty", 0, ActionId(99)),
        ("last", 0, RENAME),
        ("trailing", 0, hidden),
    ] {
        registry.place(MenuPlacement::new("edit", group, order, Command(action)));
    }
    let ctx = context(&tree, root, target);
    let project = |id| {
        registry.project(
            tree.commands(),
            &tree,
            &ctx,
            id,
            None,
            ShortcutPlatform::Linux,
        )
    };
    assert!(project("unknown").items().is_empty());
    let menu = project("edit");
    assert_eq!(menu.kind(), Some(MenuSurfaceKind::ContextMenu));
    let actions: Vec<_> = menu
        .items()
        .iter()
        .map(|item| match item {
            ProjectedMenuItem::Command(node) => Some(node.command().action()),
            ProjectedMenuItem::Separator => None,
            ProjectedMenuItem::Submenu { .. } => unreachable!(),
        })
        .collect();
    assert_eq!(
        actions,
        [
            Some(locked),
            Some(RENAME),
            Some(locked),
            None,
            Some(locked),
            None,
            Some(RENAME)
        ]
    );
    let ProjectedMenuItem::Command(node) = &menu.items()[0] else {
        unreachable!()
    };
    assert_eq!(node.command().label(), "Lock");
    assert_eq!(node.command().icon(), Some("padlock"));
    assert_eq!(node.command().availability(), &disabled("Read only"));
    assert_eq!(node.command().checked(), Some(true));
}

#[test]
fn submenu_cycles_are_path_local_and_empty_branches_disappear() {
    use fret_core::input::{
        MenuEntryKind, MenuPlacement, MenuRegistry, MenuSurfaceKind, ProjectedMenuItem,
    };
    let (tree, root, target, _) = setup();
    let mut menus = MenuRegistry::new();
    menus.register_surface("bar", MenuSurfaceKind::MenuBar);
    for name in ["child", "empty", "loop"] {
        menus.register_surface(name, MenuSurfaceKind::Submenu);
    }
    for (parent, child) in [
        ("bar", "bar"),
        ("bar", "empty"),
        ("empty", "loop"),
        ("loop", "empty"),
        ("bar", "child"),
        ("child", "bar"),
        ("bar", "child"),
    ] {
        menus.place(MenuPlacement::new(
            parent,
            child,
            0,
            MenuEntryKind::Submenu {
                id: child.into(),
                label: "Object".into(),
                icon: Some("box".into()),
            },
        ));
    }
    menus.place(MenuPlacement::new(
        "child",
        "actions",
        0,
        MenuEntryKind::Command(RENAME),
    ));
    let ctx = context(&tree, root, target);
    let bar = menus.project(
        tree.commands(),
        &tree,
        &ctx,
        "bar",
        None,
        tree.shortcut_platform(),
    );
    assert_eq!(bar.items().len(), 2);
    for item in bar.items() {
        let ProjectedMenuItem::Submenu { label, icon, menu } = item else {
            unreachable!()
        };
        assert_eq!(label.as_str(), "Object");
        assert_eq!(icon.as_deref(), Some("box"));
        assert_eq!(menu.id(), "child");
        assert!(
            matches!(menu.items(), [ProjectedMenuItem::Command(node)] if node.command().action() == RENAME)
        );
    }
}

#[test]
fn menu_shortcuts_use_winning_invocations_then_controller_hints() {
    use fret_core::{
        Keymap, MenuEntryKind, MenuPlacement, MenuRegistry, ProjectedMenu, ProjectedMenuItem,
        WhenExpr,
    };
    let (mut tree, root, target, other) = setup();
    tree.commands_mut()
        .register(CommandDescriptor::new(RENAME, "Rename").with_shortcut_hint("F2"));
    slot(&mut tree, target, "active", true);
    let mut map = Keymap::default();
    let mut binding = functions(RENAME, &[3]);
    binding.context = Some(ContextTag("Outliner".into()));
    binding.when = Some(
        map.compile_when(&WhenExpr::Defined("active".into()))
            .unwrap(),
    );
    map.bind(binding);
    let mut wrong_args = functions(RENAME, &[6]);
    wrong_args.args = Some(true.into());
    wrong_args.layer = 1;
    map.bind(wrong_args);
    let remap = KeyChord::from_hint("Primary+K").unwrap();
    assert!(tree.commands_mut().remap(RENAME, Some(remap.clone())));
    let mut menus = MenuRegistry::new();
    menus.place(MenuPlacement::new(
        "edit",
        "main",
        0,
        MenuEntryKind::Command(RENAME),
    ));
    let project = |node, keymap: Option<&Keymap>| {
        menus.project(
            tree.commands(),
            &tree,
            &context(&tree, root, node),
            "edit",
            keymap,
            ShortcutPlatform::MacOs,
        )
    };
    let check = |menu: ProjectedMenu, label: &str, caps: &[&str]| {
        let [ProjectedMenuItem::Command(node)] = menu.items() else {
            unreachable!()
        };
        assert_eq!(node.shortcut(), Some(label));
        assert!(
            node.keycaps()
                .iter()
                .map(|cap| cap.as_str())
                .eq(caps.iter().copied())
        );
    };
    check(project(target, None), "F2", &["F2"]);
    check(project(other, Some(&map)), "F2", &["F2"]);
    check(project(target, Some(&map)), "F2", &["F2"]);
    let ctx = context(&tree, root, target);
    check(
        menus.project_with_shortcuts(
            tree.commands(),
            &tree,
            &ctx,
            "edit",
            ShortcutPlatform::Windows,
            |_| Some(&remap),
        ),
        "Ctrl+K",
        &["Ctrl", "K"],
    );
    let mut scoped = Keymap::default();
    let mut active = functions(RENAME, &[3]);
    active.when = Some(
        scoped
            .compile_when(&WhenExpr::Defined("active".into()))
            .unwrap(),
    );
    scoped.bind(active);
    check(project(target, Some(&scoped)), "⌘K", &["⌘", "K"]);
    check(project(other, Some(&scoped)), "F2", &["F2"]);
}

#[test]
fn disabled_menu_commands_keep_their_remaps_and_recheck_context() {
    use fret_core::{MenuEntryKind, MenuPlacement, MenuRegistry, ProjectedMenuItem};
    let (mut tree, root, target, _) = setup();
    let ctx = context(&tree, root, target);
    tree.commands_mut().register(
        CommandDescriptor::new(RENAME, "Rename")
            .with_shortcut_hint("F2")
            .with_availability(|_, _, _| disabled("Locked"))
            .with_checked(|_, _, _| false),
    );
    tree.keymap_mut().bind(functions(RENAME, &[2]));
    assert!(
        tree.commands_mut()
            .remap(RENAME, Some(functions(RENAME, &[4]).chord))
    );
    let mut menus = MenuRegistry::new();
    menus.place(MenuPlacement::new(
        "menu",
        "file",
        0,
        MenuEntryKind::Command(RENAME),
    ));
    let project = |tree: &UiTree| {
        menus.project(
            tree.commands(),
            tree,
            &ctx,
            "menu",
            Some(tree.keymap()),
            tree.shortcut_platform(),
        )
    };
    let before = project(&tree);
    let [ProjectedMenuItem::Command(node)] = before.items() else {
        unreachable!()
    };
    assert_eq!(node.shortcut(), Some("F4"));
    assert_eq!(node.command().shortcut(), None);
    assert_eq!(node.command().availability(), &disabled("Locked"));
    assert_eq!(node.command().checked(), Some(false));
    let supplied = KeyChord::from_hint("F6").unwrap();
    let explicit = menus.project_with_shortcuts(
        tree.commands(),
        &tree,
        &ctx,
        "menu",
        tree.shortcut_platform(),
        |_| Some(&supplied),
    );
    let [ProjectedMenuItem::Command(node)] = explicit.items() else {
        unreachable!()
    };
    assert_eq!(node.shortcut(), Some("F6"));
    assert_eq!(node.command().shortcut(), None);
    tree.commands_mut()
        .set_context_validator(|_, _| Err("Retired".into()));
    let after = project(&tree);
    let [ProjectedMenuItem::Command(node)] = after.items() else {
        unreachable!()
    };
    assert_eq!(node.shortcut(), Some("F2"));
    assert_eq!(node.command().availability(), &disabled("Retired"));
    assert_eq!(node.command().checked(), None);
}

#[test]
fn palette_and_shortcuts_use_the_same_remap_and_opening_context() {
    let (mut tree, surface, outliner, console) = setup();
    let surface_origin = tree.surface_origin(surface);
    let original = tree
        .capture_command_context(surface, SeatId::PRIMARY, None)
        .unwrap();
    let mut binding = KeyBinding::new(
        KeyChord::single(KeyStroke::logical(
            KeyCode::Function(2),
            Modifiers::default(),
        )),
        RENAME,
    );
    binding.context = Some(ContextTag("Outliner".into()));
    binding.args = Some("shortcut-name".into());
    assert!(tree.install_keymap(surface, vec![binding]));
    let label = |tree: &UiTree| {
        tree.effective_command_shortcut(RENAME, &original)
            .unwrap()
            .label(tree.shortcut_platform())
    };
    assert_eq!(label(&tree), "F2");
    assert!(tree.commands_mut().remap(
        RENAME,
        Some(KeyChord::single(KeyStroke::logical(
            KeyCode::Function(4),
            Modifiers::default(),
        )))
    ));
    assert_eq!(label(&tree), "F4");
    assert!(!function(&mut tree, surface, 2));
    assert!(function(&mut tree, surface, 4));
    assert!(
        matches!(tree.drain_actions().next(), Some(UiAction::Trigger {
        source, action: RENAME, payload: Some(payload), seat: SeatId::PRIMARY,
        surface: actual_surface, source_kind: ChangeSource::Keyboard, command_context: Some(context), ..
        }) if source == outliner && actual_surface == surface_origin && payload.as_str() == Some("shortcut-name") && *context == original)
    );

    tree.set_focus(Some(console));
    let log = tree
        .capture_command_context(surface, SeatId::PRIMARY, None)
        .unwrap();
    assert!(!tree.command_enabled(RENAME, &log, None));
    assert!(!function(&mut tree, surface, 4));
    assert!(tree.last_shortcut_availability().is_none());
    assert!(tree.pending_actions().is_empty());

    let palette = node(&mut tree, None, Rect::new(10.0, 10.0, 110.0, 120.0));
    let query = tree
        .spawn_child(
            palette,
            NodeKind::Text("".into()),
            NodeStyle::default().with(|s| s.focus_mode = fret_core::FocusMode::All),
        )
        .unwrap();
    tree.node_mut(query)
        .unwrap()
        .set_bounds(Rect::new(12.0, 12.0, 100.0, 25.0))
        .unwrap();
    tree.set_text_input(query, Some(Default::default()));
    tree.open_presentation(
        fret_core::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(palette, LayerKind::Modal).with(|layer| layer.initial_focus = Some(query)),
        )
        .with_source(fret_core::behaviors::PresentationSource::CommandContext(
            Arc::new(original.clone()),
        )),
    )
    .unwrap();
    let opening = tree
        .layer_command_context(palette, SeatId::PRIMARY)
        .unwrap()
        .clone();
    assert_eq!(tree.focused(), Some(query));
    assert!(tree.is_text_editing(query));
    assert_eq!(label(&tree), "F4");
    let args = UiValue::from("shortcut-name");
    let row = tree
        .project_overlay_command(palette, RENAME, &opening, Some(&args))
        .unwrap();
    assert_eq!(
        row.availability(),
        &tree.evaluate_overlay_command(palette, RENAME, &opening, Some(&args))
    );
    assert_eq!(row.availability(), &CommandAvailability::Enabled);
    assert_eq!(row.shortcut(), Some("F4"));
    assert_eq!(row.checked(), Some(true));
    let mut buffers = fret_core::CommandProjectionBuffers::default();
    let rows = tree.project_overlay_commands(palette, &opening);
    assert_eq!(
        tree.project_overlay_commands_into(palette, &opening, &mut buffers),
        rows
    );
    assert_eq!(
        tree.project_overlay_command(palette, RENAME, &opening, None)
            .as_ref(),
        rows.first()
    );
    assert_eq!(
        rows[0].availability(),
        &tree.evaluate_overlay_command(palette, RENAME, &opening, None)
    );
    assert_eq!(rows[0].checked(), Some(false));
    assert_eq!(rows[0].shortcut(), None);
    let matched = ActionId(82);
    tree.commands_mut()
        .register(CommandDescriptor::new(matched, "Open").with_checked(|_, _, _| true));
    tree.keymap_mut().bind(functions(matched, &[8]));
    let rows = tree.project_overlay_commands_into(palette, &opening, &mut buffers);
    assert_eq!(rows[1].shortcut(), Some("F8"));
    assert_eq!(rows[1].checked(), Some(true));
    assert_eq!(rows[1].availability(), &CommandAvailability::Enabled);
    let measured = allocation_counter::measure(|| {
        assert_eq!(
            tree.project_overlay_commands_into(palette, &opening, &mut buffers)[1].shortcut(),
            Some("F8")
        );
    });
    assert_eq!(measured.count_total, 0);
    assert_eq!(
        tree.project_command(RENAME, &opening, None)
            .unwrap()
            .availability(),
        &CommandAvailability::Disabled { reason: None }
    );
    assert!(!tree.execute_overlay_command(
        palette,
        RENAME,
        &opening,
        Some("wrong-argument".into()),
        ChangeSource::Keyboard
    ));
    assert!(tree.layers().contains(palette));
    assert_eq!(
        tree.evaluate_command(RENAME, &original, None),
        CommandAvailability::Disabled { reason: None }
    );
    assert_eq!(
        tree.evaluate_overlay_command(palette, RENAME, &opening, None),
        CommandAvailability::Enabled
    );
    assert!(tree.execute_overlay_command(palette, RENAME, &opening, None, ChangeSource::Keyboard));
    assert_eq!(tree.focused(), Some(outliner));
    assert!(!tree.layers().contains(palette));
    assert!(
        matches!(tree.drain_actions().next(), Some(UiAction::Trigger {
        source, action: RENAME, payload: Some(payload), surface: actual_surface,
        command_context: Some(context), ..
    }) if source == outliner && actual_surface == surface_origin && payload.as_str() == Some("entity-name") && *context == original)
    );
    assert!(tree.commands_mut().remap(RENAME, None));
    assert_eq!(label(&tree), "F2");
}

#[test]
fn removing_a_registered_command_revokes_its_host_bindings() {
    for register_first in [false, true] {
        let (mut tree, surface, _, _) = setup();
        tree.commands_mut().remove(RENAME);
        let register = |tree: &mut UiTree| {
            tree.commands_mut()
                .register(CommandDescriptor::new(RENAME, "Rename").with_enablement(
                    |_, _, args| args.and_then(UiValue::as_str) == Some("shortcut-name"),
                ));
        };
        if register_first {
            register(&mut tree);
        }
        let mut binding = KeyBinding::new(
            KeyChord::single(KeyStroke::logical(
                KeyCode::Function(4),
                Modifiers::default(),
            )),
            RENAME,
        );
        binding.args = Some("shortcut-name".into());
        tree.keymap_mut().bind(binding);
        if !register_first {
            register(&mut tree);
        }
        assert!(function(&mut tree, surface, 4));
        assert!(
            matches!(tree.drain_actions().next(), Some(UiAction::Trigger {
            action: RENAME, payload: Some(args), command_context: Some(_), ..
        }) if args.as_str() == Some("shortcut-name"))
        );

        assert!(tree.commands_mut().remove(RENAME).is_some());
        assert!(!function(&mut tree, surface, 4));
        assert!(tree.pending_actions().is_empty());
    }
}

#[test]
fn queued_actions_distinguish_identical_roots_in_different_trees() {
    let issue_action = || {
        let (mut tree, surface, outliner, _) = setup();
        let context = tree
            .capture_command_context(surface, SeatId::PRIMARY, Some(outliner))
            .unwrap();
        assert!(tree.execute_command(RENAME, &context, None, ChangeSource::Programmatic));
        let origin = tree.pending_actions()[0].surface();
        assert_eq!(origin, context.surface_origin());
        assert_eq!(origin, tree.surface_origin(surface));
        origin
    };
    let first = issue_action();
    let second = issue_action();
    assert_eq!(first.root, second.root);
    assert_ne!(first, second);
}

#[test]
fn right_click_context_captures_the_hit_entity_and_focus_separately() {
    let (mut tree, surface, outliner, console) = setup();
    let label = node(&mut tree, Some(outliner), Rect::new(8.0, 10.0, 80.0, 24.0));
    tree.set_event_actions(outliner, &[(EventKind::ContextMenu, ActionId(10))]);
    tree.set_focus(Some(console));
    let point = [15.0, 15.0];
    assert!(
        tree.dispatch(
            surface,
            InputEvent::PointerDown {
                id: PointerId::Mouse,
                button: PointerButton::Secondary,
                point,
            },
            Default::default()
        )
        .consumed
    );
    let Some(UiAction::Trigger {
        source,
        action: ActionId(10),
        point: Some(opening_point),
        command_context: Some(context),
        ..
    }) = tree.drain_actions().next()
    else {
        panic!("expected a context menu request")
    };
    assert_eq!(source, outliner);
    assert_eq!(opening_point, point);
    assert_eq!(context.focus(), Some(console));
    assert_eq!(context.target(), label);
    assert_eq!(context.entity(), Some(&UiValue::I64(73)));
    assert_eq!(context.tags(), &[ContextTag("Outliner".into())]);
    let menu = node(&mut tree, None, Rect::new(15.0, 15.0, 50.0, 70.0));
    tree.open_presentation(
        fret_core::behaviors::OpenPresentation::surface(surface, Layer::new(menu, LayerKind::Menu))
            .with_source(fret_core::behaviors::PresentationSource::CommandContext(
                Arc::clone(&context),
            )),
    )
    .unwrap();
    let opening = tree
        .layer_command_context(menu, SeatId::PRIMARY)
        .unwrap()
        .clone();
    assert!(tree.execute_overlay_command(menu, RENAME, &opening, None, ChangeSource::Mouse));
    assert_eq!(tree.focused(), Some(console));
    assert!(
        matches!(tree.drain_actions().next(), Some(UiAction::Trigger {
        source, action: RENAME, source_kind: ChangeSource::Mouse, command_context: Some(actual), ..
    }) if source == label && actual == context)
    );

    tree.open_presentation(
        fret_core::behaviors::OpenPresentation::surface(surface, Layer::new(menu, LayerKind::Menu))
            .with_source(fret_core::behaviors::PresentationSource::CommandContext(
                Arc::clone(&context),
            )),
    )
    .unwrap();
    let opening = tree
        .layer_command_context(menu, SeatId::PRIMARY)
        .unwrap()
        .clone();
    tree.retire_occupant(outliner).unwrap();
    assert!(!tree.command_enabled(RENAME, &context, None));
    assert!(!tree.execute_overlay_command(menu, RENAME, &opening, None, ChangeSource::Mouse));
    assert!(!tree.layers().contains(menu));
    assert!(tree.pending_actions().is_empty());
}

#[test]
fn a_remaining_modal_rejects_execution_without_closing_the_top_overlay() {
    let (mut tree, surface, outliner, _) = setup();
    let opening = tree
        .capture_command_context(surface, SeatId::PRIMARY, Some(outliner))
        .unwrap();
    let modal = node(&mut tree, None, Rect::new(10.0, 10.0, 110.0, 120.0));
    let menu = node(&mut tree, None, Rect::new(10.0, 10.0, 80.0, 60.0));
    let item = node(&mut tree, Some(menu), Rect::new(12.0, 12.0, 70.0, 20.0));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(modal, LayerKind::Modal),
    ))
    .unwrap();
    tree.open_presentation(
        fret_core::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(menu, LayerKind::Menu).with(|layer| layer.initial_focus = Some(item)),
        )
        .with_source(fret_core::behaviors::PresentationSource::CommandContext(
            Arc::new(opening),
        )),
    )
    .unwrap();
    let opening = tree
        .layer_command_context(menu, SeatId::PRIMARY)
        .unwrap()
        .clone();
    assert_eq!(tree.focused(), Some(item));

    assert!(!tree.execute_overlay_command(menu, RENAME, &opening, None, ChangeSource::Mouse));
    assert!(tree.layers().contains(menu));
    assert!(tree.layers().contains(modal));
    assert_eq!(tree.focused(), Some(item));
    assert!(tree.pending_actions().is_empty());
}

#[test]
fn authored_context_menu_preserves_its_opening_snapshot_until_delivery() {
    let (mut tree, surface, outliner, console) = setup();
    let owner = std::sync::Arc::new(());
    tree.set_authored_event_handlers(
        outliner,
        &[(EventKind::ContextMenu, 8)],
        std::sync::Arc::downgrade(&owner),
    );
    assert!(tree.trigger_context_menu(outliner, ChangeSource::Mouse, Some([10.0, 10.0])));
    tree.set_focus(Some(console));
    let [(offset, event)] = tree.take_authored_events().try_into().unwrap();
    assert_eq!(offset, 0);
    assert_eq!(event.handler, 8);
    let context = event.command_context.unwrap();
    assert_eq!(context.focus(), Some(outliner));
    assert_eq!(context.surface(), surface);
    assert_eq!(context.target(), outliner);
    assert_eq!(context.entity(), Some(&UiValue::I64(73)));
}

#[test]
fn runtime_primary_labels_match_the_effective_event_and_conflicts() {
    let (mut tree, surface, _, _) = setup();
    let original = tree
        .capture_command_context(surface, SeatId::PRIMARY, None)
        .unwrap();
    let key = KeyCode::Character("k".into());
    let chord = KeyChord::single(ShortcutStroke {
        stroke: KeyStroke::logical(key.clone(), Modifiers::default()),
        primary: true,
    });
    let other = ActionId(11);
    tree.commands_mut()
        .register(CommandDescriptor::new(other, "Other"));
    let binding = KeyBinding::new(chord.clone(), RENAME);
    assert!(tree.install_keymap(surface, vec![binding.clone()]));
    let send = |tree: &mut UiTree, platform: ShortcutPlatform| {
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(key.clone(), platform.primary_modifiers()),
                repeat: false,
            },
            Default::default(),
        )
    };
    for (platform, wrong, label) in [
        (ShortcutPlatform::MacOs, ShortcutPlatform::Control, "⌘K"),
        (ShortcutPlatform::Control, ShortcutPlatform::MacOs, "Ctrl+K"),
    ] {
        tree.set_shortcut_platform(platform);
        assert_eq!(
            tree.effective_command_shortcut(RENAME, &original)
                .unwrap()
                .label(platform),
            label
        );
        assert!(!send(&mut tree, wrong).consumed);
        assert!(send(&mut tree, platform).consumed);
        assert!(matches!(
            tree.drain_actions().next(),
            Some(UiAction::Trigger { action: RENAME, .. })
        ));
    }
    let mut higher = KeyBinding::new(chord, other);
    higher.layer = 1;
    assert!(tree.install_keymap(surface, vec![binding, higher]));
    assert!(tree.effective_command_shortcut(RENAME, &original).is_none());
    assert!(send(&mut tree, ShortcutPlatform::Control).consumed);
    assert!(
        matches!(tree.drain_actions().next(), Some(UiAction::Trigger { action, .. }) if action == other)
    );
}

fn slot(tree: &mut UiTree, node: NodeId, key: &str, value: impl Into<UiValue>) {
    tree.set_command_context_slot(node, key, Some(ContextSlotValue::Value(value.into())));
}

fn context(tree: &UiTree, surface: NodeId, target: NodeId) -> CommandContext {
    tree.capture_command_context(surface, SeatId::PRIMARY, Some(target))
        .unwrap()
}

#[test]
fn recycled_focus_invalidates_a_snapshot_with_an_unaffected_target() {
    let (mut tree, surface, focus, target) = setup();
    let action = ActionId(2);
    tree.commands_mut()
        .register(CommandDescriptor::new(action, "Continue"));
    let captured = context(&tree, surface, target);
    assert_eq!(captured.focus(), Some(focus));
    assert!(captured.is_valid_in(&tree));

    tree.reset_interactive_subtrees([focus]);
    tree.retire_occupant(focus).unwrap();
    assert!(tree.set_focus_in(surface, focus));
    assert_eq!(tree.focused(), captured.focus());
    assert!(!captured.is_valid_in(&tree));
    assert_eq!(
        tree.evaluate_command(action, &captured, None),
        CommandAvailability::Disabled { reason: None }
    );
    assert!(!tree.execute_command(action, &captured, None, ChangeSource::Keyboard));
    assert!(tree.drain_actions().next().is_none());
    assert_eq!(tree.focused(), Some(focus));

    let current = context(&tree, surface, target);
    assert!(tree.execute_command(action, &current, None, ChangeSource::Keyboard));
    assert_eq!(emitted_command(&mut tree, action).target(), target);
}

fn disabled(reason: &str) -> CommandAvailability {
    CommandAvailability::Disabled {
        reason: Some(reason.into()),
    }
}

fn move_pointer(tree: &mut UiTree, surface: NodeId, point: [f32; 2]) {
    let _ = tree.dispatch(
        surface,
        InputEvent::PointerMove {
            id: PointerId::Mouse,
            delta: [16.0; 2],
            point,
        },
        Default::default(),
    );
}

fn functions(action: ActionId, codes: &[u8]) -> KeyBinding {
    KeyBinding::new(
        KeyChord::new(
            codes.iter().map(|&code| {
                KeyStroke::logical(KeyCode::Function(code), Modifiers::default()).into()
            }),
        )
        .unwrap(),
        action,
    )
}

fn emitted_command(tree: &mut UiTree, expected: ActionId) -> Arc<CommandContext> {
    let [
        UiAction::Trigger {
            action,
            command_context: Some(context),
            ..
        },
    ]: [UiAction; 1] = tree.drain_actions().collect::<Vec<_>>().try_into().unwrap()
    else {
        panic!("expected one command trigger");
    };
    assert_eq!(action, expected);
    context
}

#[test]
fn keys_resolve_independently_and_masks_are_distinct_from_missing_and_wrong_types() {
    let (mut tree, surface, pane, _) = setup();
    let field = node(&mut tree, Some(pane), Rect::new(10.0, 15.0, 30.0, 20.0));
    slot(&mut tree, surface, "document", "doc-a");
    slot(&mut tree, surface, "target", 0);
    slot(&mut tree, pane, "pane", "inspector");
    slot(&mut tree, pane, "target", 23);
    slot(&mut tree, field, "field", "color");
    tree.push_context_fallback(ContextFallback::new([("document", "doc-b".into())]));

    let resolved = context(&tree, surface, field);
    assert_eq!(
        resolved.slot_typed("document", UiValue::as_str),
        ContextLookup::Found("doc-a")
    );
    assert_eq!(
        resolved.slot_typed("target", UiValue::as_i64),
        ContextLookup::Found(23)
    );
    assert_eq!(
        resolved.slot_typed("pane", UiValue::as_str),
        ContextLookup::Found("inspector")
    );
    assert_eq!(
        resolved.slot_typed("field", UiValue::as_str),
        ContextLookup::Found("color")
    );
    assert_eq!(
        resolved.slot_typed("target", UiValue::as_str),
        ContextLookup::TypeMismatch
    );
    assert_eq!(resolved.slot("workspace"), ContextLookup::Missing);
    assert_eq!(resolved.entity(), Some(&UiValue::I64(73)));

    tree.mask_command_context_slot(pane, "document");
    assert!(!resolved.is_valid_in(&tree));
    let masked = context(&tree, surface, field);
    assert_eq!(
        masked.slot_typed("document", UiValue::as_str),
        ContextLookup::Masked
    );
    assert_eq!(
        masked.slot_typed("field", UiValue::as_str),
        ContextLookup::Found("color")
    );
    tree.clear_command_context_slots(pane);
    let cleared = context(&tree, surface, field);
    assert_eq!(
        cleared.slot_typed("document", UiValue::as_str),
        ContextLookup::Found("doc-a")
    );
    assert_eq!(
        cleared.slot_typed("target", UiValue::as_i64),
        ContextLookup::Found(0)
    );
    assert!(cleared.entity().is_none());
}

#[test]
fn utility_fallbacks_are_ordered_leased_and_do_not_mix_document_domains() {
    let mut document = UiTree::new();
    let doc_root = node(&mut document, None, Rect::new(0.0, 0.0, 100.0, 100.0));
    let origin = document.surface_origin(doc_root);
    let lease = Arc::new(());
    let (mut tree, surface, inspector, _) = setup();
    tree.set_command_entity(inspector, None);
    let action = ActionId(40);
    tree.commands_mut()
        .register(CommandDescriptor::new(action, "Inspect"));
    let fallback = |name: &'static str| ContextFallback::new([("document", name.into())]);
    tree.push_context_fallback(fallback("unleased").with_origin(origin));
    let first = tree.push_context_fallback(
        fallback("doc-a")
            .with_domain(ContextDomain("A".into()))
            .with_origin(origin)
            .with_owner(Arc::downgrade(&lease)),
    );
    let second = tree.push_context_fallback(fallback("doc-b"));
    tree.push_context_fallback(ContextFallback::new([("workspace", "workspace".into())]).shared());
    let active = context(&tree, surface, inspector);
    assert_eq!(
        active.slot_typed("document", UiValue::as_str),
        ContextLookup::Found("doc-a")
    );
    assert_eq!(
        active.slot_typed("workspace", UiValue::as_str),
        ContextLookup::Found("workspace")
    );
    assert_eq!(
        active.slot_origin("document"),
        Some(ContextOrigin::Fallback {
            layer: first,
            surface: Some(origin)
        })
    );
    assert!(active.is_valid_in(&tree));

    assert!(tree.set_context_fallback(
        second,
        fallback("doc-b").with_domain(ContextDomain("B".into()))
    ));
    assert!(!active.is_valid_in(&tree));
    tree.set_command_context_domain(inspector, Some(ContextDomain("A".into())));
    slot(&mut tree, inspector, "target", "object-in-doc-a");
    let pinned = context(&tree, surface, inspector);
    assert!(pinned.is_valid_in(&tree));
    drop(lease);
    assert!(!pinned.is_valid_in(&tree));
    let foreign = context(&tree, surface, inspector);
    assert_eq!(
        tree.evaluate_command(action, &foreign, None),
        disabled("command.context-domain-mismatch")
    );
    assert!(!tree.execute_command(action, &foreign, None, ChangeSource::Programmatic));
    assert!(tree.pending_actions().is_empty());

    tree.mask_command_context_slot(inspector, "document");
    let masked = context(&tree, surface, inspector);
    assert_eq!(masked.slot("document"), ContextLookup::Masked);
    assert!(masked.is_valid_in(&tree));
    assert!(tree.remove_context_fallback(second));
    assert!(!masked.is_valid_in(&tree));
}

#[test]
fn pinned_target_does_not_inherit_an_untagged_document_after_its_lease_ends() {
    let (mut tree, surface, inspector, _) = setup();
    let domain = ContextDomain("A".into());
    tree.set_command_context_domain(inspector, Some(domain.clone()));
    slot(&mut tree, inspector, "target", "object-in-doc-a");
    let lease = Arc::new(());
    tree.push_context_fallback(
        ContextFallback::new([("document", "doc-a".into())])
            .with_domain(domain)
            .with_owner(Arc::downgrade(&lease)),
    );
    tree.push_context_fallback(ContextFallback::new([("document", "doc-b".into())]));
    assert!(context(&tree, surface, inspector).is_valid_in(&tree));

    drop(lease);
    let captured = context(&tree, surface, inspector);
    assert_eq!(
        captured.slot("document"),
        ContextLookup::Found(&"doc-b".into())
    );
    assert_eq!(
        tree.evaluate_command(RENAME, &captured, None),
        disabled("command.context-domain-mismatch")
    );
    assert!(!tree.execute_command(RENAME, &captured, None, ChangeSource::Programmatic));
    assert!(tree.pending_actions().is_empty());
}

#[test]
fn popup_slots_use_the_opening_snapshot_and_retire_with_either_route() {
    let (mut tree, surface, outliner, console) = setup();
    slot(&mut tree, outliner, "document", "doc-a");
    slot(&mut tree, console, "document", "doc-b");
    let row = node(&mut tree, Some(outliner), Rect::new(5.0, 5.0, 100.0, 20.0));
    slot(&mut tree, row, "target", 71);
    let popup = node(&mut tree, Some(console), Rect::new(30.0, 30.0, 80.0, 60.0));
    let item = node(&mut tree, Some(popup), Rect::new(30.0, 30.0, 60.0, 25.0));
    slot(&mut tree, item, "field", "opacity");
    tree.set_focus(Some(console));
    let layer = Layer::new(popup, LayerKind::Popover).with(|layer| {
        layer.anchor = Some(row);
        layer.initial_focus = Some(item);
    });
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface, layer,
    ))
    .unwrap();
    assert_eq!(tree.focused(), Some(item));
    let current = context(&tree, surface, item);
    assert_eq!(current.opener().unwrap().target(), row);
    assert_eq!(current.opener().unwrap().focus(), Some(console));
    assert_eq!(
        current.slot_typed("document", UiValue::as_str),
        ContextLookup::Found("doc-a")
    );
    assert_eq!(
        current.slot_typed("target", UiValue::as_i64),
        ContextLookup::Found(71)
    );
    assert_eq!(
        current.slot_typed("field", UiValue::as_str),
        ContextLookup::Found("opacity")
    );
    assert!(current.is_valid_in(&tree));
    let valid = ActionId(91);
    let foreign = ActionId(92);
    for action in [valid, foreign] {
        tree.commands_mut()
            .register(CommandDescriptor::new(action, "Inspect"));
    }
    assert!(tree.install_keymap(outliner, vec![functions(valid, &[9])]));
    let mut wrong_route = functions(foreign, &[9]);
    wrong_route.layer = 100;
    assert!(tree.install_keymap(console, vec![wrong_route]));
    assert!(function(&mut tree, surface, 9));
    assert_eq!(emitted_command(&mut tree, valid).target(), item);
    assert!(tree.close_layer(popup));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface, layer,
    ))
    .unwrap();
    assert!(!current.is_valid_in(&tree));
    let current = context(&tree, surface, item);
    tree.retire_occupant(row).unwrap();
    assert!(!tree.layers().contains(popup));
    assert!(!current.is_valid_in(&tree));
}

#[test]
fn a_hover_chord_rechecks_availability_without_switching_to_focus() {
    let (mut tree, surface, hovered, focused) = setup();
    tree.set_focus(Some(focused));
    let live = Arc::new(AtomicBool::new(true));
    let available = Arc::clone(&live);
    let action = ActionId(95);
    tree.commands_mut()
        .register(CommandDescriptor::new(action, "Edit").with_availability(
            move |_, context, _| {
                if context.target() == hovered && !available.load(Ordering::Relaxed) {
                    disabled("document.read-only")
                } else {
                    CommandAvailability::Enabled
                }
            },
        ));
    let mut first = functions(action, &[5]);
    first.route = KeyRoutePolicy::HoverThenFocus;
    let mut longer = functions(action, &[5, 6]);
    longer.route = KeyRoutePolicy::HoverThenFocus;
    assert!(tree.install_keymap(surface, vec![first, longer, functions(action, &[6])]));
    move_pointer(&mut tree, surface, [12.0, 12.0]);
    assert!(!tree.advance_keymap_clock(Duration::ZERO));
    for timeout in [false, true] {
        live.store(true, Ordering::Relaxed);
        assert!(function(&mut tree, surface, 5));
        live.store(false, Ordering::Relaxed);
        if timeout {
            assert!(tree.advance_keymap_clock(Duration::from_secs(1)));
        } else {
            assert!(function(&mut tree, surface, 6));
        }
        assert_eq!(
            tree.last_shortcut_availability(),
            Some(&disabled("document.read-only"))
        );
        assert!(tree.pending_actions().is_empty());
        assert_eq!(tree.focused(), Some(focused));
    }
}

#[test]
fn hover_chord_timeout_preserves_a_payload_rejection() {
    let (mut tree, surface, hovered, focused) = setup();
    tree.set_focus(Some(focused));
    tree.set_action_string_limit(hovered, Some(3));
    let short = ActionId(42);
    let long = ActionId(43);
    for action in [short, long] {
        tree.commands_mut()
            .register(CommandDescriptor::new(action, "Edit"));
    }
    let mut fallback = functions(short, &[5]);
    fallback.route = KeyRoutePolicy::HoverThenFocus;
    fallback.args = Some("too long".into());
    let mut continuation = functions(long, &[5, 6]);
    continuation.route = KeyRoutePolicy::HoverThenFocus;
    assert!(tree.install_keymap(surface, vec![fallback, continuation]));
    assert!(!tree.advance_keymap_clock(Duration::ZERO));
    move_pointer(&mut tree, surface, [12.0, 12.0]);

    assert!(function(&mut tree, surface, 5));
    assert_eq!(
        tree.pending_key_chord().unwrap().fallback_action,
        Some(short)
    );
    tree.set_action_string_limit(hovered, None);
    assert!(tree.advance_keymap_clock(Duration::from_secs(1)));
    assert_eq!(
        tree.last_shortcut_availability(),
        Some(&CommandAvailability::Disabled { reason: None })
    );
    assert!(tree.pending_actions().is_empty());
    assert!(tree.pending_key_chord().is_none());
    assert_eq!(tree.focused(), Some(focused));
}

#[test]
fn a_gamepad_stroke_cancels_the_hover_chord_and_routes_to_focus() {
    let (mut tree, surface, _, focused) = setup();
    tree.set_focus(Some(focused));
    let continuation = ActionId(42);
    let focus_action = ActionId(43);
    for action in [continuation, focus_action] {
        tree.commands_mut()
            .register(CommandDescriptor::new(action, "Edit"));
    }
    let gamepad = KeyStroke::logical(KeyCode::GamepadWest, Modifiers::default());
    let mut hover_binding = KeyBinding::new(
        KeyChord::new([
            KeyStroke::logical(KeyCode::Function(5), Modifiers::default()).into(),
            gamepad.clone().into(),
        ])
        .unwrap(),
        continuation,
    );
    hover_binding.route = KeyRoutePolicy::HoverThenFocus;
    let focus_binding = KeyBinding::new(KeyChord::single(gamepad), focus_action);
    assert!(tree.install_keymap(surface, vec![hover_binding, focus_binding]));
    move_pointer(&mut tree, surface, [12.0, 12.0]);

    assert!(function(&mut tree, surface, 5));
    assert!(tree.pending_key_chord().is_some());
    assert!(key(&mut tree, surface, KeyCode::GamepadWest));
    let captured = emitted_command(&mut tree, focus_action);
    assert_eq!(
        (captured.route(), captured.target()),
        (CommandRoute::Focus, focused)
    );
    assert!(tree.pending_key_chord().is_none());
    assert_eq!(tree.focused(), Some(focused));
}

#[test]
fn disabled_focus_binding_claims_enter_before_default_activation() {
    let (mut tree, surface, button, _) = setup();
    let click = ActionId(45);
    let blocked = ActionId(46);
    let lower = ActionId(47);
    let chord = KeyChord::single(KeyStroke::logical(KeyCode::Enter, Modifiers::default()));
    tree.set_event_actions(button, &[(EventKind::Click, click)]);
    tree.commands_mut().register(
        CommandDescriptor::new(blocked, "Blocked")
            .with_availability(|_, _, _| disabled("document.read-only")),
    );
    tree.commands_mut()
        .register(CommandDescriptor::new(lower, "Lower priority"));
    let mut binding = KeyBinding::new(chord.clone(), blocked);
    binding.layer = 1;
    assert!(tree.install_keymap(surface, vec![binding.clone()]));
    assert!(key(&mut tree, surface, KeyCode::Enter));
    assert_eq!(
        tree.last_shortcut_availability(),
        Some(&disabled("document.read-only"))
    );
    assert!(tree.pending_actions().is_empty());

    assert!(tree.install_keymap(surface, vec![binding, KeyBinding::new(chord, lower)]));
    assert!(
        tree.effective_command_shortcut(lower, &context(&tree, surface, button))
            .is_none()
    );
    let projected = |tree: &UiTree| {
        let ctx = context(tree, surface, button);
        let rows = tree.project_commands(&ctx);
        let row = rows.iter().find(|row| row.action() == lower).unwrap();
        assert_eq!(Some(row), tree.project_command(lower, &ctx, None).as_ref());
        row.shortcut().is_some()
    };
    assert!(!projected(&tree));
    assert!(key(&mut tree, surface, KeyCode::Enter));
    assert_eq!(
        tree.last_shortcut_availability(),
        Some(&disabled("document.read-only"))
    );
    assert!(tree.pending_actions().is_empty());

    tree.commands_mut().register(
        CommandDescriptor::new(blocked, "Hidden")
            .with_availability(|_, _, _| CommandAvailability::Hidden),
    );
    assert!(projected(&tree));
    assert!(key(&mut tree, surface, KeyCode::Enter));
    assert_eq!(emitted_command(&mut tree, lower).target(), button);
}

#[test]
fn hover_first_keeps_the_disabled_outcome_and_only_falls_back_without_a_match() {
    let (mut tree, surface, hovered, focused) = setup();
    tree.set_focus(Some(focused));
    slot(&mut tree, hovered, "document", "doc-a");
    slot(&mut tree, focused, "document", "doc-b");
    let action = ActionId(41);
    let command =
        CommandDescriptor::new(action, "Edit document").with_availability(|_, context, _| {
            if context.slot_typed("document", UiValue::as_str) == ContextLookup::Found("doc-a") {
                disabled("document.read-only")
            } else {
                CommandAvailability::Enabled
            }
        });
    tree.commands_mut().register(command);
    let mut hover = functions(action, &[5]);
    hover.context = Some(ContextTag("Outliner".into()));
    hover.route = KeyRoutePolicy::HoverThenFocus;
    let mut focus = functions(action, &[5]);
    focus.context = Some(ContextTag("LogConsole".into()));
    assert!(tree.install_keymap(surface, vec![hover.clone(), focus.clone()]));
    move_pointer(&mut tree, surface, [16.0, 16.0]);
    assert!(tree.pseudo_state(hovered).contains(PseudoState::HOVERED));
    let focus_ctx = context(&tree, surface, focused);
    assert_shortcut(&tree, &focus_ctx, action, None);
    let menu_result = tree.evaluate_command(action, &context(&tree, surface, hovered), None);
    assert!(function(&mut tree, surface, 5));
    assert!(!tree.pseudo_state(hovered).contains(PseudoState::HOVERED));
    assert_eq!(tree.last_shortcut_availability(), Some(&menu_result));
    assert_eq!(menu_result, disabled("document.read-only"));
    assert!(tree.pending_actions().is_empty());
    assert_eq!(tree.focused(), Some(focused));

    tree.commands_mut()
        .register(CommandDescriptor::new(action, "Edit document"));
    assert!(function(&mut tree, surface, 5));
    let picked = emitted_command(&mut tree, action);
    assert_shortcut(&tree, &focus_ctx, action, None);
    assert_shortcut(&tree, &picked, action, Some("F5"));
    assert_eq!(
        (picked.target(), picked.route()),
        (hovered, CommandRoute::Hover)
    );
    assert_eq!(tree.focused(), Some(focused));

    tree.node_mut(hovered)
        .unwrap()
        .set_bounds(Rect::new(0.0, 40.0, 160.0, 35.0))
        .unwrap();
    assert!(function(&mut tree, surface, 5));
    let picked = emitted_command(&mut tree, action);
    assert_eq!(
        (picked.target(), picked.route()),
        (focused, CommandRoute::Focus)
    );

    move_pointer(&mut tree, surface, [16.0, 50.0]);
    tree.commands_mut().register(
        CommandDescriptor::new(action, "Edit document").with_availability(|_, context, _| {
            if context.route() == CommandRoute::Hover {
                CommandAvailability::Hidden
            } else {
                CommandAvailability::Enabled
            }
        }),
    );
    assert_shortcut(&tree, &focus_ctx, action, Some("F5"));
    assert!(function(&mut tree, surface, 5));
    assert_eq!(emitted_command(&mut tree, action).target(), focused);

    let mut gamepad = KeyBinding::new(
        KeyChord::single(KeyStroke::logical(
            KeyCode::GamepadWest,
            Modifiers::default(),
        )),
        action,
    );
    gamepad.route = KeyRoutePolicy::HoverThenFocus;
    tree.commands_mut()
        .register(CommandDescriptor::new(action, "Edit document"));
    assert!(tree.install_keymap(surface, vec![hover, focus, gamepad]));
    let _ = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::GamepadWest, Modifiers::default()),
            repeat: false,
        },
        Default::default(),
    );
    assert_eq!(emitted_command(&mut tree, action).target(), focused);
    let _ = tree.dispatch(
        surface,
        InputEvent::PointerLeave {
            id: PointerId::Mouse,
        },
        Default::default(),
    );
    assert!(function(&mut tree, surface, 5));
    assert_eq!(emitted_command(&mut tree, action).target(), focused);
}

#[test]
fn hover_chords_keep_first_stroke_scope_through_repeats_completion_and_timeout() {
    let (mut tree, surface, first, second) = setup();
    tree.set_focus(Some(second));
    let short = ActionId(42);
    let long = ActionId(43);
    let fallback = tree.push_context_fallback(ContextFallback::new([("document", "doc".into())]));
    for action in [short, long] {
        tree.commands_mut()
            .register(CommandDescriptor::new(action, "Edit"));
    }
    let bindings = [functions(short, &[5]), functions(long, &[5, 6])].map(|mut binding| {
        binding.route = KeyRoutePolicy::HoverThenFocus;
        binding
    });
    assert!(tree.install_keymap(surface, Vec::from(bindings)));
    assert!(!tree.advance_keymap_clock(Duration::ZERO));

    move_pointer(&mut tree, surface, [12.0, 12.0]);
    assert!(function(&mut tree, surface, 5));
    move_pointer(&mut tree, surface, [12.0, 90.0]);
    assert!(
        tree.dispatch(
            surface,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Function(5), Modifiers::default()),
                repeat: true,
            },
            Default::default()
        )
        .consumed
    );
    assert_eq!(tree.pending_key_chord().unwrap().strokes.len(), 1);
    assert!(tree.pending_actions().is_empty());
    assert!(function(&mut tree, surface, 6));
    assert_eq!(emitted_command(&mut tree, long).target(), first);
    assert_eq!(tree.focused(), Some(second));

    assert!(function(&mut tree, surface, 5));
    move_pointer(&mut tree, surface, [12.0, 12.0]);
    tree.set_focus(Some(first));
    assert_eq!(
        tree.surface_wake_demand(surface, 0).demand(),
        WakeDemand::OneShotDeadline { deadline_ns: 0 }
    );
    assert!(tree.admit_anim_frame_requests(surface));
    let deadline_ns = 1_000_000_000;
    assert_eq!(
        tree.surface_wake_demand(surface, 0).demand(),
        WakeDemand::OneShotDeadline { deadline_ns }
    );
    assert!(!tree.advance_keymap_clock(Duration::from_nanos(deadline_ns - 1)));
    assert!(tree.pending_actions().is_empty());
    assert!(tree.advance_keymap_clock(Duration::from_nanos(deadline_ns)));
    assert_eq!(emitted_command(&mut tree, short).target(), second);
    assert!(tree.admit_anim_frame_requests(surface));
    assert_eq!(
        tree.surface_wake_demand(surface, deadline_ns).demand(),
        WakeDemand::Parked
    );
    assert_eq!(tree.focused(), Some(first));

    assert!(function(&mut tree, surface, 5));
    tree.retire_occupant(first).unwrap();
    assert!(tree.pending_key_chord().is_none());
    let _ = function(&mut tree, surface, 6);
    assert!(tree.pending_actions().is_empty());

    assert!(function(&mut tree, surface, 5));
    assert!(tree.remove_context_fallback(fallback));
    assert!(tree.pending_key_chord().is_none());
    let _ = tree.advance_keymap_clock(Duration::from_secs(2));
    assert!(tree.pending_actions().is_empty());
}

#[test]
fn hover_routes_respect_capture_editing_and_window_focus() {
    let (mut tree, surface, hovered, _) = setup();
    let action = ActionId(44);
    tree.commands_mut()
        .register(CommandDescriptor::new(action, "Edit"));
    let binding = functions(action, &[5]);
    let bindings = |allow_in_text_input| {
        vec![KeyBinding {
            allow_in_text_input,
            route: KeyRoutePolicy::HoverThenFocus,
            ..binding.clone()
        }]
    };
    let editor = tree
        .spawn_child(
            surface,
            NodeKind::Text("edit".into()),
            NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All),
        )
        .unwrap();
    tree.set_focus(Some(editor));
    tree.set_text_editing(editor, true);
    move_pointer(&mut tree, surface, [12.0, 12.0]);
    let ctx = context(&tree, surface, editor);
    assert!(tree.install_keymap(surface, bindings(false)));
    assert_shortcut(&tree, &ctx, action, None);
    let _ = function(&mut tree, surface, 5);
    assert!(tree.pending_actions().is_empty());
    assert!(tree.install_keymap(surface, bindings(true)));
    assert_shortcut(&tree, &ctx, action, None);
    assert!(function(&mut tree, surface, 5));
    assert_eq!(emitted_command(&mut tree, action).target(), hovered);

    assert!(
        tree.capture_pointer(CaptureRequest::pointer(PointerCapture {
            id: PointerId::Mouse,
            button: PointerButton::Primary,
            target: hovered,
            pointer_lock: false,
            cancel_on_escape: true,
        }))
    );
    let _ = function(&mut tree, surface, 5);
    assert!(tree.pending_actions().is_empty());
    assert!(tree.pointer_capture(PointerId::Mouse).is_some());
    assert!(tree.install_keymap(
        surface,
        vec![KeyBinding {
            allow_in_text_input: true,
            ..binding
        }]
    ));
    assert_shortcut(&tree, &ctx, action, None);
    let _ = tree.dispatch(surface, InputEvent::WindowFocus(false), Default::default());
    move_pointer(&mut tree, surface, [12.0, 12.0]);
    assert!(!function(&mut tree, surface, 5));
    assert!(tree.pending_actions().is_empty());
    assert_shortcut(&tree, &ctx, action, None);
}

#[test]
fn preflight_rejects_dead_or_ineligible_scopes_without_mutating_overlay_or_focus() {
    for failure in [
        "recycle",
        "reset",
        "eligibility",
        "fallback",
        "origin",
        "host",
        "remove",
        "suspend",
    ] {
        let (mut tree, surface, target, _) = setup();
        let origin = node(&mut tree, None, Rect::new(0.0, 0.0, 20.0, 20.0));
        let fallback = tree.push_context_fallback(
            ContextFallback::new([("document", "doc-a".into())])
                .with_origin(tree.surface_origin(origin)),
        );
        let host_target_live = Arc::new(AtomicBool::new(true));
        let host = Arc::clone(&host_target_live);
        tree.commands_mut().set_context_validator(move |_, _| {
            host.load(Ordering::Relaxed)
                .then_some(())
                .ok_or_else(|| "document.closed".into())
        });
        let menu = node(&mut tree, None, Rect::new(10.0, 10.0, 100.0, 100.0));
        let item = node(&mut tree, Some(menu), Rect::new(10.0, 10.0, 70.0, 25.0));
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(menu, LayerKind::Menu).with(|layer| layer.initial_focus = Some(item)),
        ))
        .unwrap();
        let captured = tree
            .layer_command_context(menu, SeatId::PRIMARY)
            .unwrap()
            .clone();
        match failure {
            "recycle" => {
                tree.retire_occupant(target).unwrap();
            }
            "reset" => tree.reset_interactive_subtrees([target]),
            "eligibility" => {
                tree.set_pseudo_state(target, PseudoState::DISABLED, true);
                tree.set_pseudo_state(target, PseudoState::DISABLED, false);
            }
            "fallback" => assert!(tree.remove_context_fallback(fallback)),
            "origin" => assert!(tree.remove_subtree(origin)),
            "host" => host_target_live.store(false, Ordering::Relaxed),
            "remove" => assert!(tree.remove_subtree(target)),
            "suspend" => tree.suspend_input(origin),
            _ => unreachable!(),
        }
        assert!(!captured.is_valid_in(&tree), "{failure}");
        assert!(
            !tree.execute_overlay_command(menu, RENAME, &captured, None, ChangeSource::Mouse),
            "{failure}"
        );
        assert!(tree.layers().contains(menu), "{failure}");
        assert_eq!(tree.focused(), Some(item), "{failure}");
        assert!(tree.pending_actions().is_empty(), "{failure}");
    }
}

#[test]
fn preflight_checks_the_distinct_focus_restore_target_before_closing() {
    let (mut tree, surface, target, focus) = setup();
    let forwarded = node(&mut tree, Some(focus), Rect::new(10.0, 84.0, 70.0, 25.0));
    assert!(tree.set_focus_in(surface, focus));
    let captured = Arc::new(context(&tree, surface, target));
    let menu = node(&mut tree, None, Rect::new(10.0, 10.0, 100.0, 100.0));
    let item = node(&mut tree, Some(menu), Rect::new(10.0, 10.0, 70.0, 25.0));
    tree.open_presentation(
        fret_core::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(menu, LayerKind::Menu).with(|layer| layer.initial_focus = Some(item)),
        )
        .with_source(fret_core::behaviors::PresentationSource::CommandContext(
            Arc::clone(&captured),
        )),
    )
    .unwrap();
    let captured = tree
        .layer_command_context(menu, SeatId::PRIMARY)
        .unwrap()
        .clone();
    assert_eq!(tree.focused(), Some(item));
    tree.set_pseudo_state(focus, PseudoState::DISABLED, true);
    let reject = |tree: &mut UiTree| {
        assert_eq!(
            tree.evaluate_overlay_command(menu, RENAME, &captured, None),
            CommandAvailability::Disabled { reason: None }
        );
        assert!(!tree.execute_overlay_command(menu, RENAME, &captured, None, ChangeSource::Mouse));
        assert!(tree.layers().contains(menu));
        assert_eq!(tree.focused(), Some(item));
        assert!(tree.pending_actions().is_empty());
    };
    reject(&mut tree);

    tree.set_pseudo_state(focus, PseudoState::DISABLED, false);
    assert!(
        tree.node_mut(focus)
            .unwrap()
            .apply_property("focus-mode", &"none".into())
    );
    tree.set_forward_focus(focus, Some(NavTarget::Node(forwarded)));
    tree.set_pseudo_state(forwarded, PseudoState::DISABLED, true);
    reject(&mut tree);
    tree.set_pseudo_state(forwarded, PseudoState::DISABLED, false);
    assert!(tree.execute_overlay_command(menu, RENAME, &captured, None, ChangeSource::Mouse));
    assert_eq!(tree.focused(), Some(forwarded));
    assert_eq!(emitted_command(&mut tree, RENAME).target(), target);
}

#[test]
fn a_late_selection_cannot_close_a_new_opening_of_the_same_menu() {
    let (mut tree, surface, first, second) = setup();
    let action = ActionId(48);
    tree.commands_mut()
        .register(CommandDescriptor::new(action, "Edit"));
    let menu = node(&mut tree, None, Rect::new(10.0, 10.0, 100.0, 100.0));
    let item = node(&mut tree, Some(menu), Rect::new(10.0, 10.0, 70.0, 25.0));
    let layer = Layer::new(menu, LayerKind::Menu).with(|layer| layer.initial_focus = Some(item));
    let first_context = Arc::new(context(&tree, surface, first));
    for target in [second, first] {
        tree.open_presentation(
            fret_core::behaviors::OpenPresentation::surface(surface, layer).with_source(
                fret_core::behaviors::PresentationSource::CommandContext(Arc::clone(
                    &first_context,
                )),
            ),
        )
        .unwrap();
        let stale = tree
            .layer_command_context(menu, SeatId::PRIMARY)
            .unwrap()
            .clone();
        assert!(tree.close_layer(menu));
        let next = if target == first {
            Arc::clone(&first_context)
        } else {
            Arc::new(context(&tree, surface, target))
        };
        tree.open_presentation(
            fret_core::behaviors::OpenPresentation::surface(surface, layer).with_source(
                fret_core::behaviors::PresentationSource::CommandContext(next),
            ),
        )
        .unwrap();
        let current = tree
            .layer_command_context(menu, SeatId::PRIMARY)
            .unwrap()
            .clone();

        assert_eq!(
            tree.evaluate_overlay_command(menu, action, &stale, None),
            CommandAvailability::Disabled { reason: None }
        );
        assert!(!tree.execute_overlay_command(menu, action, &stale, None, ChangeSource::Mouse));
        assert!(tree.layers().contains(menu));
        assert_eq!(tree.focused(), Some(item));
        assert!(tree.pending_actions().is_empty());
        assert!(tree.execute_overlay_command(menu, action, &current, None, ChangeSource::Mouse));
        assert_eq!(emitted_command(&mut tree, action).target(), target);
        assert!(!tree.layers().contains(menu));
    }
}

#[test]
fn execution_reevaluates_host_availability_and_publishes_exactly_the_resolved_arguments() {
    let (mut tree, surface, target, _) = setup();
    let live = Arc::new(AtomicBool::new(true));
    let host = Arc::clone(&live);
    let undo = UndoPolicy::Grouped {
        key: "rename".into(),
        window_ms: 150,
    };
    tree.commands_mut().register(
        CommandDescriptor::new(RENAME, "Rename")
            .with_undo_policy(undo.clone())
            .with_argument_resolver(|_, context| context.entity().cloned())
            .with_availability(move |_, _, args| {
                if args == Some(&UiValue::I64(73)) && host.load(Ordering::Relaxed) {
                    CommandAvailability::Enabled
                } else {
                    disabled("rename.unavailable")
                }
            }),
    );
    assert_eq!(tree.commands().get(RENAME).unwrap().undo_policy, undo);
    let palette = node(&mut tree, None, Rect::new(10.0, 10.0, 100.0, 100.0));
    let item = node(&mut tree, Some(palette), Rect::new(10.0, 10.0, 70.0, 25.0));
    tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
        surface,
        Layer::new(palette, LayerKind::Modal).with(|layer| layer.initial_focus = Some(item)),
    ))
    .unwrap();
    let opening = tree
        .layer_command_context(palette, SeatId::PRIMARY)
        .unwrap()
        .clone();
    assert_eq!(
        tree.evaluate_overlay_command(palette, RENAME, &opening, None),
        CommandAvailability::Enabled
    );
    live.store(false, Ordering::Relaxed);
    assert_eq!(
        tree.evaluate_overlay_command(palette, RENAME, &opening, None),
        disabled("rename.unavailable")
    );
    assert!(!tree.execute_overlay_command(palette, RENAME, &opening, None, ChangeSource::Keyboard));
    assert!(tree.layers().contains(palette));
    assert_eq!(tree.focused(), Some(item));
    assert!(tree.pending_actions().is_empty());

    live.store(true, Ordering::Relaxed);
    assert!(tree.execute_overlay_command(palette, RENAME, &opening, None, ChangeSource::Keyboard));
    assert_eq!(tree.focused(), Some(target));
    assert!(!tree.layers().contains(palette));
    assert!(matches!(
        tree.pending_actions(),
        [UiAction::Trigger {
            action: RENAME,
            payload: Some(UiValue::I64(73)),
            ..
        }]
    ));
}

#[test]
fn typed_when_filters_display_and_first_stroke_and_keeps_context_depth() {
    use fret_core::{WhenCompileError, WhenExpr as W, WhenOperand as O};

    let (mut tree, surface, outliner, _) = setup();
    let scoped = ActionId(31);
    let global = ActionId(32);
    for action in [scoped, global] {
        tree.commands_mut()
            .register(CommandDescriptor::new(action, "When test"));
    }
    let chord = KeyChord::single(KeyStroke::logical(KeyCode::Function(6), Default::default()));
    let slot = || O::Slot("count".into());
    let int = |value| O::Value(UiValue::I64(value));
    let not = |expr| W::Not(Box::new(expr));
    let defined = || W::Defined("count".into());
    let all = W::And(
        Box::new(defined()),
        Box::new(W::Or(
            Box::new(W::Eq(slot(), int(2))),
            Box::new(W::Ge(slot(), int(4))),
        )),
    );
    for (expr, expected) in [
        (all, true),
        (W::Ne(slot(), int(1)), true),
        (W::Lt(slot(), int(3)), true),
        (W::Le(slot(), int(2)), true),
        (W::Gt(slot(), int(2)), false),
        (not(W::Eq(slot(), int(3))), true),
        (not(W::Eq(slot(), O::Value(UiValue::U64(2)))), false),
        (not(W::Defined("missing".into())), false),
        (not(W::Eq(O::Slot("missing".into()), int(2))), false),
        (not(W::Eq(O::Slot("masked".into()), int(2))), false),
        (not(W::Defined("masked".into())), false),
        (
            not(W::And(
                Box::new(W::Gt(slot(), int(2))),
                Box::new(W::Defined("missing".into())),
            )),
            false,
        ),
    ] {
        tree.set_command_context_slot(
            outliner,
            "count",
            Some(ContextSlotValue::Value(UiValue::I64(2))),
        );
        tree.set_command_context_slot(
            surface,
            "masked",
            Some(ContextSlotValue::Value(UiValue::I64(2))),
        );
        tree.mask_command_context_slot(outliner, "masked");
        let condition = tree.keymap_mut().compile_when(&expr).unwrap();
        let mut binding = KeyBinding::new(chord.clone(), scoped);
        binding.context = Some(ContextTag("Outliner".into()));
        binding.when = Some(condition);
        assert!(tree.install_keymap(
            surface,
            vec![KeyBinding::new(chord.clone(), global), binding]
        ));
        let context = tree
            .capture_command_context(surface, SeatId::PRIMARY, None)
            .unwrap();
        assert_eq!(
            tree.effective_command_shortcut(scoped, &context).is_some(),
            expected,
            "{expr:?}"
        );
        assert!(function(&mut tree, surface, 6));
        let winner = if expected { scoped } else { global };
        assert!(
            matches!(tree.drain_actions().next(), Some(UiAction::Trigger { action, .. }) if action == winner),
            "{expr:?}"
        );
        assert!(tree.keymap_mut().remove_when(condition));
        assert!(tree.effective_command_shortcut(scoped, &context).is_none());
    }
    assert_eq!(
        tree.keymap_mut()
            .compile_when(&W::Eq(int(3), O::Value(UiValue::Bool(true)))),
        Err(WhenCompileError::Operand)
    );
    let deep = (0..20).fold(defined(), |expr, _| not(expr));
    let broad = (0..6).fold(defined(), |expr, _| {
        W::And(Box::new(expr.clone()), Box::new(expr))
    });
    for expr in [deep, broad] {
        assert_eq!(
            tree.keymap_mut().compile_when(&expr),
            Err(WhenCompileError::Limit)
        );
    }
}

#[test]
fn when_chord_continuation_and_timeout_require_the_live_filtered_context() {
    use fret_core::{WhenExpr, WhenOperand};

    let (mut tree, surface, outliner, _) = setup();
    let short = ActionId(51);
    let long = ActionId(52);
    for action in [short, long] {
        tree.commands_mut()
            .register(CommandDescriptor::new(action, "Chord"));
    }
    let step = |code| {
        ShortcutStroke::from(KeyStroke::logical(
            KeyCode::Function(code),
            Default::default(),
        ))
    };
    let condition = tree
        .keymap_mut()
        .compile_when(&WhenExpr::Eq(
            WhenOperand::Slot("armed".into()),
            WhenOperand::Value(UiValue::Bool(true)),
        ))
        .unwrap();
    let mut first = KeyBinding::new(KeyChord::single(step(7)), short);
    first.when = Some(condition);
    let mut second = KeyBinding::new(KeyChord::new([step(7), step(8)]).unwrap(), long);
    second.when = Some(condition);
    assert!(tree.install_keymap(surface, vec![first, second]));
    let arm = |tree: &mut UiTree| {
        tree.set_command_context_slot(
            outliner,
            "armed",
            Some(ContextSlotValue::Value(UiValue::Bool(true))),
        )
    };
    tree.sample_frame_time(0);
    let mut now = 0;
    let mut expire = |tree: &mut UiTree| {
        now += 2;
        let _ = tree.advance_keymap_clock(Duration::from_secs(now));
    };
    arm(&mut tree);
    assert!(function(&mut tree, surface, 7));
    assert!(tree.pending_key_chord().is_some());
    assert!(tree.drain_actions().next().is_none());
    assert!(function(&mut tree, surface, 8));
    assert!(
        matches!(tree.drain_actions().next(), Some(UiAction::Trigger { action, .. }) if action == long)
    );

    assert!(function(&mut tree, surface, 7));
    expire(&mut tree);
    assert!(
        matches!(tree.drain_actions().next(), Some(UiAction::Trigger { action, .. }) if action == short)
    );
    for timeout in [false, true] {
        arm(&mut tree);
        assert!(function(&mut tree, surface, 7));
        tree.mask_command_context_slot(outliner, "armed");
        if timeout {
            expire(&mut tree);
        } else {
            let _ = function(&mut tree, surface, 8);
        }
        assert!(tree.pending_key_chord().is_none());
        assert!(tree.drain_actions().next().is_none());
    }
    arm(&mut tree);
    assert!(function(&mut tree, surface, 7));
    assert!(tree.keymap_mut().remove_when(condition));
    expire(&mut tree);
    assert!(tree.drain_actions().next().is_none());
}

#[test]
fn gamepad_button_routes_to_explicit_seat_without_clobbering_primary_state() {
    let (mut tree, surface, p1_node, p2_node) = setup();
    let p2 = SeatId(2);
    let action = ActionId(77);
    let click_p1 = ActionId(78);
    let click_p2 = ActionId(79);
    tree.set_click_action(p1_node, Some(click_p1));
    tree.set_click_action(p2_node, Some(click_p2));
    assert!(tree.set_focus_for_seat(surface, SeatId::PRIMARY, p1_node));
    assert!(tree.set_focus_for_seat(surface, p2, p2_node));

    // Hold Shift on PRIMARY keyboard and verify P2 gamepad input never clobbers PRIMARY modifiers or device.
    let _ = tree.dispatch(
        surface,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Modifier,
                Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
            ),
            repeat: false,
        },
        Default::default(),
    );
    assert!(tree.input_modifiers().shift);

    tree.commands_mut()
        .register(CommandDescriptor::new(action, "Seat action"));
    assert!(tree.install_keymap(
        surface,
        vec![KeyBinding::new(
            KeyChord::single(KeyStroke::logical(
                KeyCode::GamepadWest,
                Modifiers::default()
            )),
            action,
        )],
    ));

    let resp = tree.dispatch(
        surface,
        InputEvent::GamepadButton {
            seat: p2,
            button: KeyCode::GamepadWest,
            pressed: true,
            repeat: false,
        },
        Default::default(),
    );
    assert!(resp.consumed);
    assert_eq!(resp.seat, p2);
    assert_eq!(
        tree.active_input_device_for_seat(p2),
        fret_core::ActiveInputDevice::Gamepad
    );
    assert_ne!(
        tree.active_input_device_for_seat(SeatId::PRIMARY),
        fret_core::ActiveInputDevice::Gamepad
    );
    assert!(tree.input_modifiers().shift);
    let cmd = emitted_command(&mut tree, action);
    assert_eq!(cmd.target(), p2_node);
    assert_eq!(cmd.seat(), p2);

    // GamepadSouth activates P2's focused button with SeatId(2) and ChangeSource::Gamepad.
    let resp = tree.dispatch(
        surface,
        InputEvent::GamepadButton {
            seat: p2,
            button: KeyCode::GamepadSouth,
            pressed: true,
            repeat: false,
        },
        Default::default(),
    );
    assert!(resp.consumed);
    assert!(matches!(
        tree.drain_actions().next(),
        Some(UiAction::Trigger {
            source,
            action: act,
            source_kind: ChangeSource::Gamepad,
            seat,
            ..
        }) if source == p2_node && act == click_p2 && seat == p2
    ));

    // Non-gamepad KeyCodes must be rejected on InputEvent::GamepadButton.
    let bad = tree.dispatch(
        surface,
        InputEvent::GamepadButton {
            seat: p2,
            button: KeyCode::Enter,
            pressed: true,
            repeat: false,
        },
        Default::default(),
    );
    assert!(!bad.consumed);
    assert!(tree.drain_actions().next().is_none());
}

fn function_binding(action: ActionId, codes: &[u8]) -> KeyBinding {
    let strokes = codes
        .iter()
        .map(|&n| KeyStroke::logical(KeyCode::Function(n), Modifiers::default()).into());
    KeyBinding::new(KeyChord::new(strokes).unwrap(), action)
}

#[test]
fn exact_binding_removal_preserves_precedence_and_cancels_pending_prefixes() {
    use fret_core::{Keymap, KeymapOwnerId};
    fn shared<T: Send + Sync>() {}
    shared::<Keymap>();
    shared::<CommandDescriptor>();
    shared::<fret_core::CommandProjection>();
    let (mut tree, surface, _, _) = setup();
    let owner = KeymapOwnerId::new();
    let first = tree
        .keymap_mut()
        .bind_tracked(function_binding(RENAME, &[2]));
    let other = ActionId(4);
    tree.commands_mut()
        .register(CommandDescriptor::new(other, "Other"));
    let middle = tree
        .keymap_mut()
        .bind_owned(owner, function_binding(other, &[2]));
    let last = tree
        .keymap_mut()
        .bind_tracked(function_binding(RENAME, &[2]));
    let chord = tree
        .keymap_mut()
        .bind_owned(owner, function_binding(other, &[3, 4]));
    assert!(!Keymap::default().unbind(last));
    assert!(tree.keymap_mut().unbind(last));
    assert!(!tree.keymap_mut().unbind(last));
    assert!(function(&mut tree, surface, 2));
    assert!(
        matches!(tree.drain_actions().next(), Some(UiAction::Trigger {action, ..}) if action == other)
    );
    assert!(function(&mut tree, surface, 3));
    assert!(tree.pending_key_chord().is_some());
    assert_eq!(tree.keymap_mut().unbind_owner(owner), 2);
    assert!(tree.pending_key_chord().is_none());
    assert!(!function(&mut tree, surface, 4));
    assert!(!tree.keymap_mut().unbind(chord));
    assert!(!tree.keymap_mut().unbind(middle));
    assert_eq!(tree.keymap_mut().unbind_owner(owner), 0);
    assert!(function(&mut tree, surface, 2));
    assert!(matches!(
        tree.drain_actions().next(),
        Some(UiAction::Trigger { action: RENAME, .. })
    ));
    assert!(tree.keymap_mut().unbind(first));
    assert!(!function(&mut tree, surface, 2));
    let token = tree
        .keymap_mut()
        .bind_tracked(function_binding(RENAME, &[5, 6]));
    assert!(function(&mut tree, surface, 5));
    assert!(tree.pending_key_chord().is_some());
    assert!(tree.keymap_mut().unbind(token));
    assert!(tree.pending_key_chord().is_none());
    assert!(!function(&mut tree, surface, 6));
}

#[test]
fn registered_host_chords_do_not_resurrect_after_replacement() {
    let (mut tree, surface, _, _) = setup();
    let old = tree
        .keymap_mut()
        .bind_tracked(function_binding(RENAME, &[2]));
    let command = tree.commands_mut().remove(RENAME).unwrap();
    tree.commands_mut().register(command);
    assert!(!function(&mut tree, surface, 2));
    assert!(!tree.keymap_mut().unbind(old));
    tree.keymap_mut().bind(function_binding(RENAME, &[3]));
    assert!(!function(&mut tree, surface, 2));
    assert!(function(&mut tree, surface, 3));
}

#[test]
fn projections_share_arguments_availability_and_platform_shortcuts() {
    use std::sync::atomic::AtomicUsize;
    let (mut tree, surface, _, _) = setup();
    let ctx = tree
        .capture_command_context(surface, SeatId::PRIMARY, None)
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let command = CommandDescriptor::new(RENAME, "Rename")
        .with_icon("edit")
        .with_category("File")
        .with_argument_resolver(move |_, _| {
            count.fetch_add(1, Ordering::Relaxed);
            Some(UiValue::I64(73))
        })
        .with_availability(|_, ctx, args| {
            if args == ctx.entity() {
                CommandAvailability::Enabled
            } else {
                CommandAvailability::Disabled {
                    reason: Some("wrong entity".into()),
                }
            }
        })
        .with_checked(|_, ctx, args| args == ctx.entity());
    assert_eq!(command.icon(), Some("edit"));
    assert_eq!(command.category(), Some("File"));
    tree.commands_mut().register(command);
    tree.commands_mut().register(
        CommandDescriptor::new(ActionId(2), "Invisible")
            .with_availability(|_, _, _| CommandAvailability::Hidden),
    );
    tree.keymap_mut().bind(function_binding(RENAME, &[2]));
    let chord = KeyChord::single(ShortcutStroke {
        stroke: KeyStroke::logical(KeyCode::Character("k".into()), Modifiers::default()),
        primary: true,
    });
    assert!(tree.commands_mut().remap(RENAME, Some(chord)));
    for (platform, label) in [
        (ShortcutPlatform::Control, "Ctrl+K"),
        (ShortcutPlatform::MacOs, "\u{2318}K"),
    ] {
        tree.set_shortcut_platform(platform);
        let rows = tree.project_commands(&ctx);
        assert_eq!(calls.swap(0, Ordering::Relaxed), 1);
        assert_eq!(rows.len(), 2);
        let row = &rows[0];
        assert_eq!(row.action(), RENAME);
        assert_eq!(row.label(), "Rename");
        assert_eq!(row.icon(), Some("edit"));
        assert_eq!(row.category(), Some("File"));
        assert_eq!(row.shortcut(), Some(label));
        assert_eq!(row.availability(), &CommandAvailability::Enabled);
        assert_eq!(row.checked(), Some(true));
        assert_eq!(rows[1].availability(), &CommandAvailability::Hidden);
        assert_eq!(rows[1].checked(), None);
    }
    let row = tree
        .project_command(RENAME, &ctx, Some(&UiValue::I64(42)))
        .unwrap();
    assert_eq!(
        row.availability(),
        &CommandAvailability::Disabled {
            reason: Some("wrong entity".into())
        }
    );
    assert_eq!(row.checked(), Some(false));
    assert!(tree.project_command(ActionId(9), &ctx, None).is_none());
    tree.commands_mut()
        .set_context_validator(|_, _| Err("stale".into()));
    let row = tree.project_command(RENAME, &ctx, None).unwrap();
    assert_eq!(row.checked(), None);
    assert_eq!(row.shortcut(), None);
    assert_eq!(
        row.availability(),
        &CommandAvailability::Disabled {
            reason: Some("stale".into())
        }
    );
}

fn assert_shortcut(tree: &UiTree, ctx: &CommandContext, action: ActionId, shortcut: Option<&str>) {
    let row = tree.project_command(action, ctx, None).unwrap();
    assert_eq!(row.shortcut(), shortcut);
    let rows = tree.project_commands(ctx);
    assert_eq!(rows.iter().find(|r| r.action() == action), Some(&row));
}

#[test]
fn shortcuts_follow_the_winning_invocation_even_after_remapping() {
    let (mut tree, surface, target, _) = setup();
    let ctx = context(&tree, surface, target);
    let low = functions(RENAME, &[2]);
    let mut high = low.clone();
    high.layer = 1;
    high.args = Some("wrong-argument".into());
    assert!(tree.install_keymap(surface, vec![high.clone(), low.clone()]));
    assert_shortcut(&tree, &ctx, RENAME, None);
    assert!(tree.effective_command_shortcut(RENAME, &ctx).is_none());
    assert!(function(&mut tree, surface, 2));
    assert!(matches!(
        tree.last_shortcut_availability(),
        Some(CommandAvailability::Disabled { .. })
    ));
    assert!(tree.pending_actions().is_empty());

    let other = UiValue::from("shortcut-name");
    high.args = Some(other.clone());
    high.chord = functions(RENAME, &[3]).chord;
    assert!(tree.install_keymap(surface, vec![low, high]));
    assert_shortcut(&tree, &ctx, RENAME, Some("F2"));
    assert_eq!(
        tree.project_command(RENAME, &ctx, Some(&other))
            .unwrap()
            .shortcut(),
        Some("F3")
    );
    assert!(
        tree.commands_mut()
            .remap(RENAME, Some(functions(RENAME, &[4]).chord))
    );
    assert_shortcut(&tree, &ctx, RENAME, None);
    assert_eq!(
        tree.project_command(RENAME, &ctx, Some(&other))
            .unwrap()
            .shortcut(),
        Some("F4")
    );
    assert!(function(&mut tree, surface, 4));
    assert!(
        matches!(tree.drain_actions().next(), Some(UiAction::Trigger {payload: Some(payload), ..}) if payload == other)
    );
}

#[test]
fn disabled_long_binding_does_not_survive_the_prefix() {
    let (mut tree, surface, target, _) = setup();
    let ctx = context(&tree, surface, target);
    let blocked = ActionId(12);
    tree.commands_mut()
        .register(CommandDescriptor::new(blocked, "Blocked").with_enablement(|_, _, _| false));
    let mut high = functions(blocked, &[5, 6]);
    high.layer = 2;
    assert!(tree.install_keymap(surface, vec![high, functions(RENAME, &[5, 6])]));
    assert_shortcut(&tree, &ctx, RENAME, Some("F5 F6"));
    assert!(function(&mut tree, surface, 5));
    assert!(function(&mut tree, surface, 6));
    assert_eq!(emitted_command(&mut tree, RENAME).target(), target);
}

#[test]
fn text_input_and_composition_filter_projected_shortcuts_like_dispatch() {
    let (mut tree, surface, _, _) = setup();
    let editor = tree
        .spawn_child(
            surface,
            NodeKind::Text("".into()),
            NodeStyle::default().with(|s| s.focus_mode = fret_core::FocusMode::All),
        )
        .unwrap();
    tree.set_text_input(editor, Some(Default::default()));
    assert!(tree.set_focus_in(surface, editor));
    let ctx = context(&tree, surface, editor);
    tree.commands_mut()
        .register(CommandDescriptor::new(RENAME, "Rename"));
    let mut binding = functions(RENAME, &[2]);
    assert!(tree.install_keymap(surface, vec![binding.clone()]));
    assert_shortcut(&tree, &ctx, RENAME, None);
    let _ = function(&mut tree, surface, 2);
    assert!(tree.pending_actions().is_empty());
    binding.allow_in_text_input = true;
    assert!(tree.install_keymap(surface, vec![binding]));
    assert_shortcut(&tree, &ctx, RENAME, Some("F2"));
    assert!(function(&mut tree, surface, 2));
    assert_eq!(emitted_command(&mut tree, RENAME).target(), editor);
    assert!(
        tree.dispatch(
            surface,
            InputEvent::ImePreedit {
                text: "a".into(),
                selection_utf16: None
            },
            Default::default()
        )
        .consumed
    );
    assert_shortcut(&tree, &ctx, RENAME, None);
    let _ = function(&mut tree, surface, 2);
    assert!(tree.pending_actions().is_empty());
}

#[test]
fn warmed_palette_reuses_candidates_rows_and_long_formatted_shortcuts() {
    let (mut tree, surface, target, _) = setup();
    let ctx = context(&tree, surface, target);
    for code in 1..=16 {
        let action = ActionId(u32::from(code));
        tree.commands_mut()
            .register(CommandDescriptor::new(action, "Command"));
        tree.keymap_mut()
            .bind(functions(action, &[code, 10, 11, 12, 13, 14, 15, 16]));
    }
    let mut buffers = fret_core::CommandProjectionBuffers::default();
    let rows = tree.project_commands_into(&ctx, &mut buffers);
    assert_eq!(rows.len(), 16);
    assert_eq!(rows[15].shortcut(), Some("F16 F10 F11 F12 F13 F14 F15 F16"));
    let measured = allocation_counter::measure(|| {
        for _ in 0..32 {
            let rows = tree.project_commands_into(&ctx, &mut buffers);
            assert!(rows.iter().all(|row| row.shortcut().is_some()));
        }
    });
    assert_eq!(measured.count_total, 0);
    tree.keymap_mut().clear();
    assert!(
        tree.project_commands_into(&ctx, &mut buffers)
            .iter()
            .all(|row| row.shortcut().is_none())
    );
}

#[test]
fn active_transfer_suppresses_projection_and_dispatch() {
    use fret_core::input::{DragKindId, DragPayload};
    use fret_core::{InputDeviceId, PhysicalSequenceId, PointerSequenceKey};
    let (mut tree, surface, target, _) = setup();
    tree.keymap_mut().bind(functions(RENAME, &[2]));
    let ctx = context(&tree, surface, target);
    assert_shortcut(&tree, &ctx, RENAME, Some("F2"));
    tree.set_drag_source(surface, Some(DragPayload::with_handles(DragKindId(1), [1])));
    let key = PointerSequenceKey {
        device: InputDeviceId(1),
        pointer: PointerId::Touch(5),
        button: PointerButton::Primary,
        sequence: PhysicalSequenceId(1),
    };
    let id = tree
        .begin_pointer_sequence(surface, SeatId::PRIMARY, key, [10.0; 2], 1)
        .unwrap();
    tree.register_transfer_drag_candidate(id, surface, 0, 6.0, false)
        .unwrap();
    assert!(tree.seal_pointer_sequence(id).is_empty());
    let _ = tree.advance_pointer_sequence(key, [20.0, 10.0], 2);
    assert!(tree.transfer_drag(key).is_some());
    assert_shortcut(&tree, &ctx, RENAME, None);
    assert!(!function(&mut tree, surface, 2));
    assert!(tree.pending_actions().is_empty());
}
