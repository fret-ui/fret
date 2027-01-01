use std::time::Duration;

use fret_core::{
    ChangeReason, ChangeSource, InputEvent, KeyCode, KeyStroke, PseudoState, UiAction,
    input::{PointerButton, PointerId, PointerPhase},
    semantics::SemanticsRole,
};
use fret_data::{DataStore, UiValue};
use fret_test::{Finder, FretTester, check_a11y_invariants};

use crate::{
    cpu_preview,
    craft_harness::{key_down as key, record},
    fixtures::{
        ExpectedWrite, RegistryFixture, accept_write, assert_trigger, controller_part, keyed,
        mount_registry_blueprint, mount_studio_component, set_list, text,
    },
    gallery::{STUDIO_SIZE, gallery_data, mount_gallery, studio_workspace},
    package_fixtures,
    palette::registry_palette,
};

#[test]
fn studio_scrub_routes_edits_through_the_real_numeric_control() {
    let mut pack = RegistryFixture::read("studio");
    let source = studio_workspace(&mut pack, "light");
    let mut tester = mount_gallery(source, STUDIO_SIZE, false);
    let finder = Finder::Role(SemanticsRole::SpinButton).and(Finder::Label("Exposure"));
    let [field] = finder.find(&tester.snapshot()).try_into().unwrap();
    tester.click(&finder, true).unwrap();
    assert_eq!(tester.tree.focused(), Some(field));
    assert_eq!(
        tester.tree.active_input_device(),
        fret_core::ActiveInputDevice::Mouse
    );
    assert!(tester.tree.is_text_editing(field));
    assert!(
        tester
            .tree
            .pseudo_state(field)
            .contains(PseudoState::FOCUS_VISIBLE),
        "Exposure is a text editor and keeps focus visible during pointer editing"
    );
    let len = tester
        .tree
        .text_edit(field)
        .unwrap()
        .draft()
        .encode_utf16()
        .count();
    assert!(tester.tree.set_text_selection_utf16(field, [0, len]));
    assert!(tester.dispatch(InputEvent::TextCommit("7".into())).consumed);
    key(&mut tester, KeyCode::Enter);
    let exposure = tester
        .mounted()
        .unwrap()
        .state_path(Some(keyed(&tester, "studio_gallery")), "studio_exposure")
        .unwrap();
    tester.pump(Duration::ZERO).unwrap();
    assert_eq!(
        tester.store.get(exposure).and_then(UiValue::as_f64),
        Some(7.0)
    );
    assert!(tester.take_output().actions().is_empty());
    check_a11y_invariants(&tester.snapshot()).unwrap();
}

#[test]
fn studio_label_divider_drags_from_hit_slop_and_resizes_every_property() {
    let mut pack = RegistryFixture::read("studio");
    let source = studio_workspace(&mut pack, "light");
    let mut tester = mount_gallery(source, STUDIO_SIZE, false);
    let divider = controller_part(&tester, keyed(&tester, "label_split"), "handle");
    let columns: Vec<_> = package_fixtures::parts(&tester, "label_column").collect();
    assert!(columns.len() >= 5);
    let widths = |tester: &FretTester| {
        columns
            .iter()
            .map(|&id| tester.tree.bounds(id).unwrap().width)
            .collect::<Vec<_>>()
    };
    let before = widths(&tester);
    let bounds = tester.tree.bounds(divider).unwrap();
    assert_eq!(bounds.width, 1.0);
    let point = [bounds.x + 2.5, bounds.y + bounds.height * 0.5];
    assert_eq!(tester.tree.hit_test(tester.root(), point), Some(divider));
    assert_ne!(
        tester
            .tree
            .hit_test(tester.root(), [bounds.x + 6.5, point[1]]),
        Some(divider)
    );
    let drag = |phase: PointerPhase, point| phase.at(PointerId::Mouse, point);
    tester.dispatch(drag(PointerPhase::Move([0.0; 2]), point));
    assert_eq!(
        tester
            .dispatch(drag(PointerPhase::Down(PointerButton::Primary), point))
            .target,
        Some(divider)
    );
    let end = [point[0] + 28.0, point[1]];
    tester.dispatch(drag(PointerPhase::Move([28.0, 0.0]), end));
    tester.dispatch(drag(PointerPhase::Up(PointerButton::Primary), end));
    tester.pump(Duration::ZERO).unwrap();
    let after = widths(&tester);
    let fraction = tester
        .mounted()
        .unwrap()
        .state_path(
            Some(keyed(&tester, "studio_gallery")),
            "inspector_label_fraction",
        )
        .unwrap();
    assert!(
        tester
            .store
            .get(fraction)
            .and_then(UiValue::as_f64)
            .unwrap()
            > 0.38
    );
    for (&new, old) in after.iter().zip(before) {
        assert!(new > old + 10.0);
        assert!((new - after[0]).abs() <= 1.0);
    }
}

#[test]
fn party_damage_trail_and_timeline_track_states_follow_host_updates() {
    let source = r#"@fret(1)

import { StudioTokens } from "@fret_ui/studio/themes"

import { TimelineEditor } from "@fret_ui/studio"

import { PartyFrame } from "@fret_ui/game"

extern readonly downed: Bool

export component Fixture() {
    row(w: 704px, h: 220px, bg: $StudioTokens.surface.base) {
        PartyFrame(members: [{ id: 1u64, name: "Avery", role_label: "Scout",
                health: 0.4, ghost: 0.75, shield: 0.2, downed: downed }])
        TimelineEditor(
            rows: [
                { id: "position", label: "Position", top: 0px, height: 28px, group: false,
                  child: false, collapsed: false, muted: downed, locked: false, selected: false },
                { id: "rotation", label: "Rotation", top: 28px, height: 28px, group: false,
                  child: false, collapsed: false, muted: false, locked: downed, selected: false },
            ],
            w: 420px,
            h: 220px,
        )
    }
}
"#;
    let blueprint = crate::package_fixtures::fixture(source);
    let mut store = DataStore::new();
    let downed = store.path("downed");
    assert!(store.set(downed, false.into()));
    let mut ui = mount_registry_blueprint("studio", "Fixture", blueprint, (704.0, 220.0), store);
    ui.pump(Duration::ZERO).unwrap();
    let [health] = Finder::Role(SemanticsRole::ProgressIndicator)
        .find(&ui.snapshot())
        .try_into()
        .unwrap();
    let track = package_fixtures::part(&ui, "segment");
    let ghost = ui.tree.children(track)[0];
    let trail_fraction = |ui: &FretTester| {
        let width = ui.tree.bounds(ghost).unwrap().width;
        ui.tree.visual_bounds(ghost).map_or(0.0, |bar| bar.width) / width
    };
    let initial_trail = trail_fraction(&ui);
    assert!((initial_trail - 0.75).abs() < 0.001, "{initial_trail}");

    assert!(ui.store.set(downed, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(trail_fraction(&ui), 0.0);
    assert_eq!(
        ui.tree
            .semantic_node(health)
            .unwrap()
            .numeric
            .unwrap()
            .value,
        0.0
    );
    let snapshot = ui.snapshot();
    for label in ["Downed", "Position, muted", "Rotation, locked"] {
        assert_eq!(Finder::Label(label).find(&snapshot).len(), 1, "{label}");
    }
    let marker = |label| {
        let [node] = Finder::Label(label).find(&snapshot).try_into().unwrap();
        node
    };
    assert_ne!(marker("Muted"), marker("Locked"));
}

#[test]
fn studio_asset_picker_empty_message_follows_the_host_results() {
    for bind_empty in [false, true] {
        let mut store = DataStore::new();
        let open = store.path("picker_open");
        let query = store.path("asset_query");
        let empty = store.path("results_empty");
        assert!(store.set(open, true.into()));
        assert!(store.set(query, text("")));
        assert!(store.set(empty, false.into()));
        let body = if bind_empty {
            "AssetPickerPopover(open <=> picker_open, query <=> asset_query, empty: results_empty)"
        } else {
            "AssetPickerPopover(open <=> picker_open, query <=> asset_query)"
        };
        let mut ui = mount_studio_component(body, store);
        let results = keyed(&ui, "asset_picker_results");
        let control = ui.base.control(results).unwrap();
        ui.with_mount(|tree, store, base, _| {
            base.set_tree_view_rows(
                tree,
                store,
                control,
                [
                    fret_base::TreeRow::new("mesh", "Mesh"),
                    fret_base::TreeRow::new("texture", "Texture"),
                ],
            )
            .unwrap();
        })
        .unwrap();
        ui.pump(Duration::ZERO).unwrap();

        let row = ui
            .base
            .tree_view(control)
            .unwrap()
            .row_node("mesh")
            .unwrap();
        assert_eq!(
            ui.tree.semantic_node(row).unwrap().label.as_deref(),
            Some("Mesh")
        );
        let message = Finder::Role(SemanticsRole::Status).and(Finder::Label("No matching assets"));
        assert!(message.find(&ui.snapshot()).is_empty());
        if bind_empty {
            ui.base
                .set_tree_view_rows(&mut ui.tree, &mut ui.store, control, [])
                .unwrap();
            assert!(ui.store.set(empty, true.into()));
            ui.pump(Duration::ZERO).unwrap();
            assert!(
                ui.base
                    .tree_view(control)
                    .unwrap()
                    .row_node("mesh")
                    .is_none()
            );
            assert_eq!(message.find(&ui.snapshot()).len(), 1);
        } else {
            ui.click(
                &Finder::Role(fret_core::semantics::SemanticsRole::TreeItem)
                    .and(Finder::Label("Mesh")),
                true,
            )
            .unwrap();
            key(&mut ui, KeyCode::Arrow(fret_core::NavDirection::Down));
            ui.pump_until_settled().unwrap();
            let active = ui
                .base
                .tree_view(control)
                .unwrap()
                .row_node("texture")
                .unwrap();
            assert_eq!(ui.tree.focused(), Some(results));
            assert!(
                ui.tree
                    .pseudo_state(results)
                    .contains(PseudoState::FOCUS_VISIBLE)
            );
            assert_eq!(ui.tree.state_attr(active, "data-active"), Some("true"));
            assert!(ui.tree.pseudo_state(row).contains(PseudoState::SELECTED));
            assert!(!ui.tree.pseudo_state(active).contains(PseudoState::SELECTED));
            assert_eq!(
                ui.tree.visual_bounds(active).unwrap().width,
                ui.tree.visual_bounds(results).unwrap().width,
            );
            let ring = ui.tree.style(results).unwrap().decoration.unwrap();
            assert!(ring.ring_width > 0.0);
            let active_style = ui.tree.style(active).unwrap();
            let selected_style = ui.tree.style(row).unwrap();
            assert_ne!(active_style.background, selected_style.background);
            assert!(
                active_style.background.a > 0.0,
                "active option must paint a visible hover fill without a duplicate focus ring"
            );
            assert!(
                !active_style
                    .decoration
                    .as_ref()
                    .is_some_and(|d| d.shadows.iter().any(|s| s.inset() && s.spread() > 0.0)),
                "normal Dark/Light active option must not paint a duplicate focus-ring shadow"
            );
            cpu_preview::write(&ui, "studio-asset-picker-keyboard");
        }
    }
}

#[test]
fn studio_inspector_discloses_locally_and_through_the_host_binding() {
    use fret_core::semantics::SemanticsFlags;

    let mut store = DataStore::new();
    let expanded = store.path("inspector.expanded");
    assert!(store.set(expanded, false.into()));
    let mut tester = mount_studio_component(
        r#"
InspectorSection(label: "Local", default_expanded: false) {
    fill { text("Local body") }
}
InspectorSection(label: "Controlled", expanded <=> inspector_expanded) {
    fill { text("Controlled body") }
}
"#,
        store,
    );
    let find_button = |tester: &FretTester, label| {
        let [button] = Finder::Label(label)
            .and(Finder::Role(SemanticsRole::Button))
            .find(&tester.snapshot())
            .try_into()
            .unwrap();
        button
    };
    let local = find_button(&tester, "Local");
    let host = find_button(&tester, "Controlled");
    for button in [local, host] {
        let flags = tester.tree.semantic_flags(button);
        assert!(flags.contains(SemanticsFlags::COLLAPSED));
        assert!(!flags.contains(SemanticsFlags::CHECKED));
    }

    tester
        .click(
            &Finder::Label("Local").and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
    tester.pump(Duration::from_millis(30)).unwrap();
    let [chevrons, _label] = tester.tree.children(local) else {
        panic!("expected the inspector disclosure icons and label");
    };
    let &[collapsed_chevron, expanded_chevron] = tester.tree.children(*chevrons) else {
        panic!("expected collapsed and expanded disclosure icons");
    };
    assert_eq!(tester.tree.style(expanded_chevron).unwrap().opacity, 1.0);
    assert_eq!(tester.tree.style(collapsed_chevron).unwrap().opacity, 0.0);
    assert!(
        tester
            .tree
            .semantic_flags(local)
            .contains(SemanticsFlags::EXPANDED)
    );
    assert!(tester.take_output().actions().is_empty());

    tester
        .click(
            &Finder::Label("Controlled").and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
    assert!(
        tester
            .tree
            .semantic_flags(host)
            .contains(SemanticsFlags::COLLAPSED)
    );
    let controlled_section = tester
        .tree
        .parent(tester.tree.parent(host).unwrap())
        .unwrap();
    accept_write(
        &mut tester,
        controlled_section,
        expanded,
        true,
        ExpectedWrite::AtomicBase,
        (ChangeSource::Mouse, ChangeReason::TriggerToggle),
    );
    assert!(
        tester
            .tree
            .semantic_flags(host)
            .contains(SemanticsFlags::EXPANDED)
    );
}

fn assert_studio_dock_hover_survives_reconciliation(palette: &str) {
    let mut pack = RegistryFixture::read("studio");
    let mut tester = mount_gallery(studio_workspace(&mut pack, palette), STUDIO_SIZE, false);
    let finder = Finder::Label("Timeline").and(Finder::Role(SemanticsRole::Tab));
    let [tab] = finder.find(&tester.snapshot()).try_into().unwrap();
    let idle = tester.tree.style(tab).unwrap().background;
    tester.hover(&finder, true).unwrap();
    tester.pump(Duration::ZERO).unwrap();
    tester.pump(Duration::from_millis(30)).unwrap();
    let hovered = registry_palette("studio", palette)("$surface.hover");
    let intermediate = tester.tree.style(tab).unwrap().background;
    assert_ne!(intermediate, idle, "{palette}");
    if palette == "high-contrast" {
        assert_eq!(intermediate, hovered, "HC hover must settle immediately");
    } else {
        assert_ne!(intermediate, hovered, "{palette}");
    }
    tester.pump(Duration::from_millis(60)).unwrap();
    assert_eq!(
        tester.tree.style(tab).unwrap().background,
        hovered,
        "{palette}"
    );
}

#[test]
fn studio_dark_dock_hover_survives_widget_reconciliation() {
    assert_studio_dock_hover_survives_reconciliation("dark");
}

#[test]
fn studio_light_dock_hover_survives_widget_reconciliation() {
    assert_studio_dock_hover_survives_reconciliation("light");
}

#[test]
fn studio_high_contrast_dock_hover_survives_widget_reconciliation() {
    assert_studio_dock_hover_survives_reconciliation("high-contrast");
}

#[test]
fn studio_vec3_writes_vector_channels_and_forwards_property_actions() {
    use fret_core::{NavDirection, input::EditPhase};
    use fret_data::expr::VectorChannel;

    let mut store = DataStore::new();
    let position = store.path("position");
    assert!(store.set(position, UiValue::Vec3([1.0, 2.0, 3.0])));
    let explicit_x = store.path("explicit_x");
    assert!(store.set(explicit_x, 99.0.into()));
    let mut tester = mount_studio_component(
        r#"
        Vec3Row &bound(value <=> position, label: "Translation", step: 1, overridden: true, keyframe_state: .Keyed, mixed: true, can_reset: true, can_keyframe: true) {
            on reset => emit position_reset("translation")
            on keyframe => emit position_keyframe("translation")
        }
        Vec3Row &explicit(x <=> position_x, read_only: true, reason: "Imported file", can_copy: true) {
            on copy => emit position_copy("translation")
        }
        "#,
        store,
    );
    let axis = |tester: &FretTester, label| {
        let [input] = Finder::Label(label)
            .find(&tester.snapshot())
            .try_into()
            .unwrap();
        input
    };
    for (label, value, channel) in [
        ("Translation X", 1.0, VectorChannel::X),
        ("Translation Y", 2.0, VectorChannel::Y),
        ("Translation Z", 3.0, VectorChannel::Z),
    ] {
        let input = axis(&tester, label);
        assert_eq!(
            tester
                .tree
                .semantic_node(input)
                .unwrap()
                .numeric
                .unwrap()
                .value,
            value
        );
        assert!(tester.tree.set_focus_in(tester.root(), input));
        key(&mut tester, KeyCode::Arrow(NavDirection::Up));
        let output = tester.take_output();
        assert!(
            output.actions().iter().any(|action| matches!(action,
                UiAction::SetPath { path, channel: Some(target), phase: EditPhase::Commit, .. }
                    if *path == position && *target == channel
            )),
            "{label}: {output:?}"
        );
    }
    let explicit = axis(&tester, "Position X");
    assert_eq!(
        tester
            .tree
            .semantic_node(explicit)
            .unwrap()
            .numeric
            .unwrap()
            .value,
        99.0
    );
    assert!(
        tester
            .tree
            .semantic_flags(explicit)
            .contains(fret_core::semantics::SemanticsFlags::READ_ONLY)
    );
    let [reason] = Finder::Label("Imported file")
        .find(&tester.snapshot())
        .try_into()
        .unwrap();
    assert_eq!(
        tester.tree.semantic_node(reason).unwrap().label.as_deref(),
        Some("Imported file")
    );
    for label in ["Position X", "Position Y", "Position Z"] {
        assert_eq!(
            tester
                .tree
                .semantic_node(axis(&tester, label))
                .unwrap()
                .described_by,
            Some(reason),
            "{label}"
        );
    }
    assert_eq!(
        Finder::Label("Translation: Mixed values")
            .and(Finder::Role(SemanticsRole::Status))
            .find(&tester.snapshot())
            .len(),
        1,
    );
    for (label, action) in [
        ("Revert Translation", "position.reset"),
        ("Keyframe Translation", "position.keyframe"),
        ("Copy Position", "position.copy"),
    ] {
        let target = Finder::Label(label).and(Finder::Role(SemanticsRole::Button));
        let [button] = target.find(&tester.snapshot()).try_into().unwrap();
        let bounds = tester.tree.visual_bounds(button).unwrap();
        let point = [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ];
        tester.dispatch(PointerPhase::Move([8.0, 0.0]).at(PointerId::Mouse, point));
        tester.pump(Duration::ZERO).unwrap();
        tester.click(&target, true).unwrap();
        let output = tester.take_output();
        assert_trigger(&tester, output.actions(), button, action);
    }
}

#[test]
fn studio_log_console_filters_rows_and_exports_virtual_body_state() {
    let mut store = gallery_data();
    let log = store.path("gallery.log");
    let rows = store.get(log).unwrap().as_list().unwrap().to_vec();
    let search = store.path("log.query");
    assert!(store.set(search, text("")));
    let mut tester = mount_studio_component(
        r#"
        LogConsole &authored(rows: log, search <=> log_query, can_clear: false, view_height: 72px,
            severity_counts: {
                info: { raw: len(log) - 1 }, warning: { raw: 1 },
                error: { raw: 0 }, success: { raw: 0 },
            })
        LogConsole &external(can_clear: false, view_height: 50px) {
            fill rows(query: search, info: info, warning: warning, error: error, success: success, collapse: _) {
                text(f"{search}|{info}|{warning}|{error}|{success}", key: "projection")
            }
        }
        "#,
        store,
    );
    let [authored, external] = tester
        .tree
        .children(keyed(&tester, "component_fixture"))
        .try_into()
        .unwrap();
    let search_of = |tester: &FretTester, console| {
        package_fixtures::parts(tester, "search")
            .find(|&node| {
                std::iter::successors(tester.tree.parent(node), |&node| tester.tree.parent(node))
                    .any(|node| node == console)
            })
            .expect("LogConsole search input")
    };
    let authored_search = search_of(&tester, authored);
    assert!(tester.tree.set_focus_in(tester.root(), authored_search));
    let query = "  TEXTURE PACK  ";
    assert!(
        tester
            .dispatch(InputEvent::TextCommit(query.into()))
            .consumed
    );
    tester.pump(Duration::ZERO).unwrap();
    accept_write(
        &mut tester,
        authored_search,
        search,
        text(query),
        ExpectedWrite::Native,
        (ChangeSource::Keyboard, ChangeReason::Typing),
    );
    let needle = query.trim().to_ascii_lowercase();
    // The host publishes matches before the console applies its severity toggles.
    assert!(
        tester.store.set(
            log,
            UiValue::List(
                rows.into_iter()
                    .filter(|row| {
                        row.as_object().unwrap()["message"]
                            .as_str()
                            .unwrap()
                            .to_ascii_lowercase()
                            .contains(&needle)
                    })
                    .collect(),
            ),
        )
    );
    tester.pump(Duration::ZERO).unwrap();
    let [message] = package_fixtures::parts(&tester, "message")
        .collect::<Vec<_>>()
        .try_into()
        .expect("one console message after filtering");
    assert!(
        matches!(tester.tree.text_content(message), Some(fret_core::text::TextContent::Plain(message)) if message == "Texture pack offline")
    );
    let warnings = |ui: &FretTester, console| {
        let [warning] = Finder::Role(SemanticsRole::CheckBox)
            .and(Finder::Label("Show Warnings"))
            .within(Finder::Id(console))
            .find(&ui.snapshot())
            .try_into()
            .unwrap();
        warning
    };
    assert!(
        tester
            .tree
            .set_focus_in(tester.root(), warnings(&tester, authored))
    );
    key(&mut tester, KeyCode::Space);
    tester.dispatch(InputEvent::KeyUp {
        stroke: KeyStroke {
            physical_key: None,
            key: KeyCode::Space,
            modifiers: Default::default(),
        },
    });
    tester.pump(Duration::ZERO).unwrap();
    assert!(package_fixtures::parts(&tester, "message").next().is_none());
    assert!(
        tester.snapshot().nodes().iter().any(|node| matches!(
            tester.tree.text_content(node.id),
            Some(fret_core::text::TextContent::Plain(value)) if value == "No entries"
        )),
        "the authored console should show its empty state after filtering out the last row"
    );

    let search = search_of(&tester, external);
    assert!(tester.tree.set_focus_in(tester.root(), search));
    tester.dispatch(InputEvent::TextCommit("Active".into()));
    assert!(
        tester
            .tree
            .set_focus_in(tester.root(), warnings(&tester, external))
    );
    key(&mut tester, KeyCode::Space);
    tester.dispatch(InputEvent::KeyUp {
        stroke: KeyStroke {
            physical_key: None,
            key: KeyCode::Space,
            modifiers: Default::default(),
        },
    });
    tester.pump(Duration::ZERO).unwrap();
    let projection = keyed(&tester, "projection");
    let area = tester
        .tree
        .find_by_key(external, "studio_scroll_area")
        .unwrap();
    assert_eq!(tester.tree.parent(area), Some(external));
    let viewport = package_fixtures::parts(&tester, "viewport")
        .find(|&node| tester.tree.parent(node) == Some(area))
        .unwrap();
    assert_eq!(
        tester.tree.find_by_key(viewport, "projection"),
        Some(projection)
    );
    assert!(
        matches!(tester.tree.text_content(projection), Some(fret_core::text::TextContent::Plain(value)) if value == "Active|true|false|true|true")
    );
    let mount = tester.mounted().unwrap();
    let instance = mount.instance(external).unwrap();
    assert_eq!(
        mount.get_local(&tester.store, instance, "search"),
        Some(&text("Active"))
    );
    assert_eq!(
        mount.get_local(&tester.store, instance, "warning"),
        Some(&false.into())
    );
}

#[test]
fn studio_split_panel_forwards_a_direct_value_binding() {
    use fret_core::{EditMode, EditPhase, NavDirection};

    let mut store = DataStore::new();
    let ratio = store.path("split_ratio");
    assert!(store.set(ratio, 0.25.into()));
    let mut tester = mount_studio_component(
        r#"
SplitPanel(key: "split", value <=> split_ratio, label: "Resize views", reset_ratio: 0.5) {
    fill first {
        text("Left")
    }
    fill second {
        text("Right")
    }
}
"#,
        store,
    );
    let split = keyed(&tester, "split");
    let first = controller_part(&tester, split, "first");
    assert!((tester.tree.bounds(first).unwrap().width - 140.0).abs() < 1.0);
    let divider = controller_part(&tester, split, "handle");
    assert_eq!(tester.tree.bounds(divider).unwrap().width, 1.0);
    assert_eq!(
        tester.tree.semantic_node(divider).unwrap().role,
        SemanticsRole::Splitter
    );
    assert!(tester.tree.set_focus_in(tester.root(), divider));
    key(&mut tester, KeyCode::Arrow(NavDirection::Right));
    assert!(tester.take_output().actions().iter().any(|action| matches!(action,
        UiAction::SetPath { path, mode: EditMode::Absolute(UiValue::F64(value)), phase: EditPhase::Commit, .. }
            if *path == ratio && (*value - 0.3).abs() < 1e-6
    )));
}

#[test]
fn studio_breadcrumb_and_toolbar_buttons_render_registered_icon_paths() {
    use fret_core::NodeKind;
    use fret_data::runtime::FretBundle;
    use fret_render::{Icon, IconStyle, StrokeLineCap, StrokeLineJoin};

    let mut store = DataStore::new();
    set_list(
        &mut store,
        "path",
        [
            record([("id", 1u64.into()), ("label", text("Assets"))]),
            record([("id", 2u64.into()), ("label", text("Meshes"))]),
        ],
    );
    let checked = store.path("snap_enabled");
    assert!(store.set(checked, false.into()));
    let mut tester = mount_studio_component(
        r#"
Breadcrumb(items: path) {
    on select(id) => emit asset_folder(id)
}
IconButton(key: "icon_button", label: "Reset camera", icon: $Icons.reset) {
    on activate => emit camera_reset()
}
ToggleButton(key: "toggle_button", label: "Snap orbit", icon: $Icons.pin, checked <=> snap_enabled)
"#,
        store,
    );
    let bundle = FretBundle::from_fretb(
        tester
            .mounted()
            .unwrap()
            .module()
            .unwrap()
            .fretb_bytes()
            .unwrap(),
        &Default::default(),
    )
    .unwrap();
    let icon_path = |tester: &FretTester, node, name, width| {
        let asset = tester
            .mounted()
            .unwrap()
            .active_prop(&tester.store, node, "icon")
            .and_then(|value| value.as_u64())
            .and_then(|id| bundle.asset(u32::try_from(id).unwrap()))
            .expect("registered icon binding");
        let path = format!("assets/icons/{name}.svg");
        assert_eq!(bundle.string(asset.path_id), Some(path.as_str()));
        let Some(NodeKind::Icon(icon)) = tester.tree.kind(node) else {
            panic!("expected {name} to render its registered vector icon");
        };
        assert_eq!(icon.view_box(), Icon::DEFAULT_VIEW_BOX, "{name}");
        let [registered] = icon.paths() else {
            panic!("{name} must render one path");
        };
        let source = package_fixtures::source(&format!("@fret_ui/icons/{path}"));
        assert!(source.contains(&format!("<path d=\"{}\"", registered.data())));
        assert_eq!(registered.style(), IconStyle::Stroke { width }, "{name}");
        assert_eq!(registered.line_cap(), StrokeLineCap::Round, "{name}");
        assert_eq!(registered.line_join(), StrokeLineJoin::Round, "{name}");
    };
    icon_path(
        &tester,
        package_fixtures::part(&tester, "separator"),
        "chevron_right",
        3.0,
    );
    let reset = keyed(&tester, "icon_button");
    icon_path(&tester, tester.tree.children(reset)[0], "reset", 2.25);
    let snap = keyed(&tester, "toggle_button");
    icon_path(&tester, tester.tree.children(snap)[0], "pin", 2.25);
    for node in [reset, snap] {
        let bounds = tester.tree.bounds(node).unwrap();
        assert_eq!([bounds.width, bounds.height], [28.0, 28.0]);
    }
    tester.click(&Finder::Label("Reset camera"), true).unwrap();
    let output = tester.take_output();
    assert_trigger(&tester, output.actions(), reset, "camera.reset");
    let segment = package_fixtures::part(&tester, "segment");
    let segment_target = Finder::Label("Assets").and(Finder::Role(SemanticsRole::Link));
    tester.click(&segment_target, true).unwrap();
    let output = tester.take_output();
    assert!(matches!(output.actions(),
        [UiAction::Trigger { source, action, payload: Some(id), .. }]
            if *source == segment && tester.store.action_interner().resolve(*action) == Some("asset.folder")
                && id.as_u64() == Some(1)
    ));
    tester.click(&Finder::Label("Snap orbit"), true).unwrap();
    accept_write(
        &mut tester,
        snap,
        checked,
        true,
        ExpectedWrite::Base(false.into()),
        (ChangeSource::Mouse, ChangeReason::TriggerToggle),
    );
    tester.hover(&segment_target, true).unwrap();
    tester.pump_until_settled().unwrap();
    assert_eq!(
        tester.tree.style(snap).unwrap().background,
        registry_palette("studio", "dark")("$accent.subtle")
    );
}

#[test]
fn studio_toggle_button_click_action_accompanies_each_activation() {
    use fret_core::{
        EditMode, EditPhase,
        semantics::{SemanticActionRequest, SemanticsActions},
    };

    for activation in ["pointer", "keyboard", "semantics"] {
        let mut store = DataStore::new();
        let checked = store.path("checked");
        assert!(store.set(checked, false.into()));
        let mut ui = mount_studio_component(
            r#"ToggleButton(key: "snap_toggle", label: "Snap orbit", icon: $Icons.pin, checked <=> checked) {
    on activate => emit camera_snap("orbit")
}"#,
            store,
        );
        let control = keyed(&ui, "snap_toggle");
        let trigger = controller_part(&ui, control, "trigger");
        match activation {
            "pointer" => ui.click(&Finder::Key("snap_toggle"), true).unwrap(),
            "keyboard" => {
                assert!(ui.tree.set_focus_in(ui.root(), trigger));
                key(&mut ui, KeyCode::Enter);
            }
            _ => assert!(ui.run_semantic_action(SemanticActionRequest {
                target: trigger,
                action: SemanticsActions::ACTIVATE,
                semantics_id: ui.tree.semantics_id(trigger),
                numeric: None,
            })),
        }
        let actions = ui.take_output().into_actions();
        let clicks: Vec<_> = actions
            .iter()
            .filter(|action| matches!(action, UiAction::Trigger { .. }))
            .collect();
        assert!(
            matches!(clicks.as_slice(), [UiAction::Trigger { source, action, payload: Some(payload), .. }]
            if *source == trigger && ui.store.action_interner().resolve(*action) == Some("camera.snap") && payload.as_str() == Some("orbit")),
            "{activation}: {actions:?}"
        );
        let edits: Vec<_> = actions
            .iter()
            .filter(|action| {
                matches!(
                    action,
                    UiAction::SetPath {
                        phase: EditPhase::Commit,
                        ..
                    }
                )
            })
            .collect();
        assert!(
            matches!(edits.as_slice(), [UiAction::SetPath { source, path, mode: EditMode::Absolute(UiValue::Bool(true)), .. }]
            if *source == control && *path == checked),
            "{activation}: {actions:?}"
        );
    }
}
