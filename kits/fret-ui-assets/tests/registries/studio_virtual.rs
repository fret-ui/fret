use std::{ops::Range, time::Duration};

use fret_core::{
    NodeId, UiAction,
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
    APP_FONTS, SceneBuilder, capture_fixture, compile_scene, keyed, pin_fonts, record,
    required_text, set_fixture_locale, surface_environment,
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
                "CommandItem" => record([
                    ("id", key.into()),
                    ("label", label),
                    ("disabled", false.into()),
                    ("shortcut", "Ctrl+K".into()),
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
    adapters
        .insert(SOURCE, snapshot(item, extent, 1, 0..24))
        .unwrap();
    let size = [900.0, 640.0];
    let environment = surface_environment(size).with(|env| env.reduced_motion = Some(true));
    let mut ui = FretTester::mount_compiled(
        module,
        "Scene",
        size.into(),
        store,
        MountOptions {
            environment: EnvironmentScope::Initial(environment),
            virtual_adapters: Some(adapters),
            track_changes: true,
            ..MountOptions::default()
        },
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
    let offscreen = if expected == FIRST { LAST } else { FIRST };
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
            .set_virtual_adapter(SOURCE, snapshot(item, extent, 2, COUNT - page..COUNT))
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
        .actions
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
    assert_eq!(selected, [Some(UiValue::U64(LAST))], "{:?}", output.actions);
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
