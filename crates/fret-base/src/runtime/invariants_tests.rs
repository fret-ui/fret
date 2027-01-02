//! Compiled as a runtime unit-test module to inspect private indexes without a diagnostic API.
use super::*;
use crate::controls::ControlAdmission;
use fret_core::{
    InputEvent, KeyStroke, NodeKind,
    behaviors::{FocusScope, Layer, LayerKind, OpenPresentation},
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::parse_blueprint;

fn mount(source: &str) -> (BaseRuntime, UiTree, DataStore, MountedBundle) {
    mount_blueprint(parse_blueprint(source).unwrap(), MountOptions::default())
}

fn mount_blueprint(
    blueprint: UiBlueprint,
    options: MountOptions,
) -> (BaseRuntime, UiTree, DataStore, MountedBundle) {
    let mut base = BaseRuntime::default();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = base
        .mount(&mut tree, &mut store, blueprint, "Main", options)
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([640., 960.])));
    base.sync_layout(&mut tree);
    (base, tree, store, mount)
}

#[test]
fn controller_free_flush_skips_property_and_session_reconciliation_until_attachment() {
    let mut source = String::from(
        r#"@fret(1)
extern enabled: Bool
extern attach: Bool
export component Main() { col &panel {
    if attach { toggle(key: "switch", value: enabled) { row @wire(headless::Toggle::Trigger) } }
"#,
    );
    source.push_str(&"row(opacity: enabled ? 1.0 : 0.5)\n".repeat(256));
    source.push_str("} }");
    let (mut base, mut tree, mut store, mut mounted) = mount(&source);
    let enabled = store.path("enabled");
    let attach = store.path("attach");
    let nodes = tree.children(mounted.named_node("panel").unwrap()).to_vec();
    assert_eq!(nodes.len(), 256);
    let mut churn = MountDelta::default().with(|options| {
        options.props_changed = nodes.clone();
        options.sessions_reset = nodes.clone();
    });
    for value in [true, false, true] {
        assert!(store.set(enabled, value.into()));
        base.flush_bundle(&mut tree, &mut store, &mut mounted)
            .unwrap();
        assert!(base.controls.is_empty());
        assert_eq!(base.scratch.unowned_delta.props_changed.len(), nodes.len());
        for &node in &nodes {
            assert_eq!(
                tree.style(node).unwrap().opacity,
                if value { 1.0 } else { 0.5 }
            );
        }
        base.reconcile(&mut tree, &mut store, &mounted, &churn);
        assert_eq!(base.scratch.control_nodes_visited, 0);
    }
    // Publication and direct bundle flushes must share the warmed property buffer.
    let buffer = base.scratch.unowned_delta.props_changed.as_ptr();
    for value in [false, true] {
        assert!(store.set(enabled, value.into()));
        base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        let changed = &base.scratch.unowned_delta.props_changed;
        assert_eq!(changed.len(), nodes.len());
        assert_eq!(changed.as_ptr(), buffer);
        assert_eq!(base.scratch.control_nodes_visited, 0);
    }
    assert!(store.set(attach, true.into()));
    base.flush_bundle(&mut tree, &mut store, &mut mounted)
        .unwrap();
    let root = tree.find_by_key(mounted.root(), "switch").unwrap();
    let id = base.control(root).unwrap();
    assert_eq!(
        base.state(id).unwrap().accepted_value(),
        &UiValue::Bool(true)
    );
    churn.sessions_reset.push(root);
    base.reconcile(&mut tree, &mut store, &mounted, &churn);
    assert!(base.scratch.control_nodes_visited > 0);
    assert!(store.set(enabled, false.into()));
    base.flush_bundle(&mut tree, &mut store, &mut mounted)
        .unwrap();
    assert_eq!(
        base.state(id).unwrap().accepted_value(),
        &UiValue::Bool(false)
    );
}

#[test]
fn last_descendant_watcher_tracks_structural_and_session_changes_together() {
    for (watcher, expected) in [
        (
            "field { text_input @wire(headless::Field::Input) }",
            [1, 0, 0],
        ),
        (
            "menu { row @wire(headless::Menu::Trigger)\n col @wire(headless::Menu::Content) }",
            [0, 1, 0],
        ),
        (
            "popover { row @wire(headless::Popover::Trigger)\n col @wire(headless::Popover::Content) }",
            [0, 0, 1],
        ),
    ] {
        let source = |attached: bool| {
            let (path, opacity, control) = if attached {
                ("second", "0.5", watcher)
            } else {
                ("first", "1.0", "")
            };
            format!(
                r#"@fret(1)
extern first: String
extern second: String
export component Main() {{ col {{
    text_input &editor(value <=> {path})
    row &panel(opacity: {opacity})
    {control}
}} }}"#
            )
        };
        let (mut base, mut tree, mut store, mut mounted) = mount(&source(false));
        let editor = mounted.named_node("editor").unwrap();
        let panel = mounted.named_node("panel").unwrap();
        let instance = mounted.root_instance();
        for attached in [true, false, true, false] {
            base.scratch.control_nodes_visited = 0;
            let mut changes = 0;
            base.reload_with_mount_deltas(
                &mut tree,
                &mut store,
                &mut mounted,
                parse_blueprint(&source(attached)).unwrap(),
                |_, _, _, delta| {
                    assert!(delta.props_changed.contains(&panel), "{delta:?}");
                    assert!(delta.sessions_reset.contains(&editor), "{delta:?}");
                    changes = delta.props_changed.len() + delta.sessions_reset.len();
                },
            )
            .unwrap();
            assert!(changes > 0);
            let controls = &base.mount_controls[&instance];
            assert_eq!(
                [controls.fields, controls.menus, controls.content_owners],
                if attached { expected } else { [0; 3] },
                "{watcher}"
            );
            assert_eq!(base.controls.is_empty(), !attached);
            assert_eq!(
                base.scratch.control_nodes_visited,
                if attached { changes } else { 0 }
            );
        }
    }
}

#[test]
fn controller_free_flush_updates_native_editor_and_seat_scope() {
    let source = r#"@fret(1)
extern locked: Bool
export component Main() { col {
    text_input &editor(readonly: locked)
    if locked { row(key: "scope") @input_seat(.hud) { text_input } }
} }"#;
    let seat = SeatId(4);
    let (mut base, mut tree, mut store, mut mounted) = mount_blueprint(
        parse_blueprint(source).unwrap(),
        MountOptions::default().with(|options| options.input_roles = vec![("hud".into(), seat)]),
    );
    let editor = mounted.named_node("editor").unwrap();
    let locked = store.path("locked");
    for value in [true, false, true, false] {
        assert!(store.set(locked, value.into()));
        base.flush_bundle(&mut tree, &mut store, &mut mounted)
            .unwrap();
        assert!(base.controls.is_empty());
        assert_eq!(base.scratch.control_nodes_visited, 0);
        assert!(tree.text_edit(editor).is_some());
        assert_eq!(base.index.authored_read_only.contains(&editor), value);
        assert_eq!(
            tree.pseudo_state(editor).contains(PseudoState::READ_ONLY),
            value
        );
        let scope = value.then(|| tree.find_by_key(mounted.root(), "scope").unwrap());
        assert_eq!(tree.seat_default_scope(seat), scope);
        assert_eq!(base.owned_seat_scopes.get(&seat).map(|o| o.node()), scope);
    }
}

#[test]
fn keyed_parts_preserve_identity_and_expose_only_text() {
    for (literal, expected) in [
        (r#""7""#, RowKey::from("7")),
        ("7u64", RowKey::Uint(7)),
        ("-7", RowKey::Int(-7)),
    ] {
        let source = r#"@fret(1)
export component Main() {
    col {
        tabs &pages {
            row @wire(headless::Tabs::Strip) {
                row &tab(key: "header", item_key: KEY) @wire(headless::Tabs::Tab)
            }
            row(item_key: KEY) @wire(headless::Tabs::Panel)
        }
        radio_group &options { row &option(key: "radio", item_key: KEY) @wire(headless::RadioGroup::Item) }
        accordion &sections {
            row &opener(key: "header", item_key: KEY) @wire(headless::Accordion::Trigger)
            row(item_key: KEY) @wire(headless::Accordion::Content)
        }
        slot_transfer &inventory { row &cell(key: "cell", item_key: KEY) @wire(headless::SlotTransfer::Slot) }
        sortable &queue { row &entry(key: "entry", item_key: KEY) @wire(headless::Sortable::SortableItem) }
    }
}"#.replace("KEY", literal);
        let (mut base, mut tree, mut store, mounted) = mount(&source);
        for (name, part) in [
            ("pages", "tab"),
            ("options", "option"),
            ("sections", "opener"),
            ("inventory", "cell"),
            ("queue", "entry"),
        ] {
            let root = mounted.named_node(name).unwrap();
            let node = mounted.named_node(part).unwrap();
            let id = base.control(root).unwrap();
            for reset in [false, true] {
                if reset {
                    base.reconcile(
                        &mut tree,
                        &mut store,
                        &mounted,
                        &MountDelta::default().with(|options| options.sessions_reset = vec![root]),
                    );
                }
                let state = base.state(id).unwrap();
                assert_eq!(
                    state.keys.get(&node),
                    Some(&expected),
                    "{name} {literal} reset={reset}"
                );
                assert_eq!(state.part_key(node), expected.as_str());
                assert_eq!(state.part_key(root), None);
            }
        }
    }
}

#[test]
fn admission_respects_intent_and_seat_without_hiding_shared_actions() {
    let (_, mut tree, _, mounted) = mount(
        r#"@fret(1)
export component Main() {
    col {
        col &scope { button &anchor }
        col &branch { button &target }
        row &wrapper(display: .contents) { button }
    }
}"#,
    );
    let surface = mounted.root();
    let node = |name| mounted.named_node(name).unwrap();
    let target = node("target");
    let primary = ControlAdmission::Routed(surface, SeatId::PRIMARY);
    let other = ControlAdmission::Routed(surface, SeatId(2));
    let shared = ControlAdmission::Semantic(surface);
    let intents = [
        Interaction::Pointer,
        Interaction::Focus,
        Interaction::Activate,
        Interaction::Edit,
    ];
    let check = |tree: &UiTree, policy: ControlAdmission, expected| {
        assert_eq!(
            intents.map(|intent| policy.allows(tree, target, intent)),
            expected
        );
    };
    for policy in [primary, other, shared] {
        check(&tree, policy, [true; 4]);
    }
    tree.set_pseudo_state(node("branch"), PseudoState::READ_ONLY, true);
    for policy in [primary, other, shared] {
        check(&tree, policy, [true, true, true, false]);
        assert!(!policy.allows_wrapped_activation(&tree, target));
    }
    tree.set_pseudo_state(node("branch"), PseudoState::READ_ONLY, false);
    tree.set_pseudo_state(target, PseudoState::READ_ONLY, true);
    for policy in [primary, other, shared] {
        check(&tree, policy, [true, true, true, false]);
    }
    tree.set_pseudo_state(target, PseudoState::READ_ONLY, false);
    tree.set_pseudo_state(target, PseudoState::DISABLED, true);
    for policy in [primary, other, shared] {
        check(&tree, policy, [false; 4]);
    }
    tree.set_pseudo_state(target, PseudoState::DISABLED, false);
    let branch = node("branch");
    let pointer_filter = tree.style(branch).unwrap().pointer_filter;
    tree.node_mut(branch)
        .unwrap()
        .edit_style(|style| style.pointer_filter = fret_core::PointerFilter::IgnoreTree)
        .unwrap();
    for policy in [primary, other, shared] {
        check(&tree, policy, [false, true, true, true]);
    }
    tree.node_mut(branch)
        .unwrap()
        .edit_style(|style| style.pointer_filter = pointer_filter)
        .unwrap();
    let semantics = fret_core::semantics::ControlSemantics::default()
        .with(|semantics| semantics.focus_when_disabled = true);
    let previous = tree.control_semantics(target).cloned();
    tree.set_control_semantics(branch, Some(semantics.clone()));
    // Disabled is inherited, so the descendant also has to opt into disabled focus.
    tree.set_control_semantics(target, Some(semantics));
    tree.set_pseudo_state(branch, PseudoState::DISABLED, true);
    for policy in [primary, other, shared] {
        check(&tree, policy, [false, true, false, false]);
    }
    tree.set_pseudo_state(branch, PseudoState::DISABLED, false);
    tree.set_control_semantics(branch, None);
    tree.set_control_semantics(target, previous);
    let foreign = tree.spawn(NodeKind::Box, Default::default());
    for policy in [primary, other, shared] {
        assert!(!policy.allows(&tree, node("wrapper"), Interaction::Focus));
        assert!(policy.allows(&tree, node("wrapper"), Interaction::Activate));
        assert!(
            intents
                .iter()
                .all(|&intent| !policy.allows(&tree, foreign, intent))
        );
    }
    // `aria-hidden` removes the branch from accessibility/focus/activation/edit
    // while keeping pointer bubbling intact so decorative wrappers do not create dead zones.
    tree.set_aria_hidden(node("branch"), true);
    for policy in [primary, other, shared] {
        check(&tree, policy, [true, false, false, false]);
    }
    tree.set_aria_hidden(node("branch"), false);
    assert!(tree.reserve_exit_snapshots(2));
    let exit = tree.begin_exit_snapshot(node("branch"), 1).unwrap();
    for policy in [primary, other, shared] {
        check(&tree, policy, [false; 4]);
    }
    assert!(tree.cancel_exit_snapshot(exit));
    tree.set_focus_scope(
        node("scope"),
        Some(FocusScope::default().with(|scope| scope.trap = true)),
    );
    assert!(tree.set_focus_for_seat(surface, SeatId::PRIMARY, node("anchor")));
    check(&tree, primary, [true, false, false, false]);
    check(&tree, other, [true; 4]);
    check(&tree, shared, [true; 4]);
    tree.set_focus_scope(node("scope"), None);
    let modal = tree
        .spawn_child(surface, NodeKind::Box, Default::default())
        .unwrap();
    tree.open_presentation(OpenPresentation::surface(
        surface,
        Layer::new(modal, LayerKind::Modal),
    ))
    .unwrap();
    for policy in [primary, other, shared] {
        check(&tree, policy, [false; 4]);
    }
}

const FAMILIES: &str = r#"@fret(1)
const click_cue: AssetRef<Cue> = "assets/click.wav"
export component Main() {
    col {
        toggle &light(reset_on_disable: true, cue_asset: click_cue) { row @wire(headless::Toggle::Trigger) }
        form &settings {
            field &first { text_input(readonly: true) @wire(headless::Field::Input) }
            field &second { text_input @wire(headless::Field::Input) }
        }
        row @input_seat(.hud) { button }
        radio_group &options { row(item_key: "a") @wire(headless::RadioGroup::Item) }
        tabs &pages {
            row @wire(headless::Tabs::Strip) {
                row(item_key: "a",w: 50px,h: 20px) @wire(headless::Tabs::Tab)
                frame(w: 2px,h: 2px) @wire(headless::Tabs::Indicator)
            }
            row(item_key: "a") @wire(headless::Tabs::Panel)
        }
        accordion &sections {
            row &opener(item_key: "a",w: 80px,h: 24px) @wire(headless::Accordion::Trigger)
            row(item_key: "a") @wire(headless::Accordion::Content)
        }
        drag_number &amount {
            row {
            row &grip(w: 100px, h: 24px) @wire(headless::DragNumber::Handle)
            text_input(w: 100px, h: 24px) @wire(headless::DragNumber::Input)
            }
        }
        slider &volume(default_value: 5, min: 0, max: 10) {
            row(w: 100px,h: 24px) @wire(headless::Slider::Track) { row &thumb(w: 12px,h: 24px) @wire(headless::Slider::Thumb) }
        }
        rating &score { row &star(w: 30px, h: 24px) @wire(headless::Rating::Item) }
        listbox &list { col @wire(headless::Listbox::Content) }
        menu &commands {
            button &open_menu(w: 100px,h: 24px) @wire(headless::Menu::Trigger)
            col @wire(headless::Menu::Content) { menu_item(w: 100px,h: 20px) }
        }
        popover &popup(spring_load_delay: 25ms) {
            button &open_popup(w: 100px,h: 24px) @wire(headless::Popover::Trigger)
            row(w: 100px,h: 24px) @wire(headless::Popover::Content)
        }
        toast_viewport &deck {
            grid(cols: [1fr]) {
                row(w: 100px,h: 24px,grid_row: 1) @wire(headless::ToastViewport::Item)
                row(w: 100px,h: 24px,grid_row: 2) @wire(headless::ToastViewport::Item)
            }
        }
        tree_view &outline(row_height: 30px,w: 200px,h: 80px) {
            scroll_view(w: 100%,h: 100%,axis: .y) { host_slot(key: "rows") @wire(headless::TreeView::Content) }
        }
        carousel &gallery(w: 200px,h: 60px,autoplay: 1000) {
            row(w: 100px,h: 40px) @wire(headless::Carousel::Slide)
            row(w: 100px,h: 40px) @wire(headless::Carousel::Slide)
        }
        carousel &tracked(w: 100px,h: 40px) {
            row(w: 100px,h: 40px) @wire(headless::Carousel::Viewport) {
                row(w: 200px,h: 40px) @wire(headless::Carousel::CarouselTrack) {
                    row(w: 100px,h: 40px) @wire(headless::Carousel::Slide)
                    row(w: 100px,h: 40px) @wire(headless::Carousel::Slide)
                }
            }
        }
        typewriter &writer(text: "Message", speed: 10) { text("Message", selectable: false) @wire(headless::Typewriter::Text) }
        slot_transfer &inventory { row &cell(item_key: "a",w: 100px,h: 24px) @wire(headless::SlotTransfer::Slot) }
        sortable &queue { row &entry(item_key: "a",w: 100px,h: 24px) @wire(headless::Sortable::SortableItem) }
        input_capture &capture { button &arm(w: 100px,h: 24px) @wire(headless::InputCapture::Trigger) }
    }
}"#;

fn mount_families() -> (BaseRuntime, UiTree, DataStore, MountedBundle) {
    // One silent PCM sample gives the authored cue a valid, hostless asset.
    let cue = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\
                \x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0";
    let manifest = br#"[package]
name = "controls"
version = "1.0.0"
role = "app"
entry = "main.fret"
[assets]
include = ["assets/*"]
"#;
    let blueprint = UiBlueprint::from_package_files(
        "",
        [
            ("fret.toml".to_owned(), manifest.to_vec()),
            ("main.fret".to_owned(), FAMILIES.as_bytes().to_vec()),
            ("assets/click.wav".to_owned(), cue.to_vec()),
        ],
    )
    .unwrap();
    mount_blueprint(
        blueprint,
        MountOptions::default()
            .with(|options| options.input_roles = vec![("hud".into(), SeatId(4))]),
    )
}

#[test]
fn retiring_families_releases_indexes_timers_and_part_owners() {
    use fret_core::{PointerButton, input::PointerPhase};
    for trigger in [
        "opener",
        "arm",
        "cell",
        "entry",
        "open_menu",
        "open_popup",
        "grip",
        "thumb",
        "star",
    ] {
        let (mut base, mut tree, mut store, mut mounted) = mount_families();
        let root = mounted.root();
        let node = |name| mounted.named_node(name).unwrap();
        let amount = base.control(node("amount")).unwrap();
        let deck = base.control(node("deck")).unwrap();
        assert!(
            base.push_toast(
                &mut tree,
                deck,
                crate::Toast::new("Live").with_timeout(Duration::from_secs(5))
            )
            .is_some()
        );
        assert!(base.timed.contains(&deck));
        assert!(base.set_toast_suspended(&mut tree, deck, true));
        assert!(base.active.paused_toasts.contains(&deck));
        assert!(base.index.toast_grids.contains(&deck));
        assert!(!base.index.transient_toggles.is_empty());
        assert!(!base.index.indicators.is_empty());
        assert!(!base.index.authored_read_only.is_empty());
        assert!(!base.index.authored_cues.is_empty());
        assert!(!base.seat_scopes.is_empty() && !base.owned_seat_scopes.is_empty());
        let [form, first, second] =
            ["settings", "first", "second"].map(|name| base.control(node(name)).unwrap());
        assert!(base.link_field_validation_dependency(form, first, second));
        assert!(base.index.form_validation.contains_key(&form));
        assert!(!base.index.tree_views.is_empty());
        assert!(!base.index.ranges.is_empty());
        assert_eq!(base.index.drag_number_count, 1);
        assert_eq!(base.tabs.tabs_count, 1);
        assert!(!base.index.spring_loads.is_empty());
        assert!(!base.index.track_carousels.is_empty());
        assert!(!base.active.autoplay_carousels.is_empty());
        assert!(!base.active.revealing_typewriters.is_empty());
        let outline = base.control(node("outline")).unwrap();
        base.set_tree_view_rows(
            &mut tree,
            &mut store,
            outline,
            [crate::TreeRow::new("row", "Row")],
        )
        .unwrap();
        if trigger == "opener" {
            assert!(tree.set_focus_in(root, node(trigger)));
            let stroke = KeyStroke::logical(KeyCode::Space, Default::default());
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                InputEvent::KeyDown {
                    stroke,
                    repeat: false,
                },
                Default::default(),
            );
        } else if matches!(trigger, "grip" | "thumb" | "star") {
            let bounds = tree.visual_bounds(node(trigger)).unwrap();
            let point = [
                bounds.x + bounds.width * 0.5,
                bounds.y + bounds.height * 0.5,
            ];
            assert_eq!(
                tree.hit_test(root, point),
                Some(node(trigger)),
                "{trigger} hit at {point:?}"
            );
            if trigger != "star" {
                base.dispatch(
                    &mut tree,
                    &mut store,
                    root,
                    PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point),
                    Default::default(),
                );
            }
            let dx = if trigger == "star" { 0. } else { 16. };
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                PointerPhase::Move([dx, 0.]).at(PointerId::Mouse, [point[0] + dx, point[1]]),
                Default::default(),
            );
        } else {
            assert!(tree.set_focus_in(root, node(trigger)), "{trigger}");
            let stroke = KeyStroke::logical(KeyCode::Enter, Default::default());
            for event in [
                InputEvent::KeyDown {
                    stroke: stroke.clone(),
                    repeat: false,
                },
                InputEvent::KeyUp { stroke },
            ] {
                base.dispatch(&mut tree, &mut store, root, event, Default::default());
            }
            base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        }
        match trigger {
            "opener" => assert!(!base.active.space_presses.is_empty()),
            "grip" => {
                assert!(!base.numbers.scrubs.is_empty());
                assert!(base.active.edits.contains(&amount));
            }
            "thumb" => assert!(!base.active.range_drags.is_empty()),
            "star" => assert!(!base.active.hovered_ratings.is_empty()),
            "arm" => {
                assert!(!base.active.armed_captures.is_empty());
                let stroke = KeyStroke::logical(KeyCode::Enter, Default::default());
                base.dispatch(
                    &mut tree,
                    &mut store,
                    root,
                    InputEvent::KeyDown {
                        stroke,
                        repeat: false,
                    },
                    Default::default(),
                );
                assert!(!base.active.captured_presses.is_empty());
            }
            "cell" => assert!(!base.active.picked_transfers.is_empty()),
            "entry" => assert!(!base.active.sortables.is_empty()),
            _ => {
                assert!(tree.surface_layers(root).count() > 0, "{trigger}");
                assert!(!base.floating.is_empty());
                assert!(!base.index.anchored_overlays.is_empty());
            }
        }
        base.sample_timer_time(&tree, 1_000_000_000);
        // Keep a different mount alive so global last-control cleanup cannot hide leaks.
        let mut survivor = base
            .mount(
                &mut tree,
                &mut store,
                parse_blueprint(
                    r#"@fret(1)
export component Main() { toggle &other { row @wire(headless::Toggle::Trigger) } }
"#,
                )
                .unwrap(),
                "Main",
                Default::default(),
            )
            .unwrap();
        let other = base.control(survivor.named_node("other").unwrap()).unwrap();
        base.unmount(&mut tree, &mut store, &mut mounted);
        assert_eq!(base.controls.len(), 1);
        assert!(base.state(other).is_some());
        assert!(base.menus.is_empty());
        assert!(base.tabs.is_empty());
        assert!(base.floating.is_empty());
        assert!(base.seat_scopes.is_empty() && base.owned_seat_scopes.is_empty());
        assert!(base.timed.ids().next().is_none());
        assert_eq!(tree.surface_layers(root).count(), 0);
        base.unmount(&mut tree, &mut store, &mut survivor);
        assert!(base.controls.is_empty() && base.roots.is_empty() && base.owners.is_empty());
        assert!(base.mount_controls.is_empty() && base.pending_value_outputs.is_empty());
        assert!(base.decorators.is_empty() && base.decorator_attachments.is_empty());
        assert!(base.numbers.is_empty());
        assert!(base.deferred_typewriter_wakes.is_empty());
        // Destructure exhaustively so adding a new registry requires checking it here.
        macro_rules! assert_empty {
            ($state:expr, $ty:ident { $($field:ident),+ $(,)? }) => {{
                let $ty { $($field),+ } = $state;
                $(assert!($field.is_empty(), stringify!($field));)+
            }};
        }
        let ControlIndex {
            drag_number_count,
            ranges,
            transient_toggles,
            tree_views,
            toast_grids,
            track_carousels,
            indicators,
            anchored_overlays,
            spring_loads,
            authored_read_only,
            authored_cues,
            form_validation,
        } = base.index;
        assert_eq!(drag_number_count, 0);
        assert!(ranges.is_empty() && transient_toggles.is_empty() && tree_views.is_empty());
        assert!(toast_grids.is_empty() && track_carousels.is_empty() && indicators.is_empty());
        assert!(anchored_overlays.is_empty() && spring_loads.is_empty());
        assert!(
            authored_read_only.is_empty() && authored_cues.is_empty() && form_validation.is_empty()
        );
        assert_empty!(
            base.active,
            ActiveControls {
                pending_bindings,
                readbacks,
                edits,
                space_presses,
                paused_toasts,
                autoplay_carousels,
                revealing_typewriters,
                pending_ime_announcements,
                pending_collection_reveals,
                picked_transfers,
                sortables,
                armed_captures,
                captured_presses,
                range_drags,
                hovered_ratings
            }
        );
    }
}

#[test]
fn mixed_sibling_keys_never_alias_and_menu_labels_stay_textual() {
    let (base, tree, _, mounted) = mount(
        r#"@fret(1)
export component Main() {
    col {
        slot_transfer &bag {
            row &signed(key: "signed",item_key: 7) @wire(headless::SlotTransfer::Slot)
            row &unsigned(key: "unsigned",item_key: 7u64) @wire(headless::SlotTransfer::Slot)
            row &label(key: "label",item_key: "7") @wire(headless::SlotTransfer::Slot)
        }
        radial_menu &wheel {
            row &east(key: "east",item_key: 7u64) @wire(headless::RadialMenu::Item)
            row &west(key: "west",item_key: "7") @wire(headless::RadialMenu::Item)
        }
    }
}"#,
    );
    let node = |key| mounted.named_node(key).unwrap();
    let state = |key| &base.controls[base.control(node(key)).unwrap()];
    let bag = state("bag");
    for (name, key) in [
        ("signed", RowKey::Int(7)),
        ("unsigned", RowKey::Uint(7)),
        ("label", RowKey::from("7")),
    ] {
        assert_eq!(bag.keys.get(&node(name)), Some(&key));
        assert_eq!(bag.part_key(node(name)), key.as_str());
    }
    assert_eq!(tree.key(node("east")), Some("east"));
    assert_eq!(state("wheel").part_key(node("east")), Some("east"));
    assert_eq!(state("wheel").part_key(node("west")), Some("7"));
}

#[test]
fn menu_root_trigger_keeps_its_binding_on_unrelated_updates() {
    let (mut base, mut tree, mut store, mounted) = mount(
        r#"@fret(1)
component Popup() wraps headless::Menu {
    col(key: "popup") @wire(headless::Menu::Trigger) {
        col @wire(headless::Menu::Content) { menu_item }
    }
}
export component Main() { col { Popup() } }
"#,
    );
    let root = tree.find_by_key(mounted.root(), "popup").unwrap();
    let id = base.control(root).unwrap();
    assert_eq!(base.controls[id].self_part, Some(registry::TRIGGER));
    assert_eq!(base.controls[id].part_key(root), Some("popup"));
    let version = |base: &BaseRuntime| {
        let Behavior::Menus(menu) = &base.controls[id].behavior else {
            panic!()
        };
        menu.trigger_binding_version
    };
    let before = version(&base);
    base.reconcile(
        &mut tree,
        &mut store,
        &mounted,
        &MountDelta::default().with(|options| options.props_changed = vec![root]),
    );
    assert_eq!(version(&base), before);
}

#[test]
fn wrapped_trigger_forgets_removed_non_part_keys() {
    let (mut base, mut tree, mut store, mut mounted) = mount(
        r#"@fret(1)
extern visible_child: Bool
export component Main() {
    menu &popup {
        row(display: .contents) @wire(headless::Menu::Trigger) {
            if visible_child { button(key: "child") }
            button(key: "fallback")
        }
        col @wire(headless::Menu::Content) { menu_item }
    }
}"#,
    );
    let path = store.path("visible_child");
    let id = base.control(mounted.named_node("popup").unwrap()).unwrap();
    let tracked = |base: &BaseRuntime, node| {
        let Behavior::Menus(menu) = &base.controls[id].behavior else {
            panic!()
        };
        menu.trigger_keys.contains_key(&node)
    };
    assert!(store.set(path, true.into()));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    let child = tree.find_by_key(mounted.root(), "child").unwrap();
    assert!(tracked(&base, child));
    assert!(store.set(path, false.into()));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert!(tree.kind(child).is_none());
    assert!(!tracked(&base, child));
}

#[test]
fn autoplay_wake_stays_fixed_after_injecting_the_clock() {
    let (mut base, mut tree, mut store, mounted) = mount(
        r#"@fret(1)
export component Main() {
    carousel(w: 200px,h: 60px,autoplay: 1000) {
        row(w: 100px,h: 40px) @wire(headless::Carousel::Slide)
        row(w: 100px,h: 40px) @wire(headless::Carousel::Slide)
    }
}"#,
    );
    base.advance(&mut tree, &mut store, 1, Duration::from_millis(250));
    for now in [10_000_000_000, 10_250_000_000, 10_700_000_000] {
        base.sample_timer_time(&tree, now);
        assert_eq!(
            base.surface_timer_wake_demand(&tree, mounted.root(), now)
                .demand(),
            fret_core::WakeDemand::OneShotDeadline {
                deadline_ns: 10_750_000_000
            }
        );
    }
}

#[test]
fn captured_release_belongs_to_the_surface_and_seat_after_child_unmount() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
export component Surface() { col { button &other } }
export component Child() {
    input_capture &capture { button &trigger @wire(headless::InputCapture::Trigger) }
}"#,
    )
    .unwrap();
    let mut base = BaseRuntime::default();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let opts = BundleMountOptions::default().with_tags(CONTROL_TAGS);
    let parent = bundle
        .mount("Surface", &mut tree, &mut store, opts)
        .unwrap();
    base.attach_bundle(&mut tree, &mut store, &parent).unwrap();
    let root = parent.root();
    let stroke = KeyStroke::logical(KeyCode::Space, Default::default());
    enum End {
        Release,
        Disconnect,
        UnmountSurface,
    }
    for end in [End::Release, End::Disconnect, End::UnmountSurface] {
        let child = bundle
            .mount(
                "Child",
                &mut tree,
                &mut store,
                opts.with(|options| options.parent = Some(root)),
            )
            .unwrap();
        base.attach_bundle(&mut tree, &mut store, &child).unwrap();
        let id = base.control(child.named_node("capture").unwrap()).unwrap();
        assert!(tree.set_focus_in(root, child.named_node("trigger").unwrap()));
        let enter = KeyStroke::logical(KeyCode::Enter, Default::default());
        for event in [
            InputEvent::KeyDown {
                stroke: enter.clone(),
                repeat: false,
            },
            InputEvent::KeyUp { stroke: enter },
        ] {
            base.dispatch(&mut tree, &mut store, root, event, Default::default());
        }
        assert!(base.input_capture_is_armed(id));
        let down = |repeat| InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat,
        };
        assert!(
            base.dispatch(&mut tree, &mut store, root, down(false), Default::default())
                .consumed
        );
        assert_eq!(base.active.captured_presses.len(), 1);
        if matches!(end, End::Disconnect) {
            tree.retire_input_seat(SeatId::PRIMARY);
        }
        base.unmount_bundle(&mut tree, &mut store, child).unwrap();
        assert!(base.state(id).is_none());
        if matches!(end, End::Disconnect) {
            assert!(base.active.captured_presses.is_empty());
            continue;
        }
        assert!(tree.set_focus_in(root, parent.named_node("other").unwrap()));
        assert_eq!(base.active.captured_presses.len(), 1);
        assert!(
            base.dispatch(&mut tree, &mut store, root, down(true), Default::default())
                .consumed
        );
        assert_eq!(base.active.captured_presses.len(), 1);
        if matches!(end, End::Release) {
            assert!(
                base.dispatch(
                    &mut tree,
                    &mut store,
                    root,
                    InputEvent::KeyUp {
                        stroke: stroke.clone()
                    },
                    Default::default()
                )
                .consumed
            );
            assert!(base.active.captured_presses.is_empty());
        }
    }
    base.unmount_bundle(&mut tree, &mut store, parent).unwrap();
    assert!(base.active.captured_presses.is_empty());
}

#[test]
fn session_reset_retires_interactions_but_preserves_mount_indexes() {
    let (mut base, mut tree, mut store, mounted) = mount_families();
    let node = |key| mounted.named_node(key).unwrap();
    let surface = mounted.root();
    let [deck, capture, inventory, volume, pages] =
        ["deck", "capture", "inventory", "volume", "pages"]
            .map(|key| base.control(node(key)).unwrap());
    assert!(
        base.push_toast(
            &mut tree,
            deck,
            crate::Toast::new("Pending").with_timeout(Duration::from_secs(5))
        )
        .is_some()
    );
    for (name, seat) in [("arm", SeatId::PRIMARY), ("cell", SeatId(2))] {
        assert!(tree.set_focus_for_seat(surface, seat, node(name)));
        assert!(
            base.dispatch(
                &mut tree,
                &mut store,
                surface,
                InputEvent::Confirm {
                    seat,
                    device: fret_core::ActiveInputDevice::Gamepad
                },
                Default::default()
            )
            .consumed
        );
    }
    assert!(base.active.armed_captures.values().any(|id| *id == capture));
    assert!(base.active.picked_transfers.contains(&inventory));
    assert!(base.timed.contains(&deck));
    let sessions_reset = [deck, capture, inventory, volume, pages]
        .map(|id| base.controls[id].node())
        .to_vec();
    base.reconcile(
        &mut tree,
        &mut store,
        &mounted,
        &MountDelta::default().with(|options| options.sessions_reset = sessions_reset),
    );
    assert!(base.active.armed_captures.is_empty());
    assert!(base.active.picked_transfers.is_empty());
    assert!(!base.timed.contains(&deck));
    assert_eq!(base.toast_presentations(deck).count(), 0);
    assert!(base.index.indicators.contains(&pages));
    assert!(base.index.ranges.contains(&volume));
    assert_eq!(base.control(node("capture")), Some(capture));
    assert_eq!(base.controls[inventory].part_key(node("cell")), Some("a"));
}

#[test]
fn retiring_a_bundle_drops_only_its_surface_holds_and_seat_scopes() {
    let (mut base, mut tree, mut store, survivor) = mount(
        "@fret(1)
export component Main() { toggle &other { row @wire(headless::Toggle::Trigger) } }",
    );
    let other = base.control(survivor.named_node("other").unwrap()).unwrap();
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
export component Main() { col @input_seat(.hud) { base_button &submit } }
"#,
    )
    .unwrap();
    let roles = [("hud".into(), SeatId(4))];
    let mounted = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_tags(CONTROL_TAGS)
                .with_input_roles(&roles),
        )
        .unwrap();
    base.attach_bundle(&mut tree, &mut store, &mounted).unwrap();
    let surface = mounted.root();
    let submit = base.control(mounted.named_node("submit").unwrap()).unwrap();
    base.sync_choices(&mut tree, submit);
    assert!(base.active.pending_bindings.contains(&submit));
    assert!(!base.seat_scopes.is_empty());
    assert!(base.menus.is_empty());
    let stroke = KeyStroke::logical(
        KeyCode::Modifier,
        fret_core::Modifiers {
            alt: true,
            ..Default::default()
        },
    );
    base.dispatch(
        &mut tree,
        &mut store,
        surface,
        InputEvent::KeyDown {
            stroke,
            repeat: false,
        },
        Default::default(),
    );
    assert!(!base.menus.is_empty());
    base.unmount_bundle(&mut tree, &mut store, mounted).unwrap();
    assert!(base.menus.is_empty());
    assert!(base.seat_scopes.is_empty() && base.owned_seat_scopes.is_empty());
    assert_eq!(base.controls.len(), 1);
    assert!(base.state(other).is_some());
    assert!(base.state(submit).is_none());
    assert!(base.active.pending_bindings.is_empty());
}

#[test]
fn undrained_native_editor_retirement_releases_only_its_own_read_only_nodes() {
    let module = parse_blueprint(
        r#"@fret(1)
export component Main() { text_input &editor(readonly: true) }
"#,
    )
    .unwrap()
    .compile(CONTROL_TAGS)
    .unwrap();
    let (mut tree, mut store, mut base) = (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let attach = |base: &mut BaseRuntime, tree: &mut UiTree, store: &mut DataStore| {
        let mount = module
            .mount(
                tree,
                store,
                "Main",
                MountOptions::default().with(|o| o.track_changes = true),
            )
            .unwrap();
        base.attach(tree, store, &mount).unwrap();
        let editor = mount.named_node("editor").unwrap();
        assert!(base.index.authored_read_only.contains(&editor));
        (mount, editor)
    };
    let (mut survivor, live) = attach(&mut base, &mut tree, &mut store);
    for _ in 0..32 {
        let (mut mount, editor) = attach(&mut base, &mut tree, &mut store);
        base.unmount(&mut tree, &mut store, &mut mount);
        assert!(!base.index.authored_read_only.contains(&editor));
        assert!(base.index.authored_read_only.contains(&live));
        assert_eq!(base.index.authored_read_only.by_mount.len(), 1);
    }
    base.unmount(&mut tree, &mut store, &mut survivor);
    assert!(base.index.authored_read_only.is_empty());
    assert!(base.index.authored_read_only.by_mount.is_empty());
}

#[test]
fn public_attachment_snapshot_is_independent_of_controller_spawns() {
    let module = parse_blueprint(r#"@fret(1)
extern readonly shown: Bool
export component Main() { col { base_button &fixed(disabled: shown); if shown { base_button &new_button } } }
"#).unwrap().compile(CONTROL_TAGS).unwrap();
    for (edit, reattach) in [(false, false), (true, false), (true, true)] {
        let (mut tree, mut store, mut base) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let shown = store.path("shown");
        assert!(store.set(shown, false.into()));
        let mut mount = module
            .mount(
                &mut tree,
                &mut store,
                "Main",
                MountOptions::default().with(|o| o.track_changes = true),
            )
            .unwrap();
        base.attach(&mut tree, &mut store, &mount).unwrap();
        let prior = if reattach {
            mount.take_delta(&mut store).spawned
        } else {
            Vec::new()
        };
        if edit {
            assert!(store.set(shown, true.into()));
        }
        if reattach {
            mount.flush(&mut tree, &mut store).unwrap();
            base.attach(&mut tree, &mut store, &mount).unwrap();
        }
        base.scratch.reconciled_spawns = 0;
        let mut deliveries = 0;
        base.flush_with_mount_deltas(&mut tree, &mut store, &mut mount, |_, _, owner, delta| {
            let mut expected: Vec<_> = owner
                .live_nodes()
                .filter(|node| !prior.contains(node))
                .collect();
            expected.sort_unstable();
            assert!(!expected.is_empty());
            assert_eq!(delta.spawned, expected);
            assert!(
                !delta
                    .props_changed
                    .iter()
                    .any(|node| delta.spawned.contains(node))
            );
            deliveries += 1;
        })
        .unwrap();
        assert_eq!(deliveries, 1);
        assert_eq!(
            base.scratch.reconciled_spawns,
            usize::from(edit && !reattach)
        );
        if edit {
            assert!(
                base.control(mount.named_node("new_button").unwrap())
                    .is_some()
            );
        }
        base.flush_with_mount_deltas(&mut tree, &mut store, &mut mount, |_, _, _, delta| {
            panic!("replayed {delta:?}")
        })
        .unwrap();
    }
}

#[test]
fn middle_tab_press_state_clears_on_pointer_cancel_and_window_blur() {
    let (mut base, mut tree, mut store, mounted) = mount(
        r#"@fret(1)
action close(String) = "close"
export component Main() {
    tabs(key: "tabs", default_value: "a") {
        on close(key) => emit close(key)
        row(key: "a", item_key: "a", closable: true, w: 80px, h: 30px) @wire(headless::Tabs::Tab) as part tab
    }
}
"#,
    );
    let root = mounted.root();
    tree.layout(fret_core::layout::LayoutPass::new(
        fret_core::layout::ViewportMetrics::new([200.0, 80.0]),
    ));
    let tab = tree.find_by_key(root, "a").unwrap();
    let rect = tree.visual_bounds(tab).unwrap();
    let pt = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
    let pointer = fret_core::PointerId::Mouse;
    let down = fret_core::InputEvent::PointerDown {
        id: pointer,
        point: pt,
        button: fret_core::PointerButton::Middle,
    };

    base.dispatch(
        &mut tree,
        &mut store,
        root,
        down.clone(),
        Default::default(),
    );
    assert_eq!(base.tabs.tab_close_presses.len(), 1);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        fret_core::InputEvent::PointerCancel { id: pointer },
        Default::default(),
    );
    assert!(
        base.tabs.tab_close_presses.is_empty(),
        "PointerCancel must clear pending middle-click press"
    );

    base.dispatch(&mut tree, &mut store, root, down, Default::default());
    assert_eq!(base.tabs.tab_close_presses.len(), 1);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        fret_core::InputEvent::WindowFocus(false),
        Default::default(),
    );
    assert!(
        base.tabs.tab_close_presses.is_empty(),
        "WindowFocus(false) must clear pending middle-click press"
    );
}
