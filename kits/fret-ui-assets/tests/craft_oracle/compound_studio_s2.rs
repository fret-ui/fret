use super::*;
use crate::package_fixtures::{part, parts};
use fret_core::{FocusMode, WakeDemand, input::PointerPhase};
use fret_inspector::color::{ColorPicker, ColorPickerController};
use fret_render::Color;

fn scene(body: &str) -> FretTester {
    let source = format!(
        r#"@fret(1)
import "@fret_ui/studio" as s
export component Scene() {{
    state opened:Bool=true
    state selected:RowKey?=null
    col(w:100%,h:100%,bg:$s::StudioTokens.surface.panel) @theme(apply:s::studio_high_contrast) {{ {body} }}
}}"#
    );
    SceneBuilder::new(&source, [760, 740]).mount()
}

#[test]
fn resize_handle_discoverability() {
    let mut ui = scene(
        r#"s::LogConsoleRoot(rows:[{id:7u64,message:"Build failed",detail:"Check the texture path"}],selected_entry:{entry:{id:7u64,message:"Build failed",detail:"Check the texture path"}},selected:7u64,details_open:true,view_height:320dp)"#,
    );
    let handle = crate::package_fixtures::endpoint(&ui, "handle");
    let rect = required_bounds(&ui, handle);
    assert!(rect.height >= 1. && rect.width > 100.);
    let center = [rect.x + rect.width / 2., rect.y + rect.height / 2.];
    for offset in [-4.9, 4.9] {
        let point = [center[0], center[1] + offset];
        assert_eq!(ui.tree.hit_test(ui.root(), point), Some(handle));
        ui.dispatch(PointerPhase::Move([0.; 2]).at(PointerId::Mouse, point));
        assert_eq!(ui.tree.cursor_icon(PointerId::Mouse), CursorIcon::RowResize);
    }
    assert!(ui.tree.pseudo_state(handle).contains(PseudoState::HOVERED));
    assert_eq!(ui.pump_until_settled().unwrap().wake(), WakeDemand::Parked);
}

#[test]
fn color_picker_contrast_and_hdr_are_projected_independently() {
    let mut ui = scene(r#"s::ColorPickerPopoverRoot(open <=> opened,hdr:true)"#);
    let root = keyed(&ui, "color-picker-controls");
    let linear = Color::from_linear(2., 0.24, 0.08, 0.8);
    let mut picker = ColorPicker::new(linear).unwrap();
    picker.set_oklch(true);
    picker.set_reference_background(Some(Color::from_linear(0., 0., 0., 1.)));
    let report = picker.wide_view().contrast().unwrap();
    let controller = ui
        .with_mount(|tree, store, _, mount| {
            ColorPickerController::attach(tree, store, mount, root, picker)
        })
        .unwrap()
        .unwrap();
    ui.pump_until_settled().unwrap();
    required_text(&ui, &format!("WCAG {:.2}:1", report.wcag_ratio));
    required_text(&ui, &format!("APCA {:+.1} Lc", report.apca_lc));
    assert_eq!(controller.picker().linear(), linear);
    assert_eq!(controller.picker().wide_view().display_swatch().r, 1.);
    assert_eq!(ui.store.evaluation_faults(), Default::default());
}

#[test]
fn command_palette_single_focus_owner_and_active_descendant() {
    let mut ui = scene(
        r#"s::CommandPaletteRoot(open <=> opened,commands:[{id:1u64,label:"Bake",shortcut:"Ctrl+K Ctrl+B"},{id:2u64,label:"Reveal"}])"#,
    );
    let input = keyed(&ui, "studio_command_palette_search");
    let options = crate::package_fixtures::endpoints(&ui, "option").collect::<Vec<_>>();
    assert_eq!(options.len(), 2);
    ui.click(&Finder::Id(input), true).unwrap();
    for _ in 0..2 {
        key_down(&mut ui, KeyCode::Arrow(NavDirection::Down));
        assert_eq!(ui.tree.focused(), Some(input));
        let active = ui
            .tree
            .semantic_node(input)
            .unwrap()
            .active_descendant
            .unwrap();
        assert!(options.contains(&active));
        for &option in &options {
            assert_ne!(ui.tree.focus_mode(option), FocusMode::All);
        }
    }
}

#[test]
fn popover_nested_asset_grid_and_tile_keep_trigger_and_content() {
    let mut ui = scene(
        r#"s::AssetPickerPopoverRoot(open <=> opened,items:[{id:1u64,label:"Clay"}]) {
        fill tools {s::AssetGridRoot(view_height:140dp, selection <=> selected) {s::AssetTileRoot(asset_key:7u64,label:"Fired clay") @wire(headless::Listbox::Option)}}
    }"#,
    );
    let panel = keyed(&ui, "asset-picker-panel");
    let tile = keyed(&ui, "tile");
    let popover = ui
        .mounted()
        .unwrap()
        .live_nodes()
        .find(|&n| ui.mounted().unwrap().tag(n) == Some("popover"))
        .unwrap();
    let trigger = parts(&ui, "trigger")
        .find(|&n| ui.tree.parent(n) == Some(popover))
        .unwrap();
    assert_ne!(trigger, tile);
    assert_eq!(ui.mounted().unwrap().part(panel), Some("content"));
    assert!(ui.tree.layers().contains(panel));
    ui.click(&Finder::Id(tile), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.tree.layers().contains(panel));
    assert!(ui.tree.pseudo_state(tile).contains(PseudoState::SELECTED));
    assert_eq!(ui.tree.parent(trigger), Some(popover));
    assert_eq!(ui.pump_until_settled().unwrap().wake(), WakeDemand::Parked);
}

#[test]
fn inline_slots_pick_without_an_adapter() {
    for keyboard in [false, true] {
        let mut ui = scene(
            r#"s::AssetPickerPopoverRoot(open <=> opened) {
            on pick(key) => set selected = key
            fill results { s::AssetPickerPopoverOption(row_key:7u64,label:"Clay") }
        }
        if selected == 7u64 {text("Picked clay")}"#,
        );
        let list = keyed(&ui, "studio_asset_picker_list");
        if keyboard {
            ui.tree.set_focus(Some(list));
            key_down(&mut ui, KeyCode::Home);
            key_down(&mut ui, KeyCode::Enter);
        } else {
            let option = crate::package_fixtures::endpoint(&ui, "option");
            ui.click(&Finder::Id(option), true).unwrap();
        }
        ui.pump_until_settled().unwrap();
        required_text(&ui, "Picked clay");
    }
}

#[test]
fn declarative_grid_owns_selection_and_keyboard_navigation() {
    let mut ui = scene(
        r#"s::AssetGridRoot(selection <=> selected,assets:[{id:1u64,label:"Red"},{id:2u64,label:"Blue"}])
        if selected == 1u64 {text("Selected red")}
        if selected == 2u64 {text("Selected blue")}"#,
    );
    let first = crate::package_fixtures::endpoints(&ui, "option")
        .find(|&n| {
            ui.tree
                .semantic_node(n)
                .is_some_and(|s| s.label.as_deref() == Some("Red"))
        })
        .unwrap();
    ui.click(&Finder::Id(first), true).unwrap();
    ui.pump_until_settled().unwrap();
    required_text(&ui, "Selected red");
    key_down(&mut ui, KeyCode::Arrow(NavDirection::Down));
    key_down(&mut ui, KeyCode::Enter);
    required_text(&ui, "Selected blue");
}

#[test]
fn tile_drag_uses_a_live_preview_and_releases_it_on_cancel() {
    use fret_core::input::PointerButton;
    let mut ui = scene(
        r#"s::AssetTileRoot(asset_key:7u64,label:"Clay",draggable:true,drag_handle:7u64,drag_kind:1,drag_preview:"Clay preview")"#,
    );
    let tile = keyed(&ui, "tile");
    let preview = keyed(&ui, "tile-preview");
    let rect = required_bounds(&ui, tile);
    let start = [rect.x + 24., rect.y + 20.];
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
    ui.dispatch(PointerPhase::Move([22., 0.]).at(PointerId::Mouse, [start[0] + 22., start[1]]));
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.tree.drag_session().is_some());
    let layer = ui.tree.surface_layers(ui.root()).next().unwrap().root;
    let ghost = required_bounds(&ui, preview);
    let bounds = ui.tree.visual_bounds(layer).unwrap();
    assert!(ghost.width > 0. && ghost.height > 0.);
    assert_eq!([bounds.width, bounds.height], [ghost.width, ghost.height]);
    assert_eq!(
        ui.tree.text_content(preview).unwrap().as_str(),
        "Clay preview"
    );
    key_down(&mut ui, KeyCode::Escape);
    assert!(ui.tree.drag_session().is_none());
    assert!(ui.tree.kind(layer).is_none());
}

#[test]
fn two_x_color_panel_scroll_reaches_channels_and_palette_actions() {
    let source = r#"@fret(1)
import "@fret_ui/studio" as s
export component Scene() {
    state opened:Bool=true
    col(w:100%,h:100%) {s::ColorPickerPopoverRoot(open <=> opened,hdr:true,sample_scope:"Scene")}
}"#;
    let mut ui = SceneBuilder::new(source, [1440, 960])
        .font_scale(2.)
        .mount();
    let controls = keyed(&ui, "color-picker-controls");
    let picker = ColorPicker::new_oklch(Color::from_linear(2., 0.24, 0.08, 0.8)).unwrap();
    let _controller = ui
        .with_mount(|tree, store, _, mount| {
            ColorPickerController::attach(tree, store, mount, controls, picker)
        })
        .unwrap()
        .unwrap();
    ui.pump_until_settled().unwrap();
    let panel = keyed(&ui, "color-picker-panel");
    let limit = ui.tree.scroll_limit(panel);
    assert!(limit[1] > 0., "{limit:?}");
    assert!(ui.tree.set_scroll_offset(panel, limit));
    ui.pump(Duration::ZERO).unwrap();
    let bounds = ui.tree.visual_bounds(panel).unwrap();
    let handles = crate::package_fixtures::endpoints(&ui, "handle").collect::<Vec<_>>();
    assert_eq!(handles.len(), 8);
    eprintln!("2x 1440x960 range {limit:?}, panel {bounds:?}");
    for node in handles
        .into_iter()
        .chain([part(&ui, "save_swatch"), part(&ui, "eyedropper")])
    {
        let rect = ui.tree.visual_bounds(node).unwrap();
        let center = [rect.x + rect.width / 2., rect.y + rect.height / 2.];
        assert!(
            center[1] >= bounds.y && center[1] < bounds.y + bounds.height,
            "{rect:?} {bounds:?}"
        );
        let hit = ui.tree.hit_test(ui.root(), center);
        assert!(
            std::iter::successors(hit, |&n| ui.tree.parent(n)).any(|n| n == node),
            "{node:?} {rect:?} hit {hit:?}"
        );
    }
}

#[test]
fn estimated_windows_recycle_without_allocations_or_reading_anchor_drift() {
    use craft_harness::compile_scene;
    use fret_core::{UiTree, layout::LayoutPass};
    use fret_data::{
        ValueKey,
        patch::{KeyedVecAdapter, MountOptions, VirtualAdapters, VirtualRowSize},
        runtime::{BundleMountOptions, FretBundle},
    };
    let mut totals = Vec::new();
    for (item, body) in [
        (
            "LogEntry",
            "s::LogConsoleViewport(view_height:160px,adapter:window,wrap_rows:true)",
        ),
        (
            "VirtualLogEntry",
            "s::LogConsoleViewport(view_height:160px,virtual_rows:window,wrap_rows:true)",
        ),
        (
            "CommandItem",
            "command_palette(open:true) { col @wire(headless::CommandPalette::Content) { text_input @wire(headless::CommandPalette::Input); s::CommandPaletteResults(virtualized:true,adapter:window) } }",
        ),
    ] {
        let source = format!(
            r#"@fret(1)
import "@fret_ui/studio" as s
extern readonly window: VirtualAdapter<s::{item}> = "rows"
export component Scene() {{ col(w:400px,h:240px) {{ {body} }} }}"#
        );
        let program = compile_scene(&source, item);
        let bundle =
            FretBundle::from_fretb(program.fretb_bytes().unwrap(), &Default::default()).unwrap();
        // The raw bundle accepts declaration-order tuples, without source field names.
        let data = (1..=128u64)
            .map(|key| {
                let message = if key % 2 == 0 {
                    format!("Build {key}")
                } else {
                    format!("Build {key}\nTex\nFallback")
                };
                let entry = UiValue::from(vec![
                    key.into(),
                    "12:00".into(),
                    0u64.into(),
                    UiValue::Null,
                    message.into(),
                    1i64.into(),
                    "Details".into(),
                ]);
                let value = match item {
                    "CommandItem" => UiValue::from(vec![
                        key.into(),
                        format!("Bake {key}").into(),
                        false.into(),
                        "Ctrl+K Ctrl+B".into(),
                        UiValue::Null,
                        UiValue::Null,
                        false.into(),
                        false.into(),
                    ]),
                    "VirtualLogEntry" => UiValue::from(vec![
                        entry,
                        vec![UiValue::from("Render"), "Trace".into(), UiValue::Null].into(),
                    ]),
                    _ => entry,
                };
                (key, value)
            })
            .collect::<Vec<_>>();
        for binary in [false, true] {
            let mut adapter = KeyedVecAdapter::new(
                1,
                data.clone(),
                VirtualRowSize::Estimated(28.),
                |v| ValueKey::U64(v.0),
                |v| Some(v.1.clone()),
            );
            adapter.set_visible(68..76).unwrap();
            let mut adapters = VirtualAdapters::default();
            adapters
                .insert("rows", adapter.snapshot().unwrap())
                .unwrap();
            let mut tree = UiTree::new();
            let mut store = DataStore::new();
            craft_harness::set_fixture_locale(&mut store, Direction::Ltr);
            let layout = || LayoutPass::new(ViewportMetrics::new([400., 240.]));
            let mut src = None;
            let mut bin = None;
            let mut viewport = None;
            if binary {
                let mounted = bundle
                    .mount(
                        "Scene",
                        &mut tree,
                        &mut store,
                        BundleMountOptions::default()
                            .with_tags(package_fixtures::standard_tags())
                            .with_virtual_adapters(&adapters),
                    )
                    .unwrap();
                mounted.visit_virtual_viewports(&tree, |view| viewport = Some(view.container()));
                bin = Some(mounted);
            } else {
                let mounted = program
                    .mount_with_virtual_adapters(
                        &mut tree,
                        &mut store,
                        "Scene",
                        MountOptions::default(),
                        adapters,
                    )
                    .unwrap();
                mounted.visit_virtual_viewports(&tree, |view| viewport = Some(view.container()));
                src = Some(mounted);
            }
            let list = viewport.unwrap();
            tree.layout(layout());
            let mut allocations = 0;
            let mut drift = 0f32;
            for step in 1..=20 {
                let start = 68 - 2 * step;
                let (_, scroll) = fret_test::measure_allocations(|| {
                    tree.begin_frame();
                    let _ = tree.set_scroll_offset(list, [0., (start + 3) as f32 * 28.]);
                });
                let mut anchor = None;
                let mut locate = |view: fret_data::runtime::VirtualViewportSummary<'_>| {
                    anchor = view.row_node(start + 4)
                };
                if let Some(m) = &src {
                    m.visit_virtual_viewports(&tree, &mut locate);
                }
                if let Some(m) = &bin {
                    m.visit_virtual_viewports(&tree, &mut locate);
                }
                let anchor = anchor.unwrap();
                let before = tree.visual_bounds(anchor).unwrap().y;
                let (snap, snapshot) = fret_test::measure_allocations(|| {
                    adapter.set_visible(start..start + 8).unwrap();
                    adapter.snapshot().unwrap()
                });
                let (_, count) = fret_test::measure_allocations(|| {
                    if let Some(m) = &mut src {
                        m.stage_virtual_adapter("rows", snap).unwrap();
                        m.flush(&mut tree, &mut store).unwrap();
                    } else {
                        bin.as_mut()
                            .unwrap()
                            .set_virtual_adapter(&mut tree, &mut store, "rows", snap)
                            .unwrap();
                    }
                });
                tree.layout(layout());
                let (_, feedback) = fret_test::measure_allocations(|| {
                    if let Some(m) = &mut src {
                        m.flush(&mut tree, &mut store).unwrap();
                    }
                    if let Some(m) = &mut bin {
                        m.flush(&mut tree, &mut store).unwrap();
                    }
                });
                tree.layout(layout());
                if step > 10 {
                    assert_eq!(snapshot, 0);
                    allocations += scroll + snapshot + count + feedback;
                    drift = drift.max((tree.visual_bounds(anchor).unwrap().y - before).abs());
                }
            }
            if let Some(m) = &bin {
                assert_eq!(
                    m.lower_fault_count(),
                    0,
                    "{item} binary={binary} recorded unexpected lower faults: {:?}",
                    m.lower_faults()
                );
            }
            if let Some(bundle) = &src {
                assert_eq!(
                    bundle.lower_fault_count(),
                    0,
                    "{item} binary={binary} recorded unexpected lower faults: {:?}",
                    bundle.lower_faults()
                );
            }
            eprintln!("{item} binary={binary} {allocations} allocations, {drift}px upward drift");
            totals.push((allocations, drift));
        }
    }
    assert_eq!(totals, [(0, 0.); 6]);
}

#[test]
fn chroma_scrub_uses_real_units_in_live_cancel_fine_and_commit() {
    use fret_core::input::PointerButton;
    use fret_inspector::color::ColorPickerEvent;
    let source = r#"@fret(1)
import "@fret_ui/studio" as s
struct ChannelEdit { channel: s::ColorChannel, value: Number }
action edit(ChannelEdit) = "picker.edit"
export component Scene() {
    state opened: Bool = true
    col(w:100%,h:100%) {
        s::ColorPickerPopoverRoot(open <=> opened,hdr:true) {
            on channel_change(channel, value) => emit edit({channel:channel,value:value})
        }
    }
}"#;
    let mut ui = SceneBuilder::new(source, [760, 740]).mount();
    let controls = keyed(&ui, "color-picker-controls");
    let picker = ColorPicker::new_oklch(Color::from_linear(0.4, 0.2, 0.1, 1.)).unwrap();
    let mut controller = ui
        .with_mount(|tree, store, _, mount| {
            ColorPickerController::attach(tree, store, mount, controls, picker)
        })
        .unwrap()
        .unwrap();
    ui.pump_until_settled().unwrap();
    let input = only(
        &ui,
        Finder::Label("OKLCH C").and(Finder::Role(SemanticsRole::SpinButton)),
    );
    let handle = ui
        .with_mount(|_, _, base, _| {
            base.state(base.part_owner(input).unwrap().control())
                .unwrap()
                .part(fret_base::PartId("handle"))
                .unwrap()
        })
        .unwrap();
    let rect = ui.tree.visual_bounds(handle).unwrap();
    let start = [rect.x + rect.width / 2., rect.y + rect.height / 2.];
    let end = [start[0] + 10., start[1]];
    let drive = |ui: &mut FretTester, controller: &mut ColorPickerController, event| {
        ui.dispatch_raw(event);
        ui.with_mount(|tree, store, _, mount| {
            let batch = store.publish_frame(tree, [&mut *mount]).unwrap();
            for published in batch.actions() {
                assert!(
                    controller
                        .handle_studio_channel(tree, store, mount, published)
                        .unwrap()
                );
            }
        })
        .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        controller
            .drain_events()
            .filter_map(|event| match event {
                ColorPickerEvent::Edit(edit) => Some(edit.phase()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let initial = controller.picker().wide_view().oklch().c;
    for fine in [false, true] {
        ui.tree.set_input_modifiers(Modifiers {
            shift: fine,
            ..Default::default()
        });
        let mut phases = drive(
            &mut ui,
            &mut controller,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start),
        );
        phases.extend(drive(
            &mut ui,
            &mut controller,
            PointerPhase::Move([10., 0.]).at(PointerId::Mouse, end),
        ));
        let expected = initial + if fine { 0.01 } else { 0.1 };
        let actual = controller.picker().wide_view().oklch().c;
        assert!(
            (expected - actual).abs() < 1e-5,
            "{expected} {actual} {phases:?}"
        );
        if !fine {
            assert!(controller.picker().linear().b < 0.);
            assert_eq!(ui.store.evaluation_faults(), Default::default());
        }
        let terminal = if fine {
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, end)
        } else {
            InputEvent::PointerCancel {
                id: PointerId::Mouse,
            }
        };
        phases.extend(drive(&mut ui, &mut controller, terminal));
        assert!(
            phases.contains(&EditPhase::Begin) && phases.contains(&EditPhase::Live),
            "{phases:?}"
        );
        assert_eq!(
            phases.last().copied(),
            Some(if fine {
                EditPhase::Commit
            } else {
                EditPhase::Cancel
            })
        );
        assert!(
            (controller.picker().wide_view().oklch().c - if fine { expected } else { initial })
                .abs()
                < 1e-5
        );
    }
}

#[test]
fn controlled_log_details_update_by_key() {
    let mut ui = scene(
        r#"s::LogConsoleRoot(rows:[{id:9u64,message: opened ? "Before" : "After",detail:opened ? "Before detail" : "After detail"}],selected_entry:{entry:{id:9u64,message: opened ? "Before" : "After",detail:opened ? "Before detail" : "After detail"}},selected:9u64,details_open:true,view_height:320dp)"#,
    );
    required_text(&ui, "Before detail");
    let state = ui
        .mounted()
        .unwrap()
        .live_nodes()
        .find_map(|node| ui.mounted().unwrap().state_path(Some(node), "opened"))
        .unwrap();
    assert!(ui.store.set(state, false.into()));
    ui.pump_until_settled().unwrap();
    required_text(&ui, "After detail");
    assert!(find_plain_text(&ui.tree, "Before detail").is_none());
}

#[test]
fn embedded_palette_leaves_only_the_search_in_the_tab_order() {
    let mut ui = scene(
        r#"s::CommandPaletteRoot(open <=> opened,embedded:true,pages:["Materials"],commands:[{id:1u64,label:"Bake",shortcut:"Ctrl+K Ctrl+B"}]) { fill results { s::CommandPaletteOption(command:{id:1u64,label:"Bake",shortcut:"Ctrl+K Ctrl+B"},strokes:["Ctrl+K","Ctrl+B"]) } }"#,
    );
    let input = keyed(&ui, "studio_command_palette_search");
    let option = crate::package_fixtures::endpoint(&ui, "option");
    let cap = match ui.tree.shortcut_platform() {
        fret_core::ShortcutPlatform::MacOs => "⌃B",
        fret_core::ShortcutPlatform::Control => "Ctrl+B",
    };
    required_text(&ui, cap);
    assert_eq!(
        ui.tree
            .semantic_node(option)
            .unwrap()
            .description
            .as_deref(),
        Some("Ctrl+K Ctrl+B")
    );
    let back = only(
        &ui,
        Finder::Label("Previous page").and(Finder::Role(SemanticsRole::Button)),
    );
    ui.tree.set_focus(Some(input));
    craft_harness::modified_key_down(&mut ui, KeyCode::Tab, Modifiers::default());
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.focused(), Some(input));
    craft_harness::modified_key_down(
        &mut ui,
        KeyCode::Tab,
        Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.focused(), Some(back));
    craft_harness::modified_key_down(&mut ui, KeyCode::Tab, Modifiers::default());
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.focused(), Some(input));
}

#[test]
fn confirmed_color_suppresses_metrics_from_a_different_revision() {
    let source = r##"@fret(1)
import "@fret_ui/studio" as s
export component Scene() {
    state opened:Bool=true
    state confirmed:Color=#ff0000
    state draft:s::ColorPickerView={open:true,linear:#00ff00}
    state metrics:s::WideColorView={active:true,linear:#00ff00,wcag:9.0,apca:40.0}
    col(w:100%,h:100%) {
        s::ColorPickerPopoverRoot(open <=> opened, picker_view <=> draft, wide_view <=> metrics, confirmed_view:{linear:confirmed})
    }
}"##;
    let mut ui = SceneBuilder::new(source, [740, 760]).mount();
    let local = |name: &str| {
        ui.mounted()
            .unwrap()
            .live_nodes()
            .find_map(|node| ui.mounted().unwrap().state_path(Some(node), name))
            .unwrap()
    };
    let open = local("opened");
    let color = local("confirmed");
    let has_metrics = |ui: &FretTester| {
        ui.tree.node_ids().any(|n| {
            ui.tree.is_painted(n)
                && ui
                    .tree
                    .text_content(n)
                    .is_some_and(|s| s.as_str() == "WCAG 9.00:1")
        })
    };
    assert!(!has_metrics(&ui));
    for (path, value, visible) in [
        (color, Color::from_hex("#00ff00").unwrap().into(), true),
        (color, Color::from_hex("#0000ff").unwrap().into(), false),
        (open, false.into(), false),
        (color, Color::from_hex("#00ff00").unwrap().into(), false),
        (open, true.into(), true),
    ] {
        assert!(ui.store.set(path, value));
        ui.pump_until_settled().unwrap();
        assert_eq!(has_metrics(&ui), visible);
    }
}

#[test]
fn static_grid_multiple_range_and_readonly_confirmation() {
    let mut ui = scene(
        r#"s::AssetGridRoot(multiple:true,assets:[{id:1u64,label:"A"},{id:2u64,label:"B"},{id:3u64,label:"C"}])"#,
    );
    let mut options = crate::package_fixtures::endpoints(&ui, "option").collect::<Vec<_>>();
    options.sort_by_key(|&node| ui.tree.semantic_node(node).unwrap().position_in_set);
    for (index, ctrl, shift, count) in [
        (0, false, false, 1),
        (2, true, false, 2),
        (0, false, true, 3),
    ] {
        ui.click_with_options(&Finder::Id(options[index]), {
            let mut options = fret_test::ClickOptions::default();
            options.modifiers.ctrl = ctrl;
            options.modifiers.shift = shift;
            options
        })
        .unwrap();
        ui.pump_until_settled().unwrap();
        assert_eq!(
            options
                .iter()
                .filter(|&&n| ui.tree.pseudo_state(n).contains(PseudoState::SELECTED))
                .count(),
            count
        );
    }
    let mut veto = scene(
        r#"s::AssetGridRoot(selection:1u64,assets:[{id:1u64,label:"A"},{id:2u64,label:"B"}])"#,
    );
    let second = crate::package_fixtures::endpoints(&veto, "option")
        .find(|&n| veto.tree.semantic_node(n).unwrap().position_in_set == Some(2))
        .unwrap();
    veto.click(&Finder::Id(second), true).unwrap();
    veto.pump_until_settled().unwrap();
    assert!(
        !veto
            .tree
            .pseudo_state(second)
            .contains(PseudoState::SELECTED)
    );
}
