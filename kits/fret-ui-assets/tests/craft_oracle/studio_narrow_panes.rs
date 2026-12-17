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
        (255, [2, 1, 2]),
        (256, [2, 3, 2]),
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
        assert!(rest.width >= 130.0, "resting control {rest:?}");
        for id in actions {
            let reveal = ui.tree.parent(id).unwrap();
            assert_eq!(ui.tree.style(reveal).unwrap().opacity, 1.0);
            assert_eq!(ui.tree.style(id).unwrap().opacity, 1.0);
            assert!(required_bounds(&ui, id).y >= rest.y + rest.height);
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
