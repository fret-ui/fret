#[test]
fn studio_vectors_reflow_all_axes_together_and_keep_the_focused_scrub() {
    let source = r#"@fret(1)
import { PropertyGroup, Vec2Row, Vec3Row, Vec4Row } from "@fret_ui/studio"

export component Scene() {
    col(w: 100vw, h: 100vh) {
        PropertyGroup(label: "Transform", label_ratio: 0.25, w: 100%) {
            Vec2Row(label: "Offset")
            Vec3Row(label: "Position")
            Vec4Row(label: "Rotation", reason: "Local axes")
        }
    }
}
"#;
    let cases = [
        (180, [1, 1, 1]),
        (255, [2, 3, 2]),
        (256, [2, 3, 2]),
        (260, [2, 3, 2]),
        (295, [2, 3, 2]),
        (320, [2, 3, 2]),
        (480, [2, 3, 4]),
        (180, [1, 1, 1]),
    ];
    for direction in [Direction::Ltr, Direction::Rtl] {
        let mut ui = SceneBuilder::new(source, [cases[0].0, 410])
            .direction(direction)
            .mount();
        let focus = only(&ui, Finder::Label("Position Y"));
        assert!(ui.tree.set_focus_in(ui.root(), focus));
        let occupant = ui.tree.occupant_id(focus).unwrap();
        for (width, columns) in cases {
            let viewport = [width, 410];
            ui.set_viewport(ViewportMetrics::new(viewport.map(|side| side as f32)));
            ui.pump_until_settled().unwrap();
            for ((label, axes), columns) in [
                ("Offset", &['X', 'Y'][..]),
                ("Position", &['X', 'Y', 'Z'][..]),
                ("Rotation", &['X', 'Y', 'Z', 'W'][..]),
            ]
            .into_iter()
            .zip(columns)
            {
                let bounds: Vec<_> = axes
                    .iter()
                    .map(|axis| {
                        let node = only(&ui, Finder::Label(&format!("{label} {axis}")));
                        assert_eq!(ui.tree.resolved_layout_direction(node), Direction::Ltr);
                        required_bounds(&ui, node)
                    })
                    .collect();
                let first = only(&ui, Finder::Label(&format!("{label} X")));
                let scope =
                    std::iter::successors(ui.tree.parent(first), |&node| ui.tree.parent(node))
                        .find(|&node| ui.tree.container_query_matches(node).is_some())
                        .unwrap();
                for (index, axis) in bounds.iter().enumerate() {
                    let column = index % columns;
                    let left = if column == 0 {
                        None
                    } else {
                        Some(bounds[index - 1])
                    };
                    let above = index.checked_sub(columns).map(|row| bounds[row]);
                    let aligned = left.is_none_or(|neighbor| {
                        (neighbor.y - axis.y).abs() <= 0.5 && neighbor.x + neighbor.width <= axis.x
                    }) && above.is_none_or(|neighbor| {
                        (neighbor.x - axis.x).abs() <= 0.5 && neighbor.y + neighbor.height <= axis.y
                    });
                    assert!(
                        aligned && (axis.width - bounds[0].width).abs() <= 1.0,
                        "{direction:?} {width}dp {label}: {bounds:?}, query {:?} at {:?}, mask {:?}",
                        ui.tree.container_query_extents(scope),
                        required_bounds(&ui, scope),
                        ui.tree.container_query_matches(scope)
                    );
                }
            }
            assert_eq!(ui.tree.focused(), Some(focus));
            assert_eq!(ui.tree.occupant_id(focus), Some(occupant));
            assert_layout_clean(&mut ui, viewport, 1.0, "responsive Studio vectors");
            match (direction, width) {
                (Direction::Ltr, 255) => capture_fixture(&mut ui, "studio-vectors-medium.png"),
                (Direction::Ltr, 480) => capture_fixture(&mut ui, "studio-vectors-wide.png"),
                _ => {}
            }
        }
        if direction == Direction::Rtl {
            capture_fixture(&mut ui, "studio-vectors-narrow-rtl.png");
        }
    }
}

#[test]
fn studio_property_actions_keep_the_reserved_width_on_focus() {
    let source = r#"@fret(1)
import { PropertyGroup, PropertyRow, StudioTokens } from "@fret_ui/studio"
action reset()
action keyframe()

component Control(label: String, value: String) {
    button(w: 1fr, h: 24dp, a11y_label: label, bg: $StudioTokens.surface.input,
        color: $StudioTokens.text.primary, border: { width: 1px, color: $StudioTokens.border.control },
        radius: 3dp) {
        text(value, anchor: .center, selectable: false)
    }
}

export component Scene() {
    PropertyGroup(label: "Camera", w: 100vw) {
        PropertyRow(label: "Aperture") {
            fill control { Control(label: "Edit aperture", value: "f/4") }
        }
        PropertyRow(label: "Exposure", overridden: true, can_reset: true, can_keyframe: true) {
            on reset => emit reset()
            on keyframe => emit keyframe()
            fill control { Control(label: "Edit exposure", value: "1/125 s") }
        }
    }
}
"#;
    let viewport = [216, 128];
    for direction in [Direction::Ltr, Direction::Rtl] {
        let mut ui = SceneBuilder::new(source, viewport)
            .direction(direction)
            .mount();
        let aperture = only(&ui, Finder::Label("Edit aperture"));
        let exposure = only(&ui, Finder::Label("Edit exposure"));
        let actions =
            ["Revert Exposure", "Keyframe Exposure"].map(|label| only(&ui, Finder::Label(label)));
        let rest = required_bounds(&ui, exposure);
        assert_eq!(rest.width, required_bounds(&ui, aperture).width);
        let expected = viewport[0] as f32 * 0.62 - 4.0;
        assert!((rest.width - expected).abs() <= 0.5, "resting control {rest:?}");
        for id in actions {
            let reveal = ui.tree.parent(id).unwrap();
            assert_eq!(ui.tree.style(reveal).unwrap().opacity, 1.0);
            assert_eq!(ui.tree.style(id).unwrap().opacity, 1.0);
            assert!(
                required_bounds(&ui, id).y >= rest.y + rest.height,
                "action {:?} overlaps editor {:?}",
                required_bounds(&ui, id),
                rest,
            );
        }
        if direction == Direction::Ltr {
            capture_fixture(&mut ui, "studio-property-rest.png");
        }
        assert!(ui.tree.set_focus_in(ui.root(), exposure));
        for (id, action) in actions.into_iter().zip(["reset", "keyframe"]) {
            key_down(&mut ui, KeyCode::Tab);
            assert_eq!(ui.tree.focused(), Some(id));
            let button = required_bounds(&ui, id);
            let control = required_bounds(&ui, exposure);
            assert!(!rects_overlap(control, button, 0.0));
            assert_eq!(control, rest);
            assert!(control.width >= 72.0, "active control {control:?}");
            assert_eq!(ui.tree.style(id).unwrap().opacity, 1.0);
            key_down(&mut ui, KeyCode::Enter);
            assert_action(&mut ui, action, None);
        }
        assert_layout_clean(&mut ui, viewport, 1.0, "active inspector actions");
        if direction == Direction::Ltr {
            capture_fixture(&mut ui, "studio-property-keyboard.png");
        }

        let plain = source.replace("overridden: true", "overridden: false");
        let mut ui = SceneBuilder::new(&plain, viewport)
            .direction(direction)
            .mount();
        let editor = only(&ui, Finder::Label("Edit exposure"));
        let keyframe = only(&ui, Finder::Label("Keyframe Exposure"));
        let reveal = ui.tree.parent(keyframe).unwrap();
        assert_eq!(ui.tree.style(reveal).unwrap().opacity, 0.0);
        assert_eq!(required_bounds(&ui, editor), rest);
        assert!(ui.tree.set_focus_in(ui.root(), editor));
        key_down(&mut ui, KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(keyframe));
        assert_eq!(ui.tree.style(reveal).unwrap().opacity, 1.0);
        assert_eq!(required_bounds(&ui, editor), rest);
    }
}

#[test]
fn property_row_control_slot_accepts_a_new_field_without_editing_consumers() {
    const ROW: &str = "@fret_ui/studio/src/components/property_row.fret";
    const PAYLOAD: &str = "field_readonly: read_only,";
    let existing = package_fixtures::source(ROW);
    assert_eq!(
        existing.matches(PAYLOAD).count(),
        1,
        "cover the unified PropertyEditor control slot (no duplicate branch remount)"
    );
    let extended = existing.replace(PAYLOAD, "field_readonly: read_only, field_mixed: mixed,");

    for source in [existing, &extended] {
        let loaded_row = std::cell::Cell::new(false);
        let project = package_fixtures::project("@fret_ui/stories/src/index.fret", |uri| {
            let is_row = uri.package_id() == Some("@fret_ui/studio")
                && uri.rel_path() == "src/components/property_row.fret";
            is_row.then(|| {
                loaded_row.set(true);
                source.as_bytes().to_vec()
            })
        });
        assert!(loaded_row.get());
        let blueprint = package_fixtures::blueprint(&project);
        let mut ui = FretTester::mount(
            blueprint,
            "StudioInspectorScale",
            (440.0, 340.0),
            package_fixtures::standard_tags(),
        )
        .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        only(
            &ui,
            Finder::Label("Object name").and(Finder::Key("inspector-text")),
        );
    }
}

#[test]
fn studio_priority_overflow_routes_the_original_tool_key() {
    let source = r#"@fret(1)
import { ToolStrip } from "@fret_ui/studio"
action activate_tool(RowKey)
export component Scene() {
    ToolStrip(w: 100vw, priority_count: 1, tools: [
        {id: 11u64, label: "Select", icon: null, checked: null, shortcut: null},
        {id: 12u64, label: "Move", icon: null, checked: null, shortcut: null},
        {id: 13u64, label: "Rotate", icon: null, checked: null, shortcut: null},
    ]) {
        on activate(key) => emit activate_tool(key)
    }
}"#;
    let mut ui = SceneBuilder::new(source, [295, 240]).mount();
    let trigger = Finder::Label("More tools").and(Finder::Role(SemanticsRole::Button));
    ui.click(&trigger, true).unwrap();
    ui.pump_until_settled().unwrap();
    let rotate = Finder::Label("Rotate").and(Finder::Role(SemanticsRole::MenuItem));
    ui.click(&rotate, true).unwrap();
    ui.pump_until_settled().unwrap();
    assert_action(&mut ui, "activate_tool", Some(13u64.into()));
    ui.set_viewport(ViewportMetrics::new([1280.0, 240.0]));
    ui.pump_until_settled().unwrap();
    ui.click(
        &Finder::Label("Move").and(Finder::Role(SemanticsRole::Button)),
        true,
    )
    .unwrap();
    assert_action(&mut ui, "activate_tool", Some(12u64.into()));
}

#[test]
fn studio_transform_columns_align_across_actions_and_inspector_paths() {
    const HAND: &str = r#"
        PropertyGroup(label: "Transform", w: 100%) {
            Vec3Row(label: "Position", value <=> position, keyframe_state: .Keyed, can_keyframe: true)
            Vec3Row(label: "Rotation", value <=> rotation, keyframe_state: .Animated, overridden: true, can_reset: true)
            Vec3Row(label: "Scale", value <=> scale, read_only: true, can_copy: true)
        }"#;
    const REFLECTED: &str = r#"
        WorkbenchInspector(w: 100%, h: 1fr, model: {targets: [1u64], groups: [{id: 1u64, label: "Transform", fields: [
            {id: 1u64, label: "Position", address: "position", channels: axes, status: {keyframed: true}},
            {id: 2u64, label: "Rotation", address: "rotation", path: "rotation", channels: axes, status: {animated_unkeyed: true, overridden: true}},
            {id: 3u64, label: "Scale", address: "scale", channels: axes, status: {read_only: true, can_copy: true}},
        ]}]} ) { on edit(request) => emit update_field(request) }"#;
    const SOURCE: &str = r#"@fret(1)
import "@fret_ui/studio"
import { Icons } from "@fret_ui/icons"
action update_field(InspectorEditRequest)
const axes: List<InspectorChannel> = [
    {id: 1u64, label: "X", axis: .X, value: 1.25},
    {id: 2u64, label: "Y", axis: .Y, value: 0.0},
    {id: 3u64, label: "Z", axis: .Z, value: -2.5},
]
export component Scene() {
    state position: Vec3 = {x: 1.25, y: 0.0, z: -2.5}
    state rotation: Vec3 = {x: 0.0, y: 45.0, z: 0.0}
    state scale: Vec3 = {x: 1.0, y: 1.0, z: 1.0}
    col(w: 100vw, h: 100vh, gap: 4dp, bg: $StudioTokens.surface.panel, text_style: $StudioTokens.font.body) @theme(apply: [PALETTE, DENSITY]) {
        ToolStrip(active_key: 1u64, exclusive: true, priority_count: 1, tools: [
            {id: 1u64, label: "Select", icon: $Icons.check, checked: false, shortcut: "Q"},
            {id: 2u64, label: "Move", icon: $Icons.arrow_right, checked: false, shortcut: "W"},
            {id: 3u64, label: "Rotate", icon: $Icons.refresh, checked: false, shortcut: "E"},
        ])
        WorkbenchOutlinerRow(item: {id: 1u64, label: "Camera", glyph: $Icons.camera})
        WorkbenchOutlinerRow(item: {id: 2u64, label: "Key light", glyph: $Icons.light}, locked: true)
        WorkbenchOutlinerRow(item: {id: 3u64, label: "Mesh", glyph: $Icons.mesh, selected: true})
        INSPECTOR
    }
}"#;
    for (name, width, palette, density, scale, direction) in [
        (
            "wide-dark",
            1280,
            "studio_dark",
            "studio_standard",
            1.0,
            Direction::Ltr,
        ),
        (
            "narrow-light",
            295,
            "studio_light",
            "studio_standard",
            1.0,
            Direction::Ltr,
        ),
        (
            "contrast",
            295,
            "studio_high_contrast",
            "studio_standard",
            1.0,
            Direction::Ltr,
        ),
        ("narrow-dark", 260, "studio_dark", "compact", 1.0, Direction::Ltr),
        ("narrow-rtl", 320, "studio_light", "studio_standard", 1.0, Direction::Rtl),
        ("touch", 295, "studio_dark", "touch", 1.0, Direction::Ltr),
        (
            "rtl-2x",
            1280,
            "slate_dark",
            "studio_standard",
            2.0,
            Direction::Rtl,
        ),
    ] {
        for (path, body) in [("vector", HAND), ("reflected", REFLECTED)] {
            let source = SOURCE
                .replace("INSPECTOR", body)
                .replace("PALETTE", palette)
                .replace("DENSITY", density);
            let mut ui = SceneBuilder::new(&source, [width, 640])
                .direction(direction)
                .font_scale(scale)
                .mount();
            if name == "wide-dark" {
                use fret_core::{PointerButton, input::PointerPhase};
                let [x, y, z] = ["Position X", "Position Y", "Position Z"]
                    .map(|label| only(&ui, Finder::Label(label)));
                let handle = |node| {
                    let id = ui.base.part_owner(node).unwrap().control();
                    ui.base
                        .state(id)
                        .unwrap()
                        .part(fret_base::PartId("handle"))
                        .unwrap()
                };
                let [first, last] = [x, z].map(|node| ui.tree.visual_bounds(handle(node)).unwrap());
                let start = [first.x + first.width / 2., first.y + first.height / 2.];
                let end = [last.x + last.width / 2., start[1] + 1.];
                let target = handle(x);
                let hit = ui.tree.hit_test(ui.root(), start);
                ui.dispatch(PointerPhase::Move([0., 0.]).at(PointerId::Mouse, start));
                ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
                ui.dispatch(PointerPhase::Move([end[0] - start[0], 1.]).at(PointerId::Mouse, end));
                for node in [x, y, z] {
                    let id = ui.base.part_owner(node).unwrap().control();
                    assert_eq!(
                        ui.base.state(id).unwrap().edit_key().is_some(),
                        node == x,
                        "{path} {target:?} {hit:?} {:?} {:?}",
                        ui.tree.pseudo_state(target),
                        ui.base.state(id).unwrap().displayed_value()
                    );
                }
                ui.dispatch(InputEvent::PointerCancel {
                    id: PointerId::Mouse,
                });
                ui.pump(Duration::ZERO).unwrap();
            }
            let mut columns = None;
            for label in ["Position", "Rotation", "Scale"] {
                let fields = ["X", "Y", "Z"].map(|axis| {
                    let node = only(&ui, Finder::Label(&format!("{label} {axis}")));
                    required_bounds(&ui, node)
                });
                let title = required_bounds(&ui, required_text(&ui, label));
                assert_eq!(
                    fields.map(|rect| rect.y),
                    [fields[0].y; 3],
                    "{name}/{path}/{label}: {fields:?}"
                );
                assert!(
                    fields
                        .windows(2)
                        .all(|pair| pair[0].x + pair[0].width <= pair[1].x)
                );
                assert!(
                    fields.iter().all(|rect| rect.width > 24.0
                        && rect.x >= 0.0
                        && rect.x + rect.width <= width as f32),
                    "{name}/{path}/{label}: {fields:?}"
                );
                let actual = fields.map(|rect| (rect.x, rect.width));
                assert_eq!(
                    *columns.get_or_insert(actual),
                    actual,
                    "{name}/{path}/{label}"
                );
                if width <= 320 {
                    assert!(
                        title.y + title.height <= fields[0].y,
                        "{name}/{path}/{label}: {title:?} {fields:?}"
                    );
                } else {
                    assert!(
                        title.y < fields[0].y + fields[0].height
                            && fields[0].y < title.y + title.height
                    );
                }
            }
            capture_fixture(&mut ui, &format!("{path}-{name}.png"));
        }
    }
}

#[test]
fn workspace_overflow_preserves_toggle_and_radio_activation_on_coarse_pointers() {
    for (exclusive, role) in [
        (true, SemanticsRole::MenuItemRadio),
        (false, SemanticsRole::MenuItemCheckBox),
    ] {
        let source = r#"@fret(1)
import "@fret_ui/studio"
action activate_tool(RowKey)
export component Scene() {
 col(w: 100vw,h: 100vh) {
 ToolStrip(w: 100%,priority_count: 0,exclusive: EXCLUSIVE,active_key: 1u64,tools: [
 {id: 1u64,label: "Move",checked: null,shortcut: null},
 {id: 2u64,label: "Pin",checked: false,shortcut: null}]) {
 on activate(key) => emit activate_tool(key)
 }
 DataTable(filters: [{id: 1u64,label: "Mesh"}])
 }
}"#
        .replace("EXCLUSIVE", &exclusive.to_string());
        let mut ui = SceneBuilder::new(&source, [295, 440])
            .pointer_coarse()
            .mount();
        let remove = required_bounds(&ui, only(&ui, Finder::Label("Remove Mesh")));
        assert!(remove.width >= 44. && remove.height >= 44., "{remove:?}");
        ui.click(
            &Finder::Label("More tools").and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
        ui.pump_until_settled().unwrap();
        let pin = only(&ui, Finder::Label("Pin").and(Finder::Role(role)));
        assert!(required_bounds(&ui, pin).height >= 44.);
        ui.click(&Finder::Id(pin), true).unwrap();
        ui.pump_until_settled().unwrap();
        assert_action(&mut ui, "activate_tool", Some(2u64.into()));
    }
}

#[test]
fn p49_log_details_follow_live_ids_and_severity() {
    for compact in [false, true] {
        let source=r#"@fret(1)
import "@fret_ui/studio"
extern warning: Bool
extern present: Bool
export component Scene() {
 col(w: 100vw, h: 100vh) {
 LogConsole(compact: COMPACT, warning: warning, view_height: 220dp, selected: 5u64, details_open: true,
    rows: present ? [{id: 5u64, level: .Warning, message: "Compile"}] : [{id: 9u64, message: "Other"}])
 }
}"#.replace("COMPACT",&compact.to_string());
        let mut store = DataStore::new();
        let warning = store.path("warning");
        let present = store.path("present");
        assert!(store.set(warning, true.into()));
        assert!(store.set(present, true.into()));
        let mut ui = SceneBuilder::new(&source, [720, 340]).store(store).mount();
        for (path, visible) in [
            (warning, false),
            (warning, true),
            (present, false),
            (present, true),
        ] {
            assert!(ui.store.set(path, visible.into()));
            ui.pump_until_settled().unwrap();
            for label in ["Hide details", "Resize log details"] {
                assert_eq!(
                    !ui.find_all(&Finder::Label(label)).is_empty(),
                    visible,
                    "{compact} {label}"
                );
            }
        }
    }
}

#[test]
fn p49_linked_vec3_stepper_commits_all_channels() {
    let source = r#"@fret(1)
import "@fret_ui/studio"
export component Scene() {
    state position: Vec3 = {x: 2.0,y: 4.0,z: 6.0}
    Vec3Row(w: 100vw,value <=> position, step: 1.0, linked: true, show_steppers: true)
}"#;
    let mut ui = SceneBuilder::new(source, [720, 240]).mount();
    ui.click(&Finder::Label("Increase Position X"), true)
        .unwrap();
    ui.pump_until_settled().unwrap();
    for (label, expected) in [("Position X", 3.), ("Position Y", 6.), ("Position Z", 9.)] {
        let input = only(&ui, Finder::Label(label));
        assert_eq!(
            ui.tree.semantic_node(input).unwrap().numeric.unwrap().value(),
            expected,
            "{label}"
        );
    }
}
