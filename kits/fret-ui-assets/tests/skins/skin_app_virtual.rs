use std::{ops::Range, sync::Arc};

use fret_base::{
    AUTOCOMPLETE_OPTIONS_ADAPTER, BaseRuntime, COMBOBOX_OPTIONS_ADAPTER,
    COMMAND_PALETTE_OPTIONS_ADAPTER, CONTROL_TAGS, CollectionItem, ControlId, PartId, RowKey,
    SELECT_OPTIONS_ADAPTER,
};
use fret_core::{
    InputEvent, NavDirection, NodeId, UiTree,
    input::{KeyCode, KeyStroke},
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiBlueprint, UiValue, ValueKey,
    patch::{
        EnvironmentScope, MountOptions, VirtualAdapterError, VirtualAdapterSnapshot,
        VirtualAdapters, VirtualAxis, VirtualAxisSize, VirtualAxisWindow, VirtualItemKey,
        VirtualKeyOracle, VirtualRevision, VirtualRowSize, VirtualWindowItem,
        VirtualWindowSnapshot,
    },
    runtime::MountedBundle,
};
use fret_test::FretTester;
use fret_tooling::{
    DocumentIndex, catalog::TagScope, check_blueprint, source_diagnostics,
    standard_descriptor_catalog,
};
use fret_ui_assets::BuiltinAssetProvider;

use super::common::record;

const STORY: &str = "@fret_ui/stories/src/app/virtual_collections.fret";
const ROW_COUNT: usize = 1_000;
const KEY_BASE: u64 = 1 << 53;
const OVERSCAN: usize = 4;

struct Specimen {
    adapter: &'static str,
    tag: &'static str,
    opener: &'static str,
    owner: &'static str,
    selection: &'static str,
}

const SPECIMENS: [Specimen; 4] = [
    Specimen {
        adapter: COMBOBOX_OPTIONS_ADAPTER,
        tag: "combobox",
        opener: "trigger",
        owner: "input",
        selection: "project",
    },
    Specimen {
        adapter: AUTOCOMPLETE_OPTIONS_ADAPTER,
        tag: "autocomplete",
        opener: "input",
        owner: "input",
        selection: "search",
    },
    Specimen {
        adapter: SELECT_OPTIONS_ADAPTER,
        tag: "select",
        opener: "trigger",
        owner: "trigger",
        selection: "workspace",
    },
    Specimen {
        adapter: COMMAND_PALETTE_OPTIONS_ADAPTER,
        tag: "command_palette",
        opener: "trigger",
        owner: "input",
        selection: "command",
    },
];

#[derive(Debug)]
struct Keys(VirtualRevision);

impl VirtualKeyOracle for Keys {
    fn revision(&self) -> VirtualRevision {
        self.0
    }

    fn key_at(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        index: usize,
    ) -> Result<Option<ValueKey>, VirtualAdapterError> {
        assert_eq!((revision, axis), (self.0, VirtualAxis::Row));
        Ok((index < ROW_COUNT).then(|| ValueKey::U64(key(index))))
    }

    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError> {
        assert_eq!((revision, axis), (self.0, VirtualAxis::Row));
        let ValueKey::U64(key) = *key else {
            return Ok(None);
        };
        Ok(key
            .checked_sub(KEY_BASE)
            .filter(|&index| index < ROW_COUNT as u64)
            .map(|index| index as usize))
    }
}

fn key(index: usize) -> u64 {
    KEY_BASE + index as u64
}

fn label(index: usize) -> String {
    format!("Project {index:04}")
}

fn window(
    specimen: &Specimen,
    revision: u64,
    visible: Range<usize>,
    pin_payloads: &[usize],
) -> VirtualWindowSnapshot {
    let revision = VirtualRevision {
        generation: 1,
        revision,
    };
    let admitted = visible.start.saturating_sub(OVERSCAN)..(visible.end + OVERSCAN).min(ROW_COUNT);
    let items = admitted.chain(pin_payloads.iter().copied()).map(|row| {
        let common = [
            ("id", UiValue::U64(key(row))),
            ("label", label(row).into()),
            ("disabled", UiValue::Bool(row == 1)),
        ];
        let value = if specimen.tag == "command_palette" {
            let [id, label, disabled] = common;
            record([
                id,
                label,
                disabled,
                ("shortcut", "Ctrl+P".into()),
                ("detail", UiValue::Null),
                ("disabled_reason", UiValue::Null),
                ("icon", UiValue::Null),
                ("keywords", UiValue::Null),
                ("always_visible", UiValue::Bool(false)),
                ("has_submenu", UiValue::Bool(false)),
            ])
        } else {
            record(common)
        };
        VirtualWindowItem {
            row,
            column: None,
            value,
            fields: vec![],
        }
    });
    VirtualWindowSnapshot::new(
        revision,
        Arc::new(Keys(revision)),
        VirtualAxisWindow {
            count: ROW_COUNT,
            visible,
            sticky: vec![],
            pinned: vec![],
            sizes: VirtualAxisSize::Fixed(28.0),
        },
        None,
        items,
    )
    .unwrap()
}

struct Scene {
    tree: UiTree,
    store: DataStore,
    base: BaseRuntime,
    mount: MountedBundle,
    viewport: ViewportMetrics,
}

impl Scene {
    fn new(blueprint: &UiBlueprint, virtualized: bool) -> Self {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut base = BaseRuntime::default();
        let mut adapters = VirtualAdapters::default();
        if virtualized {
            let enabled = store.path("virtual_collections.enabled");
            assert!(store.set(enabled, true.into()));
            for specimen in &SPECIMENS {
                adapters
                    .insert(specimen.adapter, window(specimen, 1, 0..4, &[]))
                    .unwrap();
            }
        }
        let viewport = ViewportMetrics::new([480.0, 420.0]);
        let mount = blueprint
            .clone()
            .compile(CONTROL_TAGS)
            .unwrap()
            .mount_with_virtual_adapters(
                &mut tree,
                &mut store,
                "Story",
                MountOptions {
                    track_changes: true,
                    environment: EnvironmentScope::Initial(SurfaceEnvironment::new(
                        viewport, 1.0, 1.0,
                    )),
                    ..Default::default()
                },
                adapters,
            )
            .unwrap();
        base.attach(&mut tree, &mut store, &mount).unwrap();
        let mut scene = Self {
            tree,
            store,
            base,
            mount,
            viewport,
        };
        scene.settle();
        scene
    }

    fn part(&self, specimen: &Specimen, name: &'static str) -> NodeId {
        self.base
            .state(self.control(specimen))
            .unwrap()
            .part(PartId(name))
            .unwrap_or_else(|| panic!("missing {} {name} part", specimen.tag))
    }

    fn settle(&mut self) {
        let _ = self
            .store
            .publish_frame(&mut self.tree, [&mut self.mount])
            .unwrap();
        self.base
            .flush(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
        self.tree.layout(LayoutPass::new(self.viewport));
        self.base.sync_layout(&mut self.tree);
        self.tree.layout(LayoutPass::new(self.viewport));
    }

    fn press(&mut self, key: KeyCode) {
        let stroke = KeyStroke::logical(key, Default::default());
        for event in [
            InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false,
            },
            InputEvent::KeyUp { stroke },
        ] {
            self.base.dispatch(
                &mut self.tree,
                &mut self.store,
                self.mount.root(),
                event,
                Default::default(),
            );
        }
        self.settle();
    }

    fn open(&mut self, specimen: &Specimen) -> NodeId {
        let opener = self.part(specimen, specimen.opener);
        assert!(self.tree.set_focus_in(self.mount.root(), opener));
        self.press(if specimen.adapter == AUTOCOMPLETE_OPTIONS_ADAPTER {
            KeyCode::Arrow(NavDirection::Down)
        } else {
            KeyCode::Enter
        });
        let owner = self.part(specimen, specimen.owner);
        assert_eq!(self.tree.focused(), Some(owner), "{}", specimen.adapter);
        owner
    }

    fn control(&self, specimen: &Specimen) -> ControlId {
        let nodes = self
            .mount
            .live_nodes()
            .filter(|&node| self.mount.tag(node) == Some(specimen.tag));
        let controls: Vec<_> = nodes.filter_map(|node| self.base.control(node)).collect();
        let &[control] = controls.as_slice() else {
            panic!("expected one {} control, got {controls:?}", specimen.tag);
        };
        control
    }

    fn active_row(&self, owner: NodeId) -> NodeId {
        self.tree
            .semantic_node(owner)
            .unwrap()
            .active_descendant
            .unwrap()
    }

    fn selection(&self, specimen: &Specimen) -> &UiValue {
        let path = self.mount.state_path(None, specimen.selection).unwrap();
        self.store.get(path).unwrap()
    }

    fn virtual_rows(&self, id: ControlId) -> usize {
        self.base
            .state(id)
            .unwrap()
            .parts()
            .iter()
            .filter(|part| {
                self.mount
                    .virtual_row_lease(&self.tree, part.node)
                    .is_some()
            })
            .count()
    }
}

fn load(uri: &str) -> UiBlueprint {
    crate::package_fixtures::load(uri)
}

#[test]
fn app_collections_reveal_and_commit_a_key_outside_the_window() {
    let blueprint = load(STORY);
    for specimen in &SPECIMENS {
        let mut scene = Scene::new(&blueprint, true);
        let id = scene.control(specimen);
        assert_eq!(scene.virtual_rows(id), 4 + OVERSCAN, "{}", specimen.adapter);
        assert!(
            scene.base.set_collection_items_by_key(
                &mut scene.tree,
                id,
                (0..ROW_COUNT)
                    .map(|index| {
                        let mut item =
                            CollectionItem::new_typed(RowKey::from(key(index)), label(index));
                        item.disabled = index == 1;
                        item
                    })
                    .collect(),
            )
        );

        let owner = scene.open(specimen);
        let first = scene.active_row(owner);
        let first_key = VirtualItemKey::Row(ValueKey::U64(key(0)));
        assert_eq!(
            scene.mount.virtual_item_key(&scene.tree, first),
            Some(&first_key)
        );
        let first_occupant = scene.mount.virtual_row_lease(&scene.tree, first).unwrap();
        let pin = scene
            .mount
            .lease_virtual_key(specimen.adapter, first_key.clone())
            .unwrap()
            .unwrap();

        scene.press(KeyCode::Arrow(NavDirection::Down));
        let active_key = VirtualItemKey::Row(ValueKey::U64(key(2)));
        assert_eq!(
            scene
                .mount
                .virtual_item_key(&scene.tree, scene.active_row(owner)),
            Some(&active_key)
        );
        let target = ROW_COUNT - 1;
        let target_key = RowKey::from(key(target));
        if specimen.adapter == SELECT_OPTIONS_ADAPTER {
            scene.press(KeyCode::End);
        } else {
            assert!(
                scene.base.focus_collection_item_by_key(
                    &mut scene.tree,
                    scene.mount.root(),
                    id,
                    &target_key,
                    fret_core::SeatId::PRIMARY,
                ),
                "{}",
                specimen.adapter
            );
            scene.settle();
        }
        let collection = scene.base.collection(id).unwrap();
        assert_eq!(
            collection.pending_focus_index(&scene.tree),
            Some(target),
            "{}",
            specimen.adapter
        );
        assert_eq!(
            collection.pending_reveal_row_key(&scene.tree),
            Some(&target_key)
        );
        let before_reveal = scene.selection(specimen).clone();
        scene.press(KeyCode::Enter);
        assert_eq!(scene.selection(specimen), &before_reveal);

        let tail = target - 7..ROW_COUNT;
        assert!(
            scene
                .base
                .stage_collection_window(
                    &scene.tree,
                    &mut scene.mount,
                    id,
                    specimen.adapter,
                    window(specimen, 2, tail, &[0, 2]).with_persisted_keys([pin.clone()]),
                )
                .unwrap()
        );
        scene.settle();
        let viewport = scene.tree.parent(scene.active_row(owner)).unwrap();
        let snapshot = scene
            .mount
            .virtual_viewport_snapshot(viewport)
            .unwrap()
            .as_window()
            .unwrap();
        assert!(snapshot.persisted_keys().any(|key| key == &first_key));
        assert_eq!(
            scene
                .mount
                .resolve_virtual_key_lease(specimen.adapter, &pin)
                .unwrap(),
            Some((0, None))
        );
        assert!(
            scene
                .mount
                .accepts_virtual_row_lease(&scene.tree, first_occupant)
        );
        assert!((9 + OVERSCAN..=10 + OVERSCAN).contains(&scene.virtual_rows(id)));
        assert_eq!(
            scene
                .base
                .collection(id)
                .unwrap()
                .pending_focus_index(&scene.tree),
            None
        );
        assert_eq!(scene.tree.focused(), Some(owner));
        assert_eq!(
            scene
                .mount
                .virtual_item_key(&scene.tree, scene.active_row(owner)),
            Some(&VirtualItemKey::Row(ValueKey::U64(key(target)))),
        );
        scene.press(KeyCode::Enter);
        assert_eq!(
            scene.selection(specimen),
            &UiValue::U64(key(target)),
            "{}",
            specimen.adapter
        );
    }
}

#[test]
fn native_virtual_combobox_keeps_an_unversioned_window_selectable() {
    let mut scene = Scene::new(&load(STORY), true);
    let specimen = &SPECIMENS[0];
    assert_eq!(specimen.adapter, COMBOBOX_OPTIONS_ADAPTER);
    let id = scene.control(specimen);
    assert!(
        scene.base.set_collection_items_by_key(
            &mut scene.tree,
            id,
            (0..ROW_COUNT)
                .map(|index| CollectionItem::new_typed(RowKey::from(key(index)), label(index)))
                .collect()
        )
    );
    let owner = scene.open(specimen);
    let combo = scene.base.collection(id).unwrap();
    assert!(!combo.loading() && !combo.results_error());
    assert_eq!(combo.results_revision(), None);
    assert!(scene.virtual_rows(id) > 0);
    scene.press(KeyCode::Arrow(NavDirection::Down));
    let active = scene.active_row(owner);
    assert!(scene.tree.is_painted(active));
    // Row one is disabled in the adapter even though the backing model allows it.
    assert_eq!(
        scene.mount.virtual_item_key(&scene.tree, active),
        Some(&VirtualItemKey::Row(ValueKey::U64(key(2))))
    );
    scene.press(KeyCode::Enter);
    assert_eq!(scene.selection(specimen), &UiValue::U64(key(2)));
}

#[test]
fn app_collections_keep_working_without_virtual_adapters() {
    let blueprint = load(STORY);
    for specimen in &SPECIMENS {
        let mut scene = Scene::new(&blueprint, false);
        let id = scene.control(specimen);
        assert!(
            scene
                .mount
                .live_nodes()
                .all(|node| scene.mount.virtual_viewport_snapshot(node).is_none())
        );
        assert_eq!(scene.virtual_rows(id), 0);
        scene.open(specimen);
        scene.press(KeyCode::Arrow(NavDirection::Down));
        scene.press(KeyCode::Enter);
        assert_eq!(
            scene.selection(specimen),
            &UiValue::U64(3),
            "{}: accepted={:?}, focus={:?}",
            specimen.adapter,
            scene.base.state(id).unwrap().accepted_value(),
            scene.tree.focused()
        );
    }
}

#[test]
fn authored_virtual_rows_reserve_the_same_height_they_paint() {
    let source = r#"@fret(1)
import { CommandOptionData, CommandPalette, DataTable, DataTableRow } from "@fret_ui/app"

extern readonly commands: VirtualAdapter<CommandOptionData>?
extern readonly rows: VirtualAdapter<DataTableRow>?
extern readonly row_height: Int

export component Main() {
    row(w: 100%, gap: 8px) {
        CommandPalette(w: 320px, open: true, presentation: .Embedded, show_trigger: false,
            show_footer_hints: false, results_height: 300, virtualized: true, adapter: commands)
        DataTable(w: 240px, show_header: false, row_height: row_height,
            viewport_height: 220, adapter: rows)
    }
}
"#;
    let blueprint = crate::package_fixtures::fixture(source);
    let detail = "First detail line\nSecond detail line";
    let reason = "First reason line\nSecond reason line";
    let entries = |rows: Vec<(ValueKey, UiValue)>| {
        VirtualAdapterSnapshot::new(1, 1, rows, 0..2, VirtualRowSize::Fixed(28.0)).unwrap()
    };
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert(
            "commands",
            entries(
                (1..=2)
                    .map(|id| {
                        (
                            ValueKey::U64(id),
                            record([
                                ("id", id.into()),
                                ("label", format!("Command {id}").into()),
                                ("disabled", (id == 2).into()),
                                ("shortcut", UiValue::Null),
                                ("detail", detail.into()),
                                (
                                    "disabled_reason",
                                    if id == 2 {
                                        reason.into()
                                    } else {
                                        UiValue::Null
                                    },
                                ),
                                ("icon", UiValue::Null),
                                ("keywords", UiValue::Null),
                                ("always_visible", UiValue::Bool(false)),
                                ("has_submenu", UiValue::Bool(false)),
                            ]),
                        )
                    })
                    .collect(),
            ),
        )
        .unwrap();
    adapters
        .insert(
            "rows",
            entries(
                (1..=2)
                    .map(|id| {
                        (
                            ValueKey::U64(id),
                            record([
                                ("id", id.into()),
                                (
                                    "cells",
                                    UiValue::List(
                                        [record([("id", 1u64.into()), ("label", "Cell".into())])]
                                            .into(),
                                    ),
                                ),
                            ]),
                        )
                    })
                    .collect(),
            ),
        )
        .unwrap();
    for font_scale in [1.0, 2.0] {
        let size = (600.0, 460.0);
        let env = SurfaceEnvironment::new(ViewportMetrics::new(size.into()), 96.0, 1.0)
            .with_font_scale(font_scale);
        let mut store = DataStore::new();
        let row_height = store.path("row_height");
        assert!(store.set(row_height, 47i64.into()));
        let mut ui = FretTester::mount_with_virtual_adapters(
            blueprint.clone(),
            "Main",
            size,
            &fret_tooling::standard_tags(),
            store,
            MountOptions {
                environment: EnvironmentScope::Initial(env),
                ..Default::default()
            },
            adapters.clone(),
        )
        .unwrap();
        ui.set_viewport(env.viewport);
        ui.pump_until_settled().unwrap();
        let row_bounds = |ui: &FretTester, part| {
            let mut rows: Vec<_> = crate::package_fixtures::parts(ui, part)
                .map(|node| ui.tree.bounds(node).unwrap())
                .collect();
            rows.sort_by(|a, b| a.y.total_cmp(&b.y));
            let [first, next] = rows.as_slice() else {
                panic!("{part}: expected two rows, got {rows:?}");
            };
            assert!((next.y - first.y - first.height).abs() < 0.25, "{rows:?}");
            (first.height, next.height)
        };
        let (command_height, _) = row_bounds(&ui, "option");
        assert!((command_height - 4.25 * env.viewport.root_font_size).abs() < 0.25);
        let mut options: Vec<_> = crate::package_fixtures::parts(&ui, "option").collect();
        options.sort_by(|&a, &b| {
            ui.tree
                .bounds(a)
                .unwrap()
                .y
                .total_cmp(&ui.tree.bounds(b).unwrap().y)
        });
        for (index, command) in options.into_iter().enumerate() {
            let labels = ui.tree.children(command)[0];
            assert_eq!(ui.tree.children(labels).len(), 2);
            let secondary = ui.tree.children(labels)[1];
            let (expected_text, min_line_em) = if index == 0 {
                (detail, 0.8125)
            } else {
                (reason, 0.75)
            };
            assert_eq!(
                ui.tree.text_content(secondary).unwrap().as_str(),
                expected_text
            );
            let secondary_box = ui.tree.bounds(secondary).unwrap();
            let content = ui.tree.content_bounds(command).unwrap();
            assert!(secondary_box.height > 2.0 * min_line_em * env.viewport.root_font_size);
            assert!(secondary_box.y + secondary_box.height <= content.y + content.height + 0.25);
        }
        let expected = 47.0_f32.max(0.875 * 1.4 * env.viewport.root_font_size + 8.0);
        assert_eq!(row_bounds(&ui, "row"), (expected, expected));
        assert!(ui.store.set(row_height, 59i64.into()));
        ui.pump_until_settled().unwrap();
        assert_eq!(row_bounds(&ui, "row"), (59.0, 59.0));
    }
}

#[test]
fn app_virtual_collection_sources_have_no_diagnostics() {
    let files = [
        (
            "@fret_ui/app/core",
            include_str!("../../../../registries/fret-ui-app/src/components/combobox.fret"),
        ),
        (
            "@fret_ui/app/core",
            include_str!("../../../../registries/fret-ui-app/src/components/select.fret"),
        ),
        (
            "@fret_ui/app/core",
            include_str!("../../../../registries/fret-ui-app/src/components/command_palette.fret"),
        ),
        (
            STORY,
            include_str!("../../../../registries/stories/src/app/virtual_collections.fret"),
        ),
    ];
    let mut provider = BuiltinAssetProvider::new();
    let catalog = standard_descriptor_catalog();
    for (uri, source) in files {
        let index = DocumentIndex::new(uri, source);
        let diagnostics = source_diagnostics(&index, &catalog, &TagScope::default());
        assert!(diagnostics.is_empty(), "{uri}: {diagnostics:#?}");
    }
    let (module, diagnostics) = check_blueprint(&load(STORY), &mut provider, CONTROL_TAGS);
    let diagnostics: Vec<_> = diagnostics
        .iter()
        .filter(|issue| issue.code != "W149_LEGACY_STRING_SEMANTIC_RELATION")
        .map(|issue| issue.compact())
        .collect();
    assert!(
        module.is_some() && diagnostics.is_empty(),
        "{STORY}: {diagnostics:#?}"
    );
}

#[test]
fn virtual_list_is_keyboard_focusable_and_scrolls_with_arrows_and_page_down() {
    let source = r#"@fret(1)
import { AppTokens, VirtualList, light } from "@fret_ui/app"

extern readonly rows: VirtualAdapter<String>? = "app.virtual_list"

export component Scene() {
    col(w: 320dp, h: 240dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        VirtualList::<String>(
            key: "feed",
            label: "Activity Feed",
            adapter: rows,
            h: 160dp,
            estimated_extent: 2.5rem,
        ) {
            fill item(item: item) {
                text(item, w: 100%, pad: 8dp, selectable: false)
            }
        }
    }
}
"#;
    let module = crate::package_fixtures::compile(source, CONTROL_TAGS);
    let rows: Vec<_> = (0..40usize)
        .map(|i| {
            (
                ValueKey::U64(i as u64),
                UiValue::from(format!("Feed entry #{i}")),
            )
        })
        .collect();
    let snap =
        VirtualAdapterSnapshot::new(1, 1, rows, 0..10, VirtualRowSize::Estimated(40.0)).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("app.virtual_list", snap).unwrap();

    let mut ui = FretTester::mount_compiled(
        module,
        "Scene",
        (320.0, 240.0),
        DataStore::new(),
        MountOptions {
            track_changes: true,
            virtual_adapters: Some(adapters),
            ..Default::default()
        },
    )
    .unwrap();
    ui.pump_until_settled().unwrap();

    // Tab must reach the VirtualList viewport when it overflows.
    let tab = KeyStroke::logical(KeyCode::Tab, Default::default());
    ui.dispatch(InputEvent::KeyDown {
        stroke: tab.clone(),
        repeat: false,
    });
    ui.dispatch(InputEvent::KeyUp { stroke: tab });
    ui.pump_until_settled().unwrap();

    let viewport = ui
        .tree
        .find_by_key(ui.root(), "virtual_list_viewport")
        .expect("virtual_list_viewport");
    assert_eq!(
        ui.tree.focused(),
        Some(viewport),
        "Tab must reach overflowing plain-text VirtualList viewport"
    );
    assert!(
        ui.tree
            .pseudo_state(viewport)
            .contains(fret_core::PseudoState::FOCUS_VISIBLE),
        "keyboard Tab into VirtualList must activate focus-visible ring"
    );

    let y0 = ui.tree.scroll_offset(viewport)[1];
    for key in [KeyCode::Arrow(NavDirection::Down), KeyCode::PageDown] {
        let stroke = KeyStroke::logical(key, Default::default());
        ui.dispatch(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        });
        ui.dispatch(InputEvent::KeyUp { stroke });
        ui.pump_until_settled().unwrap();
    }
    let y1 = ui.tree.scroll_offset(viewport)[1];
    assert!(
        y1 > y0,
        "ArrowDown + PageDown must scroll focused VirtualList viewport ({y0} -> {y1})"
    );
}

#[test]
fn select_rich_adapter_fixed_mode_reserves_safe_two_line_extent_without_overlap() {
    let source = r#"@fret(1)
import { AppTokens, ChoiceGroupItem, Select, light } from "@fret_ui/app"

extern readonly rich_options: VirtualAdapter<ChoiceGroupItem>? = "app.select_rich"

export component Scene() {
    state selected: RowKey? = 1u64
    state open: Bool? = true
    col(w: 360dp, h: 320dp, pad: 12dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        Select::<RowKey>(
            key: "region",
            label: "Region",
            value <=> selected,
            open <=> open,
            virtualized: true,
            variable_height: false,
            rich_adapter: rich_options,
            max_popup_height: 240,
        )
    }
}
"#;
    let module = crate::package_fixtures::compile(source, CONTROL_TAGS);
    let rows: Vec<_> = (0..12usize)
        .map(|i| {
            (
                ValueKey::U64((i + 1) as u64),
                record([
                    ("id", UiValue::U64((i + 1) as u64)),
                    ("label", format!("Cluster {i}").into()),
                    ("disabled", false.into()),
                    ("icon", UiValue::Null),
                    (
                        "description",
                        format!("Secondary region summary {i}").into(),
                    ),
                ]),
            )
        })
        .collect();
    let snap = VirtualAdapterSnapshot::new(1, 1, rows, 0..6, VirtualRowSize::Fixed(56.0)).unwrap();
    let mut adapters = VirtualAdapters::default();
    adapters.insert("app.select_rich", snap).unwrap();

    let mut ui = FretTester::mount_compiled(
        module,
        "Scene",
        (360.0, 320.0),
        DataStore::new(),
        MountOptions {
            track_changes: true,
            virtual_adapters: Some(adapters),
            ..Default::default()
        },
    )
    .unwrap();
    ui.pump_until_settled().unwrap();

    let mut options: Vec<_> = crate::package_fixtures::parts(&ui, "option")
        .filter_map(|node| ui.tree.bounds(node).map(|b| (node, b)))
        .collect();
    options.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
    assert!(options.len() >= 2, "expected rich options rendered");
    // Fixed-mode rich rows must be tall enough for label + secondary description (>= 50dp at 1x).
    assert!(
        options[0].1.height >= 50.0,
        "expected safe 2-line rich row extent in fixed mode, got {:?}",
        options[0].1
    );
    assert!(
        options[0].1.y + options[0].1.height <= options[1].1.y + 0.5,
        "rich options must not overlap: {:?} vs {:?}",
        options[0].1,
        options[1].1
    );
}
