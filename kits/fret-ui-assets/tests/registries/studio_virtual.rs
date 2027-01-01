use std::{ops::Range, time::Duration};

use fret_core::{
    KeyCode, NodeId, UiAction,
    input::NavDirection,
    layout::{Direction, Length},
};
use fret_data::{
    DataStore, UiValue, ValueKey,
    patch::{
        EnvironmentScope, MountOptions, VirtualAdapterSnapshot, VirtualAdapters, VirtualItemKey,
        VirtualRowSize,
    },
};
use fret_test::{Finder, FretTester};

use crate::craft_harness::{
    APP_FONTS, SceneBuilder, capture_fixture, compile_scene, key_down, keyed, pin_fonts, record,
    required_bounds, required_text, set_fixture_locale, surface_environment,
};

const COUNT: usize = 1_000;
// The last key cannot round-trip through a double.
const FIRST: u64 = (1 << 53) + 2;
const LAST: u64 = FIRST + COUNT as u64 - 1;
const SOURCE: &str = "studio.rows";

fn snapshot(
    item: &str,
    extent: f32,
    revision: u64,
    visible: Range<usize>,
) -> VirtualAdapterSnapshot {
    let rows = (0..COUNT)
        .map(|index| {
            let key = FIRST + index as u64;
            let label = UiValue::from(format!("Row {index}"));
            let value = match item {
                "StudioDataTableRow" => record([
                    ("id", key.into()),
                    (
                        "cells",
                        UiValue::List(
                            [record([
                                ("id", 1u64.into()),
                                ("label", label),
                                ("width", UiValue::Length(Length::Px(240.0))),
                                ("numeric", false.into()),
                                ("sortable", false.into()),
                                ("sort_direction", 0u64.into()),
                            ])]
                            .into(),
                        ),
                    ),
                ]),
                "LogEntry" => record([
                    ("id", key.into()),
                    ("message", label),
                    ("level", 0u64.into()),
                    ("level_label", UiValue::Null),
                    ("time", "12:00".into()),
                    ("detail", format!("Detail {index}").into()),
                    ("repeats", 2.into()),
                ]),
                "VirtualLogEntry" => record([
                    (
                        "entry",
                        record([
                            ("id", key.into()),
                            ("message", label),
                            ("level", 0u64.into()),
                            ("level_label", UiValue::Null),
                            ("time", "12:00".into()),
                            ("detail", format!("Detail {index}").into()),
                            ("repeats", 2.into()),
                        ]),
                    ),
                    (
                        "metadata",
                        record([
                            ("category", format!("Channel {index}").into()),
                            ("icon_name", "file".into()),
                            (
                                "stack_trace",
                                format!("Trace {index} revision {revision}").into(),
                            ),
                        ]),
                    ),
                ]),
                "CommandItem" => record([
                    ("id", key.into()),
                    ("label", label),
                    ("disabled", false.into()),
                    ("shortcut", "Ctrl+K".into()),
                    ("icon", UiValue::Null),
                    ("keywords", UiValue::Null),
                    ("always_visible", false.into()),
                    ("has_submenu", false.into()),
                ]),
                "DevToolsNode" => record([
                    ("id", key.into()),
                    ("label", label),
                    ("indent", UiValue::Length(Length::Px(0.0))),
                    ("branch", false.into()),
                    ("expanded", false.into()),
                    ("selected", false.into()),
                ]),
                "DevToolsStorePath" => record([
                    ("id", key.into()),
                    ("label", label),
                    ("can_edit", false.into()),
                    ("redacted", false.into()),
                    ("disabled", false.into()),
                ]),
                "AssetPickerItem" => record([
                    ("id", key.into()),
                    ("label", label),
                    ("disabled", false.into()),
                ]),
                _ => panic!("unknown adapter type {item}"),
            };
            (ValueKey::U64(key), value)
        })
        .collect();
    VirtualAdapterSnapshot::new(1, revision, rows, visible, VirtualRowSize::Fixed(extent)).unwrap()
}

fn mount(item: &str, body: &str, extent: f32) -> FretTester {
    mount_snapshot(item, body, snapshot(item, extent, 1, 0..24), 1.0)
}

fn mount_snapshot(
    item: &str,
    body: &str,
    initial: VirtualAdapterSnapshot,
    scale: f32,
) -> FretTester {
    let source = format!(
        r#"@fret(1)
import "@fret_ui/studio"
extern readonly window: VirtualAdapter<{item}> = "studio.rows"
action picked(RowKey) = "studio.picked"
export component Scene() {{
    state show: Bool = true
    col(w: 900dp, h: 640dp, bg: $StudioTokens.surface.panel) {{
        {body}
    }}
}}
"#
    );
    let module = compile_scene(&source, item);
    let mut store = DataStore::new();
    set_fixture_locale(&mut store, Direction::Ltr);
    let mut adapters = VirtualAdapters::default();
    adapters.insert(SOURCE, initial).unwrap();
    let size = [900.0, 640.0];
    let environment = surface_environment(size)
        .with_font_scale(scale)
        .with(|env| env.reduced_motion = Some(true));
    let mut ui = FretTester::mount_compiled(
        module,
        "Scene",
        size.into(),
        store,
        MountOptions::default().with(|options| {
            options.environment = EnvironmentScope::Initial(environment);
            options.virtual_adapters = Some(adapters);
            options.track_changes = true;
        }),
    )
    .unwrap();
    pin_fonts(&mut ui, APP_FONTS);
    ui.set_environment(environment);
    ui.set_screen_overlay(true);
    ui.pump_until_settled().unwrap();
    ui
}

fn realized(ui: &FretTester, expected: u64, capacity: usize) -> NodeId {
    let mount = ui.mounted().unwrap();
    let rows: Vec<_> = mount
        .live_nodes()
        .filter_map(|node| {
            let VirtualItemKey::Row(ValueKey::U64(id)) = mount.virtual_item_key(&ui.tree, node)?
            else {
                return None;
            };
            Some((*id, node))
        })
        .collect();
    assert!((1..=capacity).contains(&rows.len()), "{rows:?}");
    let offscreen = if expected != LAST { LAST } else { FIRST };
    assert!(!rows.iter().any(|(id, _)| *id == offscreen));
    rows.into_iter().find(|(id, _)| *id == expected).unwrap().1
}

fn replay(item: &str, body: &str, extent: f32, capacity: usize) {
    let mut ui = mount(item, body, extent);
    let first = realized(&ui, FIRST, capacity);
    let viewport = ui.tree.parent(first).unwrap();
    assert_eq!(
        ui.mounted().unwrap().virtual_row_budget(viewport, SOURCE),
        Some((capacity, 4))
    );
    let bottom = ui.tree.scroll_limit(viewport)[1];
    assert!(bottom > extent * 900.0, "{item} scroll limit {bottom}");
    assert!(ui.tree.set_scroll_offset(viewport, [0.0, bottom]));
    let page = (ui.tree.bounds(viewport).unwrap().height / extent).ceil() as usize;
    ui.with_mount(|_, _, _, mount| {
        mount
            .stage_virtual_adapter(SOURCE, snapshot(item, extent, 2, COUNT - page..COUNT))
            .unwrap();
    })
    .unwrap();
    ui.pump_until_settled().unwrap();
    // A focused collection may reveal its new active descendant during publication.
    if ui.tree.scroll_offset(viewport)[1] < bottom {
        assert!(ui.tree.set_scroll_offset(viewport, [0.0, bottom]));
        ui.pump_until_settled().unwrap();
    }
    let last = realized(&ui, LAST, capacity);
    required_text(&ui, "Row 999");
    capture_fixture(&mut ui, &format!("studio-virtual-{item}.png"));
    ui.take_output();
    ui.click(&Finder::Id(last), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let output = ui.take_output();
    let selected: Vec<_> = output
        .actions()
        .iter()
        .filter_map(|event| match event {
            UiAction::Trigger {
                action, payload, ..
            } if ui.store.action_interner().resolve(*action) == Some("studio.picked") => {
                Some(payload.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        selected,
        [Some(UiValue::U64(LAST))],
        "{:?}",
        output.actions()
    );
    if item == "LogEntry" {
        ui.pump_until_settled().unwrap();
        required_text(&ui, "Detail 999");
    }
}

#[test]
fn command_palette_recycles_commands() {
    replay(
        "CommandItem",
        "CommandPalette(open <=> show, virtualized: true, adapter: window) { on select(id) => emit picked(id) }",
        24.0,
        64,
    );
}

#[test]
fn table_recycles_rows() {
    replay(
        "StudioDataTableRow",
        "DataTable(adapter: window, row_height: 32dp) { on select(id) => emit picked(id) }",
        32.0,
        128,
    );
}

#[test]
fn asset_picker_recycles_options() {
    replay(
        "AssetPickerItem",
        "AssetPickerPopover(open: true, adapter: window) { on pick(id) => emit picked(id) }",
        28.4,
        64,
    );
}

#[test]
fn console_recycles_entries() {
    replay(
        "LogEntry",
        "LogConsole(adapter: window, compact: true) { on select(id) => emit picked(id) }",
        24.0,
        128,
    );
}

#[test]
fn devtools_recycles_elements() {
    replay(
        "DevToolsNode",
        "DevTools(elements_adapter: window) { on select_element(id) => emit picked(id) }",
        24.0,
        128,
    );
}

#[test]
fn devtools_recycles_store_paths() {
    replay(
        "DevToolsStorePath",
        "DevTools(view: 3u64, store_paths_adapter: window) { on select_path(id) => emit picked(id) }",
        24.0,
        128,
    );
}

#[test]
fn workbench_outliner_defaults_to_a_bounded_tree_pool() {
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import { WorkbenchOutliner } from "@fret_ui/studio"
export component Scene() {
    col(w: 480dp, h: 320dp) { WorkbenchOutliner() }
}
"#,
        [480, 320],
    )
    .mount();
    let outline = keyed(&ui, "outline");
    let control = ui.base.control(outline).unwrap();
    ui.with_mount(|tree, store, base, _| {
        let rows = (0..COUNT)
            .map(|index| {
                fret_base::TreeRow::new_typed(FIRST + index as u64, format!("Row {index}"))
            })
            .collect::<Vec<_>>();
        base.set_tree_view_rows_by_key(tree, store, control, rows)
            .unwrap();
    })
    .unwrap();
    ui.pump_until_settled().unwrap();
    let view = ui.base.tree_view(control).unwrap();
    assert_eq!(view.visible_typed_keys().len(), COUNT);
    assert!((1..=160).contains(&view.resident_slots()));
    assert!(view.row_node_by_key(&FIRST.into()).is_some());
    assert!(view.row_node_by_key(&LAST.into()).is_none());
    let viewport = keyed(&ui, "rows");
    let bottom = ui.tree.scroll_limit(viewport)[1];
    assert!(bottom > 0.0 && ui.tree.set_scroll_offset(viewport, [0.0, bottom]));
    ui.pump_until_settled().unwrap();
    let view = ui.base.tree_view(control).unwrap();
    assert!((1..=160).contains(&view.resident_slots()));
    assert!(view.row_node_by_key(&LAST.into()).is_some());
}

const PALETTE: &str = "CommandPalette(open <=> show, virtualized: true, adapter: window)";
const PICKER: &str = "AssetPickerPopover(open: true, adapter: window)";

fn publish(ui: &mut FretTester, next: VirtualAdapterSnapshot) {
    ui.with_mount(|_, _, _, mount| mount.stage_virtual_adapter(SOURCE, next).unwrap())
        .unwrap();
    ui.pump_until_settled().unwrap();
}

#[test]
fn keyboard_reveals_the_full_ordered_collection() {
    for (item, body, extent, owner_key) in [
        (
            "CommandItem",
            PALETTE,
            24.0,
            "studio_command_palette_search",
        ),
        ("AssetPickerItem", PICKER, 28.4, "asset_picker_results"),
    ] {
        let mut ui = mount(item, body, extent);
        let owner = keyed(&ui, owner_key);
        let id = ui
            .base
            .control(owner)
            .or_else(|| ui.base.part_owner(owner).map(|part| part.control()))
            .unwrap();
        let items = (0..COUNT)
            .map(|index| {
                fret_base::CollectionItem::new_typed(FIRST + index as u64, format!("Row {index}"))
            })
            .collect();
        assert!(
            ui.base.set_collection_items_by_key(&mut ui.tree, id, items),
            "{item}"
        );
        ui.pump_until_settled().unwrap();
        assert_eq!(ui.tree.focused(), Some(owner), "{item}");
        let viewport = ui.tree.parent(realized(&ui, FIRST, 64)).unwrap();
        let mut revision = 1;
        let active = |ui: &FretTester| {
            let node = ui
                .tree
                .semantic_node(owner)
                .unwrap()
                .active_descendant
                .unwrap_or_else(|| {
                    panic!(
                        "{item}: missing highlight, {:?}",
                        ui.base.collection(id).unwrap().highlighted_row_key()
                    )
                });
            let semantics = ui.tree.semantic_node(node).unwrap();
            assert_eq!(semantics.size_of_set, Some(COUNT));
            let index = semantics.position_in_set.unwrap() - 1;
            assert_eq!(
                ui.mounted().unwrap().virtual_item_key(&ui.tree, node),
                Some(&VirtualItemKey::Row(ValueKey::U64(FIRST + index as u64)))
            );
            index
        };
        assert_eq!(active(&ui), 0);
        for key in [
            KeyCode::Arrow(NavDirection::Down),
            KeyCode::PageDown,
            KeyCode::End,
        ] {
            let before = active(&ui);
            key_down(&mut ui, key.clone());
            ui.pump(Duration::ZERO).unwrap();
            let collection = ui.base.collection(id).unwrap();
            if let Some(target) = collection.pending_focus_index(&ui.tree) {
                assert_eq!(
                    collection.pending_reveal_row_key(&ui.tree),
                    Some(&(FIRST + target as u64).into())
                );
                let page = (ui.tree.bounds(viewport).unwrap().height / extent).ceil() as usize;
                let start = target.min(COUNT - page);
                revision += 1;
                let _ = ui
                    .tree
                    .set_scroll_offset(viewport, [0.0, start as f32 * extent]);
                publish(
                    &mut ui,
                    snapshot(item, extent, revision, start..start + page),
                );
                assert_eq!(
                    ui.base
                        .collection(id)
                        .unwrap()
                        .pending_focus_index(&ui.tree),
                    None
                );
            }
            let after = active(&ui);
            match key {
                KeyCode::End => assert_eq!(after, COUNT - 1, "{item}"),
                KeyCode::PageDown => assert!(after > before + 1, "{item}"),
                _ => assert_eq!(after, before + 1, "{item}"),
            }
        }
        assert!(revision > 1);
        required_text(&ui, "Row 999");
    }
}

#[test]
fn palette_thumb_drags_the_native_virtual_viewport() {
    let mut ui = mount("CommandItem", PALETTE, 24.0);
    let viewport = ui.tree.parent(realized(&ui, FIRST, 64)).unwrap();
    let thumb = keyed(&ui, "studio_scroll_area_thumb");
    let height = required_bounds(&ui, viewport).height;
    ui.drag(&Finder::Id(thumb), [0.0, height], true).unwrap();
    ui.pump_until_settled().unwrap();
    let limit = ui.tree.scroll_limit(viewport)[1];
    assert!(limit > 23_000.0);
    assert!((ui.tree.scroll_offset(viewport)[1] - limit).abs() < 1.0);
    publish(&mut ui, snapshot("CommandItem", 24.0, 2, COUNT - 8..COUNT));
    required_text(&ui, "Row 999");
}

#[test]
fn empty_adapters_publish_status_without_an_explicit_empty_flag() {
    for (item, body, label) in [
        ("AssetPickerItem", PICKER, "No matching assets"),
        (
            "StudioDataTableRow",
            "DataTable(adapter: window)",
            "No entries",
        ),
        ("LogEntry", "LogConsole(adapter: window)", "No entries"),
    ] {
        let empty =
            VirtualAdapterSnapshot::new(1, 1, vec![], 0..0, VirtualRowSize::Fixed(32.0)).unwrap();
        let ui = mount_snapshot(item, body, empty, 1.0);
        required_text(&ui, label);
        if item == "AssetPickerItem" {
            assert_ne!(ui.tree.focused(), Some(keyed(&ui, "asset_picker_results")));
        }
    }
}

#[test]
fn virtual_picker_preserves_results_overrides() {
    let ui = mount(
        "AssetPickerItem",
        &format!("{PICKER} {{ override part results {{ opacity: 0.75 }} }}"),
        28.4,
    );
    let root = keyed(&ui, "asset_picker_results");
    let mount = ui.mounted().unwrap();
    let results = ui
        .tree
        .children(root)
        .iter()
        .copied()
        .find(|&node| mount.part(node) == Some("content"))
        .expect("picker results viewport");
    assert_eq!(ui.tree.style(results).unwrap().opacity, 0.75);
}

#[test]
fn virtual_table_reserves_scaled_line_height_even_for_fixed_rows() {
    let ui = mount_snapshot(
        "StudioDataTableRow",
        "DataTable(adapter: window, row_height: 24dp)",
        snapshot("StudioDataTableRow", 24.0, 1, 0..5),
        2.0,
    );
    let row = required_bounds(&ui, realized(&ui, FIRST, 128));
    let first = required_bounds(&ui, required_text(&ui, "Row 0"));
    let next = required_bounds(&ui, required_text(&ui, "Row 1"));
    assert!(row.height >= 34.0, "{row:?}");
    assert!(first.y >= row.y - 0.5 && first.y + first.height <= row.y + row.height + 0.5);
    assert!(next.y >= first.y + first.height);
    assert!((next.y - first.y - row.height).abs() <= 1.0);
}

#[test]
fn filtered_log_details_follow_confirmed_selection_and_revisions() {
    let body = format!(
        r#"LogConsole(virtual_rows: window, compact: true, selected: {FIRST}u64,
        details_open: true, metadata: [{{ category: "Excluded", stack_trace: "Wrong trace" }}])"#
    );
    let mut ui = mount("VirtualLogEntry", &body, 24.0);
    required_text(&ui, "Channel 0");
    required_text(&ui, "Trace 0 revision 1");
    let second = realized(&ui, FIRST + 1, 128);
    ui.click(&Finder::Id(second), true).unwrap();
    ui.pump_until_settled().unwrap();
    required_text(&ui, "Detail 0");
    required_text(&ui, "Trace 0 revision 1");
    publish(&mut ui, snapshot("VirtualLogEntry", 24.0, 2, 0..24));
    required_text(&ui, "Trace 0 revision 2");
}

#[test]
fn devtools_store_paths_accept_inline_growth_past_one_page() {
    let source = r#"@fret(1)
import "@fret_ui/studio"
extern readonly paths: List<DevToolsStorePath>
export component Scene() {
    col(w: 900dp, h: 640dp) { DevTools(view: 3u64, store_paths: paths) }
}
"#;
    let rows = snapshot("DevToolsStorePath", 24.0, 1, 0..24);
    let paths = |count| {
        UiValue::List(
            (0..count)
                .map(|index| rows.row_at(index).unwrap().clone())
                .collect(),
        )
    };
    for count in [128, 129] {
        let mut store = DataStore::new();
        let path = store.path("paths");
        assert!(store.set(path, paths(count)));
        let mut ui = SceneBuilder::new(source, [900, 640]).store(store).mount();
        if count == 128 {
            assert!(ui.store.set(path, paths(129)));
            ui.pump_until_settled().unwrap();
        }
        assert!(crate::craft_harness::find_plain_text(&ui.tree, "Row 128").is_some());
    }
}

#[test]
fn tree_outliner_variable_row_height_wraps_long_labels_at_2x_text_scale() {
    let source = r#"@fret(1)
import { TreeOutliner, StudioTokens, studio_dark } from "@fret_ui/studio"

export component Scene() {
    col(w: 220dp, h: 320dp, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        TreeOutliner(
            key: "outliner",
            label: "Scene Hierarchy",
            view_height: 260dp,
            variable_row_height: true,
        )
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [220, 320])
        .font_scale(2.0)
        .mount();
    let outline = keyed(&ui, "outline");
    ui.with_mount(|tree, store, base, _| {
        let id = base.control(outline).unwrap();
        let rows = vec![
            fret_base::TreeRow::new_typed(1u64, "Short"),
            fret_base::TreeRow::new_typed(
                2u64,
                "EnvironmentLightingDeferredShadowCascadeVolumeControllerLongName.asset",
            ),
            fret_base::TreeRow::new_typed(3u64, "TailNode"),
        ];
        base.set_tree_view_rows_by_key(tree, store, id, rows)
            .unwrap();
    })
    .unwrap();
    ui.pump_until_settled().unwrap();

    let id = ui.base.control(outline).unwrap();
    let view = ui.base.tree_view(id).unwrap();
    let short_row = view
        .row_node_by_key(&fret_base::RowKey::from(1u64))
        .unwrap();
    let long_row = view
        .row_node_by_key(&fret_base::RowKey::from(2u64))
        .unwrap();
    let tail_row = view
        .row_node_by_key(&fret_base::RowKey::from(3u64))
        .unwrap();
    let short_bounds = required_bounds(&ui, short_row);
    let long_bounds = required_bounds(&ui, long_row);
    let tail_bounds = required_bounds(&ui, tail_row);
    assert!(
        long_bounds.height > short_bounds.height * 1.6,
        "expected built-in OutlinerPoolRow to wrap long label at 2x text scale: short={short_bounds:?} long={long_bounds:?}"
    );
    assert!(
        tail_bounds.y >= long_bounds.y + long_bounds.height - 0.5,
        "tail row must sit below wrapped long row without overlap: long={long_bounds:?} tail={tail_bounds:?}"
    );
}

#[test]
fn studio_data_table_forwards_wrap_cells_to_inline_rows() {
    let source = r#"@fret(1)
import { DataTable, StudioDataTableColumn, StudioDataTableRow, StudioTokens, studio_dark } from "@fret_ui/studio"

export component Scene() {
    let cols: List<StudioDataTableColumn> = [
        { id: 1u64, label: "Name", width: 120dp },
    ]
    let short_rows: List<StudioDataTableRow> = [
        { id: 1u64, cells: [{ id: 1u64, label: "Short", width: 120dp }] },
        { id: 2u64, cells: [{ id: 1u64, label: "A very long cell label that must wrap onto multiple lines inside inline Studio DataTable rows", width: 120dp }] },
    ]
    col(w: 200dp, h: 320dp, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        DataTable(
            key: "inline_wrapped",
            label: "Wrapped Inline Table",
            viewport_height: 260dp,
            columns: cols,
            rows: short_rows,
            wrap_cells: true,
        )
    }
}
"#;
    let ui = SceneBuilder::new(source, [200, 320]).mount();
    let short_text = required_text(&ui, "Short");
    let long_text = required_text(
        &ui,
        "A very long cell label that must wrap onto multiple lines inside inline Studio DataTable rows",
    );
    let short_b = required_bounds(&ui, short_text);
    let long_b = required_bounds(&ui, long_text);
    assert!(
        long_b.height > short_b.height * 2.0,
        "expected Studio DataTable inline row to wrap when wrap_cells: true, short={short_b:?} long={long_b:?}"
    );
}
