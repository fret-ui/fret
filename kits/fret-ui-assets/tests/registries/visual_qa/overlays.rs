use std::time::Duration;

use fret_core::{
    InputEvent, KeyCode, Modifiers, UiAction,
    behaviors::{Layer, LayerKind, PlacementTarget},
    input::{PointerId, PointerPhase},
    semantics::SemanticsRole,
};
use fret_data::DataStore;
use fret_render::DrawCmd;
use fret_test::{Finder, check_a11y_invariants};

use super::{
    SCALE, bounds, center, click, content, glyphs_in, key, mount, mount_with_materials,
    paint_commands, part_in, quad, settle, visual,
};
gpu_only! { use super::{mount_with_declarations, pixels}; }
gpu_only! { use crate::craft_harness::composite_over; }
use crate::{
    craft_harness::{only, record},
    fixtures::{keyed, set_list, text},
    palette::registry_palette,
};

macro_rules! overlay_cases {
    ($($test:ident => $case:expr),+ $(,)?) => {
        gpu_only! {
            #[test]
            fn visual_qa_open_overlays_visible_above_backdrop() {
                $(assert_overlay_visible($case);)+
            }
        }

        cpu_only! {
            $(
                #[test]
                fn $test() {
                    assert_overlay_visible($case);
                }
            )+
        }
    };
}

overlay_cases! {
    app_dialog_visible_above_backdrop => (
        "app",
        &["Dialog"],
        "dialog_panel",
        "dialog_title",
        LayerKind::Modal,
        r#"Dialog(open <=> overlay_open, title: "Export settings", show_cancel: true, request_open: true) {
    on open => emit open_overlay()
}"#,
    ),
    app_menu_visible_above_backdrop => (
        "app",
        &["Menu"],
        "menu_panel",
        "menu_option_label",
        LayerKind::Menu,
        r#"Menu(items: [{ id: 1u64, label: "Rename scene" }])"#,
    ),
    app_select_visible_above_backdrop => (
        "app",
        &["Select", "ChoiceItem"],
        "select_options",
        "select_option_label",
        LayerKind::Popover,
        r#"
frame(w: 220px) {
    Select(label: "Profiles", options: options, value <=> chosen, max_popup_height: 112)
}
"#,
    ),
    studio_context_menu_visible_above_backdrop => (
        "studio",
        &["ContextMenu"],
        "context_panel",
        "label",
        LayerKind::Menu,
        r#"
ContextMenu(open: overlay_open, items: [{ id: 1u64, label: "Rename scene" }]) {
    on open => emit open_overlay()
    fill target {
        button &context_source(key: "context_source", a11y_label: "Scene", w: 80px, h: 28px)
    }
}
"#,
    ),
    app_tooltip_visible_above_backdrop => (
        "app",
        &["Tooltip"],
        "",
        "",
        LayerKind::Tooltip,
        r#"Tooltip(message: "Export this scene")"#,
    ),
    studio_color_picker_visible_above_backdrop => (
        "studio",
        &["ColorPickerPopover"],
        "color-picker-panel",
        "hex_label",
        LayerKind::Popover,
        r#"ColorPickerPopover(open: overlay_open, hex <=> hex, request_open: true) {
    on open => emit open_overlay()
    fill plane {
        frame(w: 1fr, h: 1fr, hit: .none, a11y: .decorative)
            @material("@fret_ui/studio/color-picker-sv", params: { float_0: 0.0, float_4: 0.0 }) {}
    }
    fill hue_track {
        frame(key: "color_picker_hue_material", w: 1fr, h: 1fr, hit: .none)
            @material("@fret_ui/studio/color-picker-sv", params: { float_0: 2.0, float_4: 0.0 }) {}
    }
}"#,
    ),
}

fn assert_overlay_visible(
    (registry, symbols, panel_key, label_key, kind, body): (
        &'static str,
        &[&str],
        &str,
        &str,
        LayerKind,
        &str,
    ),
) {
    gpu_only! {
        let (mut gpu, material) = if panel_key == "color-picker-panel" {
            let mut renderer = fret_test::golden::GoldenRenderer::new().unwrap();
            let material = renderer
                .register_quad_material(
                    "@fret_ui/studio/color-picker-sv",
                    include_str!("../../../../../crates/fret-host/examples/editor/color_picker.wgsl"),
                )
                .0;
            (Some(renderer), material)
        } else {
            (None, 1)
        };
        let mut capture = |ui: &fret_test::FretTester| {
            if let Some(renderer) = &mut gpu {
                pixels::capture_with_renderer(renderer, ui)
            } else {
                pixels::capture(ui)
            }
        };
    }
    cpu_only! { let material = 1; }

    let mut store = DataStore::new();
    let open = store.path("open");
    assert!(store.set(open, false.into()));
    let mut materials = Vec::new();
    let declarations = match panel_key {
        "dialog_panel" | "context_panel" => {
            r#"
action open_overlay() = "open.overlay"
extern overlay_open: Bool = "open"
"#
        }
        "color-picker-panel" => {
            let sv_path = store.path("sv_material");
            let binding = fret_data::runtime::BundleMaterialBinding::new(
                "@fret_ui/studio/color-picker-sv",
                sv_path,
                &[
                    fret_data::schema::UniformDescriptor {
                        name: "float_0".into(),
                        kind: fret_data::schema::UniformType::Float,
                        offset: 0,
                        required: true,
                        semantic: None,
                        default: None,
                    },
                    fret_data::schema::UniformDescriptor {
                        name: "float_4".into(),
                        kind: fret_data::schema::UniformType::Float,
                        offset: 4,
                        required: true,
                        semantic: None,
                        default: None,
                    },
                ],
            )
            .unwrap();
            let material_id = fret_render::MaterialId(material);
            let generation = store
                .material_registry_mut()
                .register(material_id, binding.layout().clone())
                .unwrap();
            assert!(
                store
                    .set_registered_material(sv_path, material_id, generation)
                    .unwrap()
            );
            materials.push(binding);
            r#"
action open_overlay() = "open.overlay"
extern overlay_open: Bool = "open"
state hex: String = ""
"#
        }
        "select_options" => {
            let chosen = store.path("chosen");
            assert!(store.set(chosen, 1u64.into()));
            set_list(
                &mut store,
                "options",
                (0u64..16).map(|index| {
                    record([
                        ("id", (index + 1).into()),
                        ("label", text(&format!("Profile {index}"))),
                        ("disabled", false.into()),
                    ])
                }),
            );
            "extern readonly options: List<ChoiceItem>\nextern chosen: RowKey?"
        }
        _ => "",
    };
    let mut ui = mount_with_materials(
        registry,
        "dark",
        symbols,
        declarations,
        body,
        store,
        materials,
    );
    settle(&mut ui);
    assert_eq!(ui.tree.surface_layers(ui.root()).count(), 0);
    gpu_only! { let before = capture(&ui); }
    match panel_key {
        "dialog_panel" => click(&mut ui, "dialog_trigger"),
        "menu_panel" => click(&mut ui, "menu_trigger"),
        "select_options" => click(&mut ui, "select_trigger"),
        "context_panel" => {
            let source = keyed(&ui, "context_source");
            assert!(ui.tree.set_focus_in(ui.root(), source));
            key(
                &mut ui,
                KeyCode::Function(10),
                Modifiers {
                    shift: true,
                    ..Default::default()
                },
            );
        }
        "color-picker-panel" => ui
            .click(
                &Finder::Label("Color").and(Finder::Role(SemanticsRole::Button)),
                true,
            )
            .unwrap(),
        _ => {
            ui.hover(&Finder::Key("tooltip_trigger"), true).unwrap();
            ui.pump(Duration::from_millis(200)).unwrap();
            assert_eq!(ui.tree.surface_layers(ui.root()).count(), 0);
            ui.pump(Duration::from_millis(300)).unwrap();
        }
    }
    let context_point = if matches!(
        panel_key,
        "dialog_panel" | "context_panel" | "color-picker-panel"
    ) {
        let output = ui.take_output();
        let [UiAction::Trigger { action, point, .. }] = output.actions.as_slice() else {
            panic!("{panel_key} did not emit its opening intent: {output:?}");
        };
        assert_eq!(
            ui.store.action_interner().resolve(*action),
            Some("open.overlay")
        );
        if panel_key == "context_panel" {
            point.expect("keyboard context menu placement");
        }
        assert!(ui.store.set(open, true.into()));
        *point
    } else {
        None
    };
    settle(&mut ui);
    let mut layers = ui.tree.surface_layers(ui.root());
    let layer: Layer = layers.next().expect("opened overlay");
    assert_eq!(layer.kind, kind, "{panel_key}");
    if let Some(scrollbar) = layers.next() {
        assert_eq!(panel_key, "context_panel");
        assert_eq!(scrollbar.kind, LayerKind::Persistent);
        assert_eq!(scrollbar.parent_layer, Some(layer.root));
        assert!(
            ui.tree
                .find_by_key(scrollbar.root, "studio_collection_scroll_bar")
                .is_some()
        );
    }
    assert!(layers.next().is_none(), "unexpected layer in {panel_key}");
    drop(layers);
    if matches!(panel_key, "menu_panel" | "context_panel") {
        assert_eq!(ui.mounted().unwrap().part(layer.root), Some("content"));
    } else if !panel_key.is_empty() {
        assert_eq!(layer.root, keyed(&ui, panel_key));
    }
    let label = match panel_key {
        "menu_panel" | "context_panel" | "color-picker-panel" => {
            let expected = if panel_key == "color-picker-panel" {
                "Hex"
            } else {
                "Rename scene"
            };
            let [label] = ui.mounted().unwrap().live_nodes().filter(|&node| {
                matches!(ui.tree.text_content(node), Some(fret_core::text::TextContent::Plain(text)) if text == expected)
            }).collect::<Vec<_>>().try_into().unwrap();
            label
        }
        "select_options" => {
            let option = only(
                &ui,
                Finder::Label("Profile 0").and(Finder::Role(SemanticsRole::Option)),
            );
            part_in(&ui, option, "option_label")
        }
        "" => layer.root,
        _ => keyed(&ui, label_key),
    };
    let panel = visual(&ui, layer.root);
    let mut label_bounds = content(&ui, label);
    if registry == "studio" {
        // A cap-trimmed line ends at its baseline, which the renderer snaps to a pixel.
        label_bounds.height += 1.0 / SCALE;
    }
    let glyphs = glyphs_in(&ui, label_bounds).collect::<Vec<_>>();
    assert!(!glyphs.is_empty(), "{panel_key} has no DrawList text");
    assert!(
        glyphs
            .iter()
            .all(|g| g.key.glyph_id != 0 && panel.contains(g.x, g.y)),
        "{panel_key} has invalid overlay glyph positions"
    );
    let fill = quad(&ui, panel).0;
    assert_eq!(fill.a, 1.0);
    let commands = || paint_commands(&ui);
    let canvas = bounds(&ui, "canvas");
    let command_index = |rect, color| {
        commands().position(|(command, world)| {
        matches!(command, DrawCmd::SdfQuad { bounds, fill, .. } if world.bounds(*bounds) == rect && *fill == color)
    }).expect("visible overlay quad")
    };
    let backdrop = command_index(canvas, registry_palette(registry, "dark")("$surface.base"));
    let overlay = command_index(panel, fill);
    assert!(backdrop < overlay);
    match panel_key {
        "dialog_panel" => {
            assert_eq!(
                layer.placement_target,
                Some(PlacementTarget::ViewportCenter)
            );
            let [x, y] = center(panel);
            let [cx, cy] = center(canvas);
            assert!((x - cx).abs() <= 0.5 && (y - cy).abs() <= 0.5);
            let scrim = command_index(canvas, layer.scrim_color);
            assert!(backdrop < scrim && scrim < overlay);
            assert_eq!(ui.tree.focused(), Some(keyed(&ui, "dialog_cancel")));
        }
        "select_options" => {
            assert_eq!(panel.width, bounds(&ui, "select_trigger").width);
            let scroll = keyed(&ui, "scroll_area_viewport");
            assert!(ui.tree.scroll_limit(scroll)[1] > 0.0);
        }
        "context_panel" => assert_eq!(
            layer.placement_target,
            context_point.map(PlacementTarget::Point)
        ),
        "color-picker-panel" => {
            let payload = |region| {
                commands()
                    .skip(overlay + 1)
                    .find_map(|(cmd, world)| {
                        let DrawCmd::CustomMaterial {
                            bounds,
                            material: id,
                            payload,
                            ..
                        } = cmd
                        else {
                            return None;
                        };
                        (world.bounds(*bounds) == region && id.0 == material)
                            .then(|| ui.draw_list().material_payload(*payload).unwrap())
                    })
                    .unwrap_or_else(|| panic!("missing Studio color material at {region:?}"))
            };
            // The renderer packs the SV payload's first vec4. Hue sets its second lane.
            let sv = bounds(&ui, "color-picker-sv");
            let sv_payload = payload(sv);
            assert_eq!(&sv_payload[0..4], &0.0_f32.to_le_bytes());
            assert_eq!(&sv_payload[4..8], &0.0_f32.to_le_bytes());
            let hue = bounds(&ui, "color_picker_hue_material");
            let hue_payload = payload(hue);
            assert_eq!(&hue_payload[0..4], &2.0_f32.to_le_bytes());
            assert_eq!(&hue_payload[4..8], &0.0_f32.to_le_bytes());
        }
        _ => {}
    }
    check_a11y_invariants(&ui.snapshot()).unwrap();

    gpu_only! {
        let image = capture(&ui);
        let background = pixels::at(&image, [label_bounds.x - 2.0, center(label_bounds)[1]]);
        let ink =
            pixels::ink(&image, label_bounds, background).expect("visible overlay label ink");
        assert_eq!(panel.intersection(ink), Some(ink));
        assert!(
            pixels::region(&image, ink)
                .any(|pixel| pixels::contrast_ratio(pixel, background) >= 2.0)
        );
        assert!(!pixels::region(&image, ink).eq(pixels::region(&before, ink)));
        if panel_key == "color-picker-panel" {
            pixels::assert_color_picker(&ui, &image);
        }
    }
    if kind == LayerKind::Tooltip {
        let _ = ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, [500.0, 370.0]));
        ui.pump(Duration::ZERO).unwrap();
        ui.pump(Duration::from_millis(120)).unwrap();
        assert!(ui.tree.surface_layers(ui.root()).next().is_none());
        key(&mut ui, KeyCode::Tab, Modifiers::default());
        ui.pump(Duration::ZERO).unwrap();
        let trigger = keyed(&ui, "tooltip_trigger");
        assert_eq!(ui.mounted().unwrap().part(trigger), Some("trigger"));
        assert_eq!(ui.tree.focused(), Some(trigger));
        assert!(
            ui.tree
                .surface_layers(ui.root())
                .any(|shown| shown.root == layer.root && shown.kind == LayerKind::Tooltip)
        );
    }
    if panel_key == "select_options" {
        let scroll = keyed(&ui, "scroll_area_viewport");
        assert!(
            ui.dispatch(InputEvent::Wheel {
                id: PointerId::Mouse,
                point: center(visual(&ui, scroll)),
                delta: [0.0, 50.0],
                modifiers: Modifiers::default(),
            })
            .consumed
        );
        ui.pump(Duration::ZERO).unwrap();
        assert!(ui.tree.scroll_offset(scroll)[1] > 0.0);
        assert!(ui.tree.layers().contains(layer.root));
    }
}

gpu_only! { include!("overlays_gpu.rs"); }

#[test]
fn tooltip_provider_shares_skip_delay_only_with_its_own_descendants() {
    use fret_core::WakeDemand;

    let mut ui = mount(
        "app",
        "light",
        &["TooltipProvider", "Tooltip", "Button"],
        r#"
row(gap: 16dp) {
    TooltipProvider(delay_ms: 80, skip_delay_ms: 120) {
        Tooltip &first(message: "Save your draft", attached: true, show_arrow: true) {
            fill trigger { Button(key: "save", label: "Save") }
        }
        Tooltip &second(message: "Send for review", attached: true, show_arrow: true) {
            fill trigger { Button(key: "send", label: "Send") }
        }
    }
    TooltipProvider(delay_ms: 80, skip_delay_ms: 120) {
        Tooltip &isolated(message: "Copy the link", attached: true, show_arrow: true) {
            fill trigger { Button(key: "copy", label: "Copy") }
        }
    }
}
"#,
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();
    let [first, second, isolated] = ["first", "second", "isolated"].map(|handle| {
        part_in(
            &ui,
            ui.mounted().unwrap().named_node(handle).unwrap(),
            "content",
        )
    });
    let open = |ui: &fret_test::FretTester, panel| ui.tree.layer_open_generation(panel).is_some();
    let hover = |ui: &mut fret_test::FretTester, button| {
        ui.hover(&Finder::Key(button), true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
    };
    let leave = |ui: &mut fret_test::FretTester| {
        ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, [490.0, 360.0]));
        ui.pump(Duration::ZERO).unwrap();
    };

    hover(&mut ui, "save");
    ui.pump(Duration::from_millis(79)).unwrap();
    assert!(!open(&ui, first));
    ui.pump(Duration::from_millis(1)).unwrap();
    assert!(open(&ui, first));

    hover(&mut ui, "send");
    assert!(!open(&ui, first));
    assert!(open(&ui, second));
    assert_eq!(ui.tree.state_attr(second, "data-instant"), Some("group"));

    leave(&mut ui);
    assert!(!open(&ui, second));
    assert_eq!(
        ui.tree.surface_wake_demand(ui.root(), 80_000_000).demand,
        WakeDemand::Parked
    );
    ui.pump(Duration::from_millis(119)).unwrap();
    hover(&mut ui, "save");
    assert!(open(&ui, first));

    hover(&mut ui, "copy");
    assert!(!open(&ui, isolated));
    ui.pump(Duration::from_millis(80)).unwrap();
    assert!(open(&ui, isolated));

    leave(&mut ui);
    ui.pump(Duration::from_millis(121)).unwrap();
    hover(&mut ui, "send");
    assert!(!open(&ui, second));
    ui.pump(Duration::from_millis(80)).unwrap();
    assert!(open(&ui, second));
}
