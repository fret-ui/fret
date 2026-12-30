use std::time::Duration;

use fret_core::{
    ChangeReason, ChangeSource, InputEvent, KeyCode, PseudoState, semantics::SemanticsRole,
};
use fret_data::{DataStore, UiValue};
use fret_grid::{Cell, DATA_GRID_TAG, GridItem, GridMounts, GridSlot};
use fret_test::{Finder, FretTester};

use crate::{
    craft_harness::{key_down as key, mount_tracked, record},
    fixtures::{
        ExpectedWrite, RegistryFixture, accept_write, keyed, mount_registry_fixture, set_list,
        tags, text,
    },
    package_fixtures,
};

#[test]
fn app_grid_keeps_its_viewport_when_switching_to_matrix_bands() {
    let mut pack = RegistryFixture::read("app");
    pack.replace(
        "matrix.fret",
        r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import { DataGrid } from "@fret_ui/app"

extern readonly rows: List<Number>? = "host.rows"
extern readonly columns: List<Number>? = "host.columns"

export component Main() {
    DataGrid(viewport_height: 40, row_heights: rows, column_widths: columns)
}
"#
        .into(),
    );
    let mut store = DataStore::new();
    for name in ["host.rows", "host.columns"] {
        let path = store.path(name);
        store.set_default(path, UiValue::Null);
    }
    let mut tester = mount_tracked(
        pack.load("matrix.fret"),
        "Main",
        (120.0, 48.0),
        &[DATA_GRID_TAG],
        store,
    );
    tester.pump(Duration::ZERO).unwrap();
    let mut grids = GridMounts::default();
    tester
        .sync_mount(|tree, store, mount, delta| {
            assert!(
                grids
                    .apply_delta(tree, store, Some(mount), &delta, |_, _| {})
                    .is_empty()
            );
        })
        .unwrap();
    let viewport = keyed(&tester, "data_grid_viewport");
    assert!(grids.get(viewport).is_some());
    set_list(
        &mut tester.store,
        "host.rows",
        [12.0, 18.0].map(UiValue::F64),
    );
    set_list(
        &mut tester.store,
        "host.columns",
        [24.0, 32.0, 40.0].map(UiValue::F64),
    );
    tester.pump(Duration::ZERO).unwrap();
    tester
        .sync_mount(|tree, store, mount, delta| {
            assert!(delta.removed.is_empty() && delta.spawned.is_empty());
            assert!(
                grids
                    .apply_delta(tree, store, Some(mount), &delta, |_, _| {})
                    .is_empty()
            );
        })
        .unwrap();
    assert_eq!(keyed(&tester, "data_grid_viewport"), viewport);
    let grid = grids.get_mut(viewport).unwrap();
    assert_eq!(grid.content_size(), [96.0, 30.0]);
    grid.set_viewport([120.0, 40.0]).unwrap();
    grid.insert_cell(
        Cell::new(1, 2),
        GridItem {
            key: "preview".into(),
            value: text("Preview"),
        },
    )
    .unwrap();
    let plan = grid
        .sync_nodes(&mut tester.tree, viewport, &[], |_, _| {})
        .unwrap();
    assert_eq!(plan.tiles.len(), 6);
    let cell = grid.node(&GridSlot::Item("preview".into())).unwrap();
    let row = tester.tree.parent(cell).unwrap();
    assert_eq!(
        tester.tree.semantic_node(row).map(|node| node.role),
        Some(fret_core::semantics::SemanticsRole::Row)
    );
    assert_eq!(tester.tree.parent(row), Some(viewport));
}

#[test]
fn app_select_scrolls_records_and_skips_disabled_options() {
    use fret_core::{NavDirection, semantics::SemanticsFlags};

    let mut pack = RegistryFixture::read("app");
    pack.replace(
        "select_fixture.fret",
        r#"@fret(1)

import { Select, ChoiceItem } from "@fret_ui/app/core"

extern chosen: RowKey?

extern readonly presets: List<ChoiceItem>

export component Fixture() {
    col(w: 200px) {
        Select(label: "Preset", options: presets, value <=> chosen, max_popup_height: 112)
    }
}
"#
        .into(),
    );
    let mut store = DataStore::new();
    let chosen = store.path("chosen");
    assert!(store.set(chosen, 0u64.into()));
    set_list(
        &mut store,
        "presets",
        (0u64..20).map(|index| {
            record([
                ("id", index.into()),
                ("label", text(&format!("Preset {index}"))),
                ("disabled", (index == 1).into()),
            ])
        }),
    );
    let mut ui = mount_tracked(
        pack.load("select_fixture.fret"),
        "Fixture",
        (260.0, 220.0),
        &tags(),
        store,
    );
    ui.pump(Duration::ZERO).unwrap();
    let trigger = keyed(&ui, "select_trigger");
    ui.click(&Finder::Key("select_trigger"), true).unwrap();
    ui.pump(Duration::from_millis(120)).unwrap();
    let popup = keyed(&ui, "select_options");
    let viewport = keyed(&ui, "scroll_area_viewport");
    assert!(ui.tree.scroll_limit(viewport)[1] > 0.0);
    let rect = ui.tree.layer_placement(popup).unwrap().bounds;
    assert_eq!(rect.width, ui.tree.bounds(trigger).unwrap().width);
    let snapshot = ui.snapshot();
    let [first] = Finder::Label("Preset 0")
        .and(Finder::Role(SemanticsRole::Option))
        .find(&snapshot)
        .try_into()
        .unwrap();
    let [disabled] = Finder::Label("Preset 1")
        .and(Finder::Role(SemanticsRole::Option))
        .find(&snapshot)
        .try_into()
        .unwrap();
    let [next] = Finder::Label("Preset 2")
        .and(Finder::Role(SemanticsRole::Option))
        .find(&snapshot)
        .try_into()
        .unwrap();
    assert_eq!(ui.tree.focused(), Some(trigger));
    assert_eq!(
        ui.tree.semantic_node(trigger).unwrap().active_descendant,
        Some(first)
    );
    assert!(
        ui.tree
            .semantic_flags(disabled)
            .contains(SemanticsFlags::DISABLED)
    );
    let trigger_text = keyed(&ui, "select_value");
    let option_text = ui.tree.children(first)[0];
    let option_bounds = ui.tree.bounds(first).unwrap();
    assert!(option_bounds.x - rect.x >= 4.0, "left option inset");
    assert!(
        rect.x + rect.width - option_bounds.x - option_bounds.width >= 4.0,
        "right option inset"
    );
    let (x, option_x) = (
        ui.tree.bounds(trigger_text).unwrap().x,
        ui.tree.bounds(option_text).unwrap().x,
    );
    assert!((x - option_x).abs() <= 1.0, "{x} vs {option_x}");
    key(&mut ui, KeyCode::Arrow(NavDirection::Down));
    assert_eq!(
        ui.tree.semantic_node(trigger).unwrap().active_descendant,
        Some(next)
    );
    key(&mut ui, KeyCode::Enter);
    let control = keyed(&ui, "select");
    accept_write(
        &mut ui,
        control,
        chosen,
        2u64,
        ExpectedWrite::Base(0u64.into()),
        (ChangeSource::Keyboard, ChangeReason::StepKey),
    );
    assert!(!ui.tree.pseudo_state(trigger).contains(PseudoState::OPEN));
}

#[test]
fn carousel_rotation_toggle_keeps_its_label_and_pause_across_temporary_stops() {
    let mut store = DataStore::new();
    let autoplay = store.path("autoplay");
    let show_toggle = store.path("show_toggle");
    assert!(store.set(autoplay, 100.0.into()));
    assert!(store.set(show_toggle, false.into()));
    let mut ui = mount_registry_fixture(
        "app",
        "Fixture",
        r#"@fret(1)

import { AppTokens, dark } from "@fret_ui/app/core"
import { Carousel } from "@fret_ui/app/core"

extern readonly autoplay: Number

extern readonly show_toggle: Bool

export component Fixture() {
    state page: Int = 1
    col(w: 480px, h: 240px, bg: $AppTokens.surface.base) @theme(apply: dark) {
        Carousel(
            page <=> page,
            autoplay: autoplay,
            wrap: true,
            show_autoplay_toggle: show_toggle,
            slides: [{ id: 1u64, label: "First" }, { id: 2u64, label: "Second" }],
        )
        button(key: "outside", a11y_label: "Outside", w: 80px, h: 24px)
    }
}
"#
        .into(),
        (480.0, 240.0),
        store,
    );
    ui.dispatch(InputEvent::WindowFocus(true));
    ui.pump(Duration::ZERO).unwrap();
    let toggle = package_fixtures::part(&ui, "autoplay_toggle");
    let outside = keyed(&ui, "outside");
    let carousel = ui.tree.parent(toggle).unwrap();
    let rotation = |ui: &FretTester, paused| {
        let semantics = ui.tree.semantic_node(toggle).unwrap();
        assert_eq!(semantics.role, SemanticsRole::Button);
        assert_eq!(semantics.pressed, Some(paused));
        assert_eq!(
            semantics.label.as_deref(),
            Some(if paused {
                "Start slide rotation"
            } else {
                "Pause slide rotation"
            })
        );
    };
    rotation(&ui, false);
    key(&mut ui, KeyCode::Tab);
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.tree.focused(), Some(toggle));
    assert_eq!(
        ui.tree.state_attr(carousel, "data-autoplay"),
        Some("paused")
    );
    rotation(&ui, false);

    key(&mut ui, KeyCode::Enter);
    ui.pump(Duration::ZERO).unwrap();
    rotation(&ui, true);
    ui.hover(&Finder::Id(toggle), true).unwrap();
    ui.dispatch(InputEvent::WindowFocus(false));
    ui.pump(Duration::from_millis(250)).unwrap();
    rotation(&ui, true);
    ui.dispatch(InputEvent::WindowFocus(true));
    assert!(ui.tree.set_focus_in(ui.root(), outside));
    ui.hover(&Finder::Key("outside"), true).unwrap();
    ui.pump(Duration::from_millis(250)).unwrap();
    rotation(&ui, true);
    let carousel = ui.base.control(carousel).unwrap();
    let page = |ui: &FretTester| ui.base.state(carousel).unwrap().accepted_value().as_i64();
    assert_eq!(page(&ui), Some(1));

    ui.click(&Finder::Id(toggle), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    rotation(&ui, false);
    assert!(ui.tree.set_focus_in(ui.root(), outside));
    ui.hover(&Finder::Key("outside"), true).unwrap();
    ui.pump(Duration::from_millis(100)).unwrap();
    assert_eq!(page(&ui), Some(2));

    assert!(ui.store.set(autoplay, 0.0.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        package_fixtures::parts(&ui, "autoplay_toggle")
            .next()
            .is_none()
    );
    assert!(ui.store.set(show_toggle, true.into()));
    ui.pump(Duration::ZERO).unwrap();
    let shown = package_fixtures::part(&ui, "autoplay_toggle");
    assert!(ui.tree.pseudo_state(shown).contains(PseudoState::DISABLED));
    assert_eq!(
        ui.tree.semantic_node(shown).unwrap().label.as_deref(),
        Some("Slide rotation unavailable")
    );
}

#[test]
fn pagination_jumps_to_a_page_and_clamps_after_the_page_count_changes() {
    use fret_core::semantics::AriaCurrent;

    let mut store = DataStore::new();
    let count = store.path("count");
    let show_pages = store.path("show_pages");
    assert!(store.set(count, 12.into()));
    assert!(store.set(show_pages, true.into()));
    let mut ui = mount_registry_fixture(
        "app",
        "Fixture",
        r#"@fret(1)

import { AppTokens } from "@fret_ui/app/themes"
import { Pagination } from "@fret_ui/app/core"

extern readonly count: Int

extern readonly show_pages: Bool

export component Fixture() {
    state current: Int = 6
    col(w: 560px, h: 180px, bg: $AppTokens.surface.base) {
        Pagination(page <=> current, page_count: count, show_pages: show_pages, show_status: true)
    }
}
"#
        .into(),
        (560.0, 180.0),
        store,
    );
    ui.pump(Duration::ZERO).unwrap();
    let button = |label| Finder::Role(SemanticsRole::Button).and(Finder::Label(label));
    let [nav] = Finder::Role(SemanticsRole::Navigation)
        .and(Finder::Label("Pagination"))
        .find(&ui.snapshot())
        .try_into()
        .unwrap();
    let [previous] = button("Previous").find(&ui.snapshot()).try_into().unwrap();
    let [next] = button("Next").find(&ui.snapshot()).try_into().unwrap();
    let [page_one] = button("Page 1").find(&ui.snapshot()).try_into().unwrap();
    let status = keyed(&ui, "pagination_page");
    let [list] = ui.tree.children(nav).try_into().unwrap();
    assert_eq!(
        ui.tree.semantic_node(list).unwrap().role,
        SemanticsRole::List
    );
    let page_item = ui.tree.parent(page_one).unwrap();
    assert_eq!(
        ui.tree.semantic_node(page_item).unwrap().role,
        SemanticsRole::ListItem
    );
    let list_children = ui.tree.children(list);
    assert_eq!(ui.tree.parent(previous), Some(list_children[0]));
    assert_eq!(
        ui.tree.parent(next),
        Some(list_children[list_children.len() - 2])
    );
    assert_eq!(
        ui.tree.parent(status),
        Some(list_children[list_children.len() - 1])
    );
    let assert_page = |ui: &FretTester, label, status: &str| {
        let [current] = button(label).find(&ui.snapshot()).try_into().unwrap();
        assert_eq!(
            ui.tree
                .semantic_node(current)
                .unwrap()
                .properties
                .unwrap()
                .current,
            Some(AriaCurrent::Page)
        );
        assert_eq!(
            ui.tree
                .text_content(keyed(ui, "pagination_page"))
                .map(|text| text.as_str()),
            Some(status)
        );
    };
    let ellipses = |ui: &FretTester| {
        ui.mounted()
            .unwrap()
            .live_nodes()
            .filter(|&node| {
                ui.tree.key(node) == Some("pagination_ellipsis")
                    && ui.tree.eligibility(node).is_painted()
            })
            .count()
    };
    let assert_disabled = |ui: &FretTester, label| {
        let [arrow] = button(label).find(&ui.snapshot()).try_into().unwrap();
        assert!(ui.tree.pseudo_state(arrow).contains(PseudoState::DISABLED));
    };

    assert_page(&ui, "Page 6", "6 / 12");
    assert_eq!(ellipses(&ui), 2);
    assert!(button("Page 3").find(&ui.snapshot()).is_empty());
    ui.click(&button("Page 12"), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_page(&ui, "Page 12", "12 / 12");
    assert_eq!(ellipses(&ui), 1);
    assert_disabled(&ui, "Next");

    assert!(ui.store.set(count, 4.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert_page(&ui, "Page 4", "4 / 4");
    assert_disabled(&ui, "Next");
    assert_eq!(ellipses(&ui), 0);
    ui.click(&button("Previous"), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_page(&ui, "Page 3", "3 / 4");

    assert!(ui.store.set(show_pages, false.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert!(button("Page 3").find(&ui.snapshot()).is_empty());
    let compact_items = ui.tree.children(list);
    assert_eq!(compact_items.len(), 3);
    assert_eq!(ui.tree.parent(previous), Some(compact_items[0]));
    assert_eq!(ui.tree.parent(status), Some(compact_items[1]));
    assert_eq!(ui.tree.parent(next), Some(compact_items[2]));
    assert_eq!(
        ui.tree
            .text_content(keyed(&ui, "pagination_page"))
            .map(|text| text.as_str()),
        Some("3 / 4")
    );

    assert!(ui.store.set(count, 0.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert_disabled(&ui, "Previous");
    assert_disabled(&ui, "Next");
    assert!(button("Page 1").find(&ui.snapshot()).is_empty());
    assert_eq!(
        ui.tree
            .text_content(keyed(&ui, "pagination_page"))
            .map(|text| text.as_str()),
        Some("0 / 0")
    );
}

#[test]
fn select_respects_close_policy_and_still_dismisses_on_escape() {
    use fret_core::semantics::SemanticsFlags;

    for (policy, stays_open) in [("", false), (", close_on_select: false", true)] {
        let mut ui = mount_registry_fixture(
            "app",
            "Fixture",
            format!(
                r#"@fret(1)

import {{ dark }} from "@fret_ui/app/themes"
import {{ Select }} from "@fret_ui/app/core"

export component Fixture() {{
    state choice: String? = "Pine"
    state open: Bool? = false
    col(w: 280px, h: 280px) @theme(apply: dark) {{
        Select(value <=> choice, open <=> open, items: ["Pine", "Oak", "Birch"]{policy})
    }}
}}
"#
            ),
            (280.0, 280.0),
            DataStore::new(),
        );
        ui.pump(Duration::ZERO).unwrap();
        ui.click(&Finder::Key("select_trigger"), true).unwrap();
        ui.pump(Duration::from_millis(160)).unwrap();
        let panel = keyed(&ui, "select_options");
        assert!(ui.tree.layers().contains(panel));
        ui.click(
            &Finder::Role(SemanticsRole::Option).and(Finder::Label("Oak")),
            true,
        )
        .unwrap();
        ui.pump(Duration::from_millis(160)).unwrap();
        let select = ui.base.control(keyed(&ui, "select")).unwrap();
        let trigger = keyed(&ui, "select_trigger");
        let expanded = |ui: &FretTester| {
            ui.tree
                .semantic_node(trigger)
                .unwrap()
                .flags
                .contains(SemanticsFlags::EXPANDED)
        };
        assert_eq!(
            ui.base.state(select).unwrap().accepted_value().as_str(),
            Some("Oak")
        );
        assert_eq!(expanded(&ui), stays_open);
        if stays_open {
            assert!(ui.tree.layers().contains(panel));
            key(&mut ui, KeyCode::Escape);
            ui.pump(Duration::from_millis(160)).unwrap();
            assert!(!expanded(&ui));
            assert_eq!(ui.tree.focused(), Some(trigger));
        }
    }
}

#[test]
fn segmented_control_equal_width_distributes_columns_evenly_and_wraps_narrow() {
    let mut ui = mount_registry_fixture(
        "app",
        "Fixture",
        r#"@fret(1)
import { AppTokens, light } from "@fret_ui/app/themes"
import { SegmentedControl } from "@fret_ui/app/core"

export component Fixture() {
    state eq_selected: RowKey? = 1u64
    state fit_selected: RowKey? = 1u64
    col(w: 360dp, gap: 12dp, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body) @theme(apply: light) {
        SegmentedControl(
            key: "equal_segments",
            equal_width: true,
            selected <=> eq_selected,
            items: [
                { id: 1u64, label: "S" },
                { id: 2u64, label: "Medium" },
                { id: 3u64, label: "Extraordinary" },
            ],
        )
        SegmentedControl(
            key: "fit_segments",
            selected <=> fit_selected,
            items: [
                { id: 1u64, label: "S" },
                { id: 2u64, label: "Medium" },
                { id: 3u64, label: "Extraordinary" },
            ],
        )
    }
}
"#
        .into(),
        (360.0, 240.0),
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();

    let equal_root = keyed(&ui, "equal_segments");
    let fit_root = keyed(&ui, "fit_segments");
    let equal_tray = ui.tree.bounds(equal_root).unwrap();
    assert!(
        (equal_tray.width - 360.0).abs() <= 1.0,
        "equal_width tray should span container width, got {equal_tray:?}"
    );
    let eq_items: Vec<_> = ui
        .tree
        .children(equal_root)
        .iter()
        .copied()
        .map(|id| (id, ui.tree.bounds(id).unwrap()))
        .collect();
    assert_eq!(eq_items.len(), 3);
    let first_width = eq_items[0].1.width;
    for (idx, &(_, bounds)) in eq_items.iter().enumerate() {
        assert!(
            (bounds.width - first_width).abs() <= 1.0,
            "segment {idx} width {} differs from first segment width {first_width}",
            bounds.width
        );
        assert!(
            bounds.x >= equal_tray.x - 0.5
                && bounds.x + bounds.width <= equal_tray.x + equal_tray.width + 0.5,
            "segment {idx} {bounds:?} escapes tray {equal_tray:?}"
        );
    }
    assert!(eq_items[1].1.x >= eq_items[0].1.x + eq_items[0].1.width - 0.5);
    assert!(eq_items[2].1.x >= eq_items[1].1.x + eq_items[1].1.width - 0.5);

    // Intrinsic default (equal_width: false) preserves differing label widths.
    let fit_items: Vec<_> = ui
        .tree
        .children(fit_root)
        .iter()
        .copied()
        .map(|id| ui.tree.bounds(id).unwrap().width)
        .collect();
    assert_eq!(fit_items.len(), 3);
    assert!(
        fit_items[2] > fit_items[0] + 20.0,
        "default fit segments should size to label widths, got {fit_items:?}"
    );

    // Narrow 180dp container at 2x text scale: equal_width segments wrap labels gracefully without
    // overlap, clipping, or broken pointer selection.
    let mut narrow = mount_registry_fixture(
        "app",
        "Fixture",
        r#"@fret(1)
import { AppTokens, light } from "@fret_ui/app/themes"
import { SegmentedControl } from "@fret_ui/app/core"

export component Fixture() {
    state selected: RowKey? = 1u64
    col(w: 180dp, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body) @theme(apply: light) {
        SegmentedControl(
            key: "narrow_eq",
            equal_width: true,
            selected <=> selected,
            items: [
                { id: 1u64, label: "S" },
                { id: 2u64, label: "Medium" },
                { id: 3u64, label: "LongLabelName" },
            ],
        )
    }
}
"#
        .into(),
        (180.0, 260.0),
        DataStore::new(),
    );
    let mut viewport = fret_core::layout::ViewportMetrics::new([180.0, 260.0]);
    viewport.root_font_size *= 2.0;
    narrow.set_viewport(viewport);
    narrow.pump(Duration::ZERO).unwrap();

    let tray = keyed(&narrow, "narrow_eq");
    let tray_bounds = narrow.tree.bounds(tray).unwrap();
    assert!(tray_bounds.width <= 180.5, "tray overflow: {tray_bounds:?}");
    let items = narrow.tree.children(tray).to_vec();
    assert_eq!(items.len(), 3);
    let base_w = narrow.tree.bounds(items[0]).unwrap().width;
    let base_h = narrow.tree.bounds(items[0]).unwrap().height;
    for (idx, &item) in items.iter().enumerate() {
        let bounds = narrow.tree.bounds(item).unwrap();
        assert!(
            (bounds.width - base_w).abs() <= 1.0,
            "narrow segment {idx} width {} vs {base_w}",
            bounds.width
        );
        assert!(
            (bounds.height - base_h).abs() <= 1.0,
            "narrow segment {idx} height {} vs {base_h}",
            bounds.height
        );
        let text_node = narrow.tree.children(item)[0];
        let text_bounds = narrow.tree.bounds(text_node).unwrap();
        assert!(
            text_bounds.x >= bounds.x - 0.5
                && text_bounds.x + text_bounds.width <= bounds.x + bounds.width + 0.5
                && text_bounds.y >= bounds.y - 0.5
                && text_bounds.y + text_bounds.height <= bounds.y + bounds.height + 0.5,
            "narrow segment {idx} text {text_bounds:?} escapes item {bounds:?}"
        );
        narrow.click(&Finder::Id(item), true).unwrap();
        narrow.pump(Duration::ZERO).unwrap();
        assert!(
            narrow
                .tree
                .pseudo_state(item)
                .contains(PseudoState::CHECKED),
            "narrow segment {idx} click did not select"
        );
    }
}

#[test]
fn tabs_and_segmented_control_calm_selection_prevents_width_jitter_and_preserves_contrast() {
    use crate::craft_harness::{color_contrast, composite_over, contrast_over};
    use crate::palette::registry_palette;
    use fret_core::{PointerButton, PointerId, input::PointerPhase};

    for (theme_name, palette_name, min_text_contrast) in [
        ("light", "light", 4.5),
        ("dark", "dark", 4.5),
        ("high_contrast", "high-contrast", 7.0),
    ] {
        let high_contrast = theme_name == "high_contrast";
        let source = format!(
            r#"@fret(1)
import {{ AppTokens, {theme_name} }} from "@fret_ui/app/themes"
import {{ SegmentedControl, Tabs }} from "@fret_ui/app/core"

export component Fixture() {{
    state tab: RowKey? = 1u64
    state seg: RowKey? = 1u64
    col(w: 440dp, gap: 12dp, pad: 8dp, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body)
        @theme(apply: {theme_name}) {{
        button(key: "before", w: 64dp, h: 24dp, a11y_label: "Before")
        Tabs(
            selected <=> tab,
            items: [
                {{ id: 1u64, label: "Overview", dirty: true, content: "First body" }},
                {{ id: 2u64, label: "Settings", content: "Second body" }},
                {{ id: 3u64, label: "Locked", disabled: true, content: "Disabled body" }},
            ],
        )
        SegmentedControl(
            selected <=> seg,
            items: [
                {{ id: 1u64, label: "Preview" }},
                {{ id: 2u64, label: "Inspect" }},
                {{ id: 3u64, label: "Locked", disabled: true }},
            ],
        )
    }}
}}
"#
        );
        let mut ui =
            mount_registry_fixture("app", "Fixture", source, (460.0, 320.0), DataStore::new());
        ui.pump(Duration::ZERO).unwrap();
        let palette = registry_palette("app", palette_name);
        let tray_bg = palette("$surface.tab-tray");

        let find_role = |ui: &FretTester, role, label| {
            let [node] = Finder::Role(role)
                .and(Finder::Label(label))
                .find(&ui.snapshot())
                .try_into()
                .unwrap();
            node
        };

        let tab_1 = find_role(&ui, SemanticsRole::Tab, "Overview");
        let tab_2 = find_role(&ui, SemanticsRole::Tab, "Settings");
        let seg_1 = find_role(&ui, SemanticsRole::RadioButton, "Preview");
        let seg_2 = find_role(&ui, SemanticsRole::RadioButton, "Inspect");

        // Record widths before selection change.
        let before_widths =
            [tab_1, tab_2, seg_1, seg_2].map(|id| ui.tree.bounds(id).unwrap().width);

        // Verify calm resting selected styling (no heavy solid-black double-bordered pill in light/dark).
        let surface_style = |ui: &FretTester, node| {
            ["tab_selection", "segment_selection"]
                .into_iter()
                .find_map(|key| ui.tree.find_by_key(node, key))
                .filter(|&pill| ui.tree.is_painted(pill))
                .and_then(|pill| ui.tree.style(pill))
                .filter(|style| style.background.a > 0.0)
                .unwrap_or_else(|| ui.tree.style(node).unwrap())
        };
        for (name, selected, unselected) in [("tabs", tab_1, tab_2), ("segments", seg_1, seg_2)] {
            let sel_text_style = ui.tree.style(selected).unwrap();
            let sel_style = surface_style(&ui, selected);
            let unsel_style = surface_style(&ui, unselected);
            assert_eq!(sel_style.border_width, 1.0, "{theme_name}/{name}");
            assert_eq!(unsel_style.border_width, 1.0, "{theme_name}/{name}");
            assert_eq!(
                sel_style.border_color,
                palette(if high_contrast {
                    "$border.strong"
                } else {
                    "$border.tab-active"
                }),
                "{theme_name}/{name}"
            );

            let sel_bg = composite_over(sel_style.background, tray_bg);
            let unsel_bg = composite_over(unsel_style.background, tray_bg);
            assert_ne!(
                sel_bg, unsel_bg,
                "{theme_name}/{name} selection must differ from tray"
            );
            assert!(
                color_contrast(sel_text_style.text_color, sel_bg) >= min_text_contrast,
                "{theme_name}/{name} selected text contrast"
            );
            assert!(
                color_contrast(unsel_style.text_color, unsel_bg) >= min_text_contrast,
                "{theme_name}/{name} resting unselected text contrast"
            );

            if high_contrast {
                assert_eq!(
                    sel_style.background,
                    palette("$accent.primary"),
                    "{theme_name}/{name}"
                );
                assert_eq!(
                    sel_text_style.text_color,
                    palette("$text.on-accent"),
                    "{theme_name}/{name}"
                );
            } else {
                assert_eq!(
                    sel_style.background,
                    palette("$surface.tab-active"),
                    "{theme_name}/{name}"
                );
                let luma = |c: fret_render::Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
                assert!(
                    luma(sel_bg) > luma(tray_bg),
                    "{theme_name}/{name}: selected pill must be brighter than tray (sel={:?}, tray={:?})",
                    sel_bg,
                    tray_bg
                );
                assert_eq!(
                    sel_text_style.text_color,
                    palette("$text.primary"),
                    "{theme_name}/{name}"
                );
                // Static unfocused checked card must not carry a heavy 2px inset double border.
                let has_heavy_inset = sel_style
                    .decoration
                    .is_some_and(|d| d.shadows.iter().any(|s| s.inset && s.spread >= 2.0));
                assert!(
                    !has_heavy_inset,
                    "{theme_name}/{name}: resting static selection must not use heavy 2px inset border"
                );
            }

            // Check hover + press contrast on selected & unselected states.
            for (state_label, target) in [("selected", selected), ("unselected", unselected)] {
                ui.hover(&Finder::Id(target), true).unwrap();
                ui.pump(Duration::ZERO).unwrap();
                let hov = ui.tree.style(target).unwrap();
                let hov_surface = surface_style(&ui, target);
                let hov_bg = composite_over(hov_surface.background, tray_bg);
                assert!(
                    color_contrast(hov.text_color, hov_bg) >= min_text_contrast,
                    "{theme_name}/{name}/{state_label} hover contrast"
                );
                let bounds = ui.tree.visual_bounds(target).unwrap();
                let pt = [
                    bounds.x + bounds.width * 0.5,
                    bounds.y + bounds.height * 0.5,
                ];
                ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
                ui.pump(Duration::ZERO).unwrap();
                let pr = ui.tree.style(target).unwrap();
                let pr_surface = surface_style(&ui, target);
                let pr_bg = composite_over(pr_surface.background, tray_bg);
                assert!(
                    color_contrast(pr.text_color, pr_bg) >= min_text_contrast,
                    "{theme_name}/{name}/{state_label} pressed contrast"
                );
                ui.dispatch(
                    PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [-1.0, -1.0]),
                );
                ui.pump(Duration::ZERO).unwrap();
            }
        }

        // Dirty indicator on selected tab must keep >= 3:1 contrast against the selected card.
        let dirty_dot = ui
            .tree
            .find_by_key(ui.root(), "tab_dirty")
            .expect("selected tab dirty indicator");
        let tab_1_bg = composite_over(surface_style(&ui, tab_1).background, tray_bg);
        let dirty_contrast = contrast_over(ui.tree.style(dirty_dot).unwrap().background, tab_1_bg);
        assert!(
            dirty_contrast >= 3.0,
            "{theme_name}: selected tab dirty dot contrast {dirty_contrast:.2}:1"
        );

        // Switch selection on both Tabs and SegmentedControl -> zero horizontal width jitter!
        ui.click(&Finder::Id(tab_2), true).unwrap();
        ui.click(&Finder::Id(seg_2), true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        assert!(ui.tree.pseudo_state(tab_2).contains(PseudoState::SELECTED));
        assert!(ui.tree.pseudo_state(seg_2).contains(PseudoState::CHECKED));
        let after_widths = [tab_1, tab_2, seg_1, seg_2].map(|id| ui.tree.bounds(id).unwrap().width);
        for (idx, (before, after)) in before_widths.into_iter().zip(after_widths).enumerate() {
            assert!(
                (before - after).abs() <= 0.01,
                "{theme_name}: item {idx} width jittered on selection change ({before} -> {after})"
            );
        }

        // Keyboard focus ring on selected tab & checked segment stays crisp and distinct.
        ui.click(&Finder::Key("before"), true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        key(&mut ui, KeyCode::Tab);
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(ui.tree.focused(), Some(tab_2));
        assert!(ui.tree.portal_host(tab_2).is_none());
        assert!(ui.tree.is_painted(tab_2));
        let tab_focus_ring = ui
            .tree
            .style(tab_2)
            .unwrap()
            .decoration
            .map_or(0.0, |d| d.ring_width);
        assert!(
            tab_focus_ring >= 2.0,
            "{theme_name}: focused tab must show focus ring"
        );
        // Tab from tab_2 -> tab panel -> seg_2.
        key(&mut ui, KeyCode::Tab);
        key(&mut ui, KeyCode::Tab);
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(ui.tree.focused(), Some(seg_2));
        let seg_focus_ring = ui
            .tree
            .style(seg_2)
            .unwrap()
            .decoration
            .map_or(0.0, |d| d.ring_width);
        assert!(
            seg_focus_ring >= 2.0,
            "{theme_name}: focused checked segment must show focus ring"
        );
    }
}

#[test]
fn app_theme_keeps_one_pin_halo_and_legible_stars() {
    use crate::craft_harness::{capture_fixture, color_contrast};
    for (theme, minimum) in [("light", 4.5), ("dark", 4.5), ("high_contrast", 7.)] {
        let source = format!(
            r#"@fret(1)
import {{ AppTokens, PinInput, Rating, {theme}, nova }} from "@fret_ui/app"
export component Fixture() {{
    col(key: "card", size: .fill, gap: 16dp, pad: 16dp, bg: $AppTokens.surface.raised,
        text_style: $AppTokens.font.body, color: $AppTokens.text.primary) @theme(apply: [{theme}, nova]) {{
        PinInput(label: "Verification code", value: "28", separator_at: 3)
        PinInput(label: "New code", value: "123")
        Rating(value: 4.0)
    }}
}}
"#
        );
        let mut ui =
            mount_registry_fixture("app", "Fixture", source, (320., 244.), DataStore::new());
        ui.pump(Duration::ZERO).unwrap();
        let card = ui.tree.style(keyed(&ui, "card")).unwrap().background;
        let mut stars = 0;
        for id in ui.mounted().unwrap().live_nodes() {
            if ui.tree.is_painted(id) && ui.tree.text_content(id).is_some_and(|t| t.as_str() == "★")
            {
                let ink = ui.tree.style(id).unwrap().text_color;
                assert!(
                    color_contrast(ink, card) >= minimum,
                    "{theme} {ink:?} on {card:?}"
                );
                stars += 1;
            }
        }
        assert_eq!(stars, 4);
        let mut previous = None;
        for step in 1..=2 {
            key(&mut ui, KeyCode::Tab);
            ui.pump(Duration::ZERO).unwrap();
            capture_fixture(&mut ui, &format!("app-pin-{theme}-{step}.png"));
            let rings: Vec<_> = ui
                .mounted()
                .unwrap()
                .live_nodes()
                .filter(|&id| {
                    ui.tree.is_painted(id)
                        && ui
                            .tree
                            .style(id)
                            .unwrap()
                            .decoration
                            .is_some_and(|d| d.ring_width >= 2.)
                })
                .collect();
            assert_eq!(rings.len(), 1, "{theme} focus step {step}: {rings:?}");
            assert_ne!(previous, Some(rings[0]));
            previous = Some(rings[0]);
        }
    }
}

#[test]
fn game_theme_text_scale_keeps_inventory_in_the_action_area() {
    use crate::craft_harness::{APP_FONTS, capture_fixture, pin_fonts, surface_environment};
    use fret_data::patch::{EnvironmentScope, MountOptions};
    let module = package_fixtures::compile_entry(
        "@fret_ui/stories/src/game/tactical_hud.fret",
        package_fixtures::standard_tags(),
    );
    use fret_core::layout::Direction;
    for width in [720., 960.] {
        for scale in [1., 1.5, 2.] {
            for dir in [Direction::Ltr, Direction::Rtl] {
                let size = [width, 680.];
                let env = surface_environment(size).with_font_scale(scale);
                let mut store = DataStore::new();
                crate::craft_harness::set_fixture_locale(&mut store, dir);
                let mut ui = FretTester::mount_compiled(
                    module.clone(),
                    "Story",
                    size.into(),
                    store,
                    MountOptions {
                        environment: EnvironmentScope::Initial(env),
                        ..MountOptions::default()
                    },
                )
                .unwrap();
                pin_fonts(&mut ui, APP_FONTS);
                ui.pump(Duration::ZERO).unwrap();
                ui.pump(Duration::from_millis(300)).unwrap();
                let case = format!("game-tactical-hud-{width}-{scale}x-{dir:?}");
                capture_fixture(&mut ui, &format!("{case}.png"));
                let vitals = ["shield-vital", "health-vital", "echo-marker"]
                    .map(|name| crate::craft_harness::required_bounds(&ui, keyed(&ui, name)));
                for pair in vitals.windows(2) {
                    assert!(
                        !crate::craft_harness::rects_overlap(pair[0], pair[1], 0.),
                        "{case} {pair:?}"
                    );
                }
                // Prompts describe physical bindings. They are non-interactive groups.
                for name in ["A Select", "B Back", "X Compare"] {
                    let chip = crate::craft_harness::only(&ui, Finder::Label(name));
                    let b = crate::craft_harness::required_bounds(&ui, chip);
                    assert!(
                        b.x >= 0.
                            && b.y >= 0.
                            && b.x + b.width <= width
                            && b.y + b.height <= size[1],
                        "{case} {name} {b:?}"
                    );
                    assert!(ui.tree.point_passes_clips(chip, [b.x + 0.5, b.y + 0.5]));
                    assert!(
                        ui.tree
                            .point_passes_clips(chip, [b.x + b.width - 0.5, b.y + b.height - 0.5])
                    );
                }
                let buttons = Finder::Role(SemanticsRole::Button).find(&ui.snapshot());
                assert_eq!(buttons.len(), 3);
                for button in buttons {
                    let b = crate::craft_harness::required_bounds(&ui, button);
                    assert!(
                        b.width >= 44.
                            && b.height >= 44.
                            && b.x >= 0.
                            && b.y >= 0.
                            && b.x + b.width <= width
                            && b.y + b.height <= size[1],
                        "{case}: {b:?}"
                    );
                    for x in [b.x + 0.5, b.x + b.width - 0.5] {
                        for y in [b.y + 0.5, b.y + b.height - 0.5] {
                            assert!(
                                ui.tree.point_passes_clips(button, [x, y]),
                                "{case}: {b:?} at {x},{y}"
                            );
                        }
                    }
                    let hit = ui
                        .tree
                        .hit_test(ui.root(), [b.x + b.width / 2., b.y + b.height / 2.]);
                    assert!(
                        std::iter::successors(hit, |&n| ui.tree.parent(n)).any(|n| n == button),
                        "{case}: {b:?} hit {hit:?}"
                    );
                    ui.click(&Finder::Id(button), true).unwrap();
                    ui.pump(Duration::ZERO).unwrap();
                }
            }
        }
    }
}

#[test]
fn game_theme_text_scale_separates_minimap_and_hotbar() {
    use crate::craft_harness::{APP_FONTS, capture_fixture, pin_fonts, surface_environment};
    use fret_data::patch::{EnvironmentScope, MountOptions};
    let module = package_fixtures::compile_entry(
        "@fret_ui/stories/src/game/hud_kit_suite.fret",
        package_fixtures::standard_tags(),
    );
    use crate::craft_harness::{rects_overlap, required_bounds};
    use fret_core::layout::Direction;
    for (width, scale) in [
        (1024., 2.),
        (720., 1.5),
        (720., 2.),
        (960., 1.5),
        (960., 2.),
    ] {
        for dir in [Direction::Ltr, Direction::Rtl] {
            let size = [width, 816.];
            let mut store = DataStore::new();
            crate::craft_harness::set_fixture_locale(&mut store, dir);
            let mut ui = FretTester::mount_compiled(
                module.clone(),
                "Story",
                size.into(),
                store,
                MountOptions {
                    input_roles: vec![("player_two".into(), fret_core::SeatId(1))],
                    environment: EnvironmentScope::Initial(
                        surface_environment(size).with_font_scale(scale),
                    ),
                    ..MountOptions::default()
                },
            )
            .unwrap();
            pin_fonts(&mut ui, APP_FONTS);
            ui.pump(Duration::ZERO).unwrap();
            ui.pump(Duration::from_millis(300)).unwrap();
            capture_fixture(
                &mut ui,
                &format!("game-hud-kit-suite-{width}-{scale}x-{dir:?}.png"),
            );
            let compass = required_bounds(&ui, keyed(&ui, "hud-compass"));
            let field = required_bounds(&ui, keyed(&ui, "hud-story-field"));
            let [iris, warden] = ["Iris", "Gate Warden"].map(|label| {
                let cards = Finder::Label(label)
                    .and(Finder::Role(SemanticsRole::ListItem))
                    .find(&ui.snapshot());
                let [card] = cards[..] else {
                    panic!("{label}: {cards:?}")
                };
                let plate = required_bounds(&ui, card);
                assert_eq!(ui.tree.resolved_layout_direction(card), dir);
                assert!(
                    plate.y >= compass.y + compass.height + 4.
                        && plate.y + plate.height <= field.y + field.height
                        && plate.x >= field.x
                        && plate.x + plate.width <= field.x + field.width,
                    "{width}/{scale}/{dir:?} {label}: {plate:?}, {compass:?}, {field:?}"
                );
                plate
            });
            assert!(
                iris.x + iris.width + 8. <= warden.x && !rects_overlap(iris, warden, 0.),
                "{iris:?} {warden:?}"
            );
            if width != 1024. {
                continue;
            }
            let bounds = |label| {
                let buttons = Finder::Label(label)
                    .and(Finder::Role(SemanticsRole::Button))
                    .find(&ui.snapshot());
                let [id] = buttons.as_slice() else {
                    panic!("{label}: {buttons:?}")
                };
                let b = ui.tree.visual_bounds(*id).unwrap();
                assert!(
                    b.width >= 44.
                        && b.height >= 44.
                        && b.x >= 0.
                        && b.y >= 0.
                        && b.x + b.width <= size[0]
                        && b.y + b.height <= size[1],
                    "{label}: {b:?}"
                );
                b
            };
            let zoom = bounds("Zoom in");
            let heal = bounds("Y, LT, Heal");
            match dir {
                Direction::Ltr => assert!(zoom.x + zoom.width <= heal.x, "{zoom:?} {heal:?}"),
                Direction::Rtl => assert!(heal.x + heal.width <= zoom.x, "{zoom:?} {heal:?}"),
            }
        }
    }
}

#[test]
fn app_theme_axes_preserve_scheme_contrast_and_independent_metrics() {
    use crate::craft_harness::{capture_fixture, color_contrast};
    use fret_render::Color;
    use std::fmt::Write;

    let mut source = String::from(
        r#"@fret(1)
import "@fret_ui/app"
export component Fixture() {
    row(w: 100vw, h: 100vh) {
"#,
    );
    let schemes = [
        ("light", 255, 4.5),
        ("dark", 10, 4.5),
        ("high_contrast", 0, 7.0),
    ];
    let brands = ["zinc", "blue", "rose", "amber", "pine"];
    let metrics = [
        ("compact", 30., "sharp", 0.),
        ("nova", 32., "default", 10.),
        ("comfortable", 36., "soft", 16.),
    ];
    for (scheme, _, _) in schemes {
        writeln!(source, "col(w: 1fr, h: 100%, pad: 12dp, gap: 8dp, bg: $AppTokens.surface.base) @theme(apply: {scheme}) {{").unwrap();
        for brand in brands {
            for (density, _, radius, _) in metrics {
                let palette = if scheme == "high_contrast" && density == "compact" {
                    format!("accent_{brand}, high_contrast")
                } else {
                    format!("{scheme}, accent_{brand}")
                };
                writeln!(source, r#"
                row(key: "{scheme}-{brand}-{density}", w: 100%, align_y: .center, gap: 8dp, bg: $AppTokens.surface.base)
                    @theme(apply: [{palette}, radius_{radius}, {density}]) {{
                    Button(label: "{brand} / {density}", w: 1fr, block: true)
                    frame(w: radius_lg(), h: 8dp, bg: solid_hover())
                    frame(w: 8dp, h: 8dp, bg: solid_active())
                }}"#).unwrap();
            }
        }
        source.push_str("}\n");
    }
    source.push_str("}}\n");
    let mut ui = mount_registry_fixture("app", "Fixture", source, (768., 648.), DataStore::new());
    ui.pump(Duration::ZERO).unwrap();
    let bundle = ui.mounted().unwrap();
    assert_eq!(bundle.lower_fault_count(), 0, "{:?}", bundle.lower_faults());
    capture_fixture(&mut ui, "app-theme-axes.png");
    for (scheme, base, minimum) in schemes {
        let mut colors = Vec::new();
        for brand in brands {
            let mut primary = None;
            for (density, height, _, radius) in metrics {
                let key = format!("{scheme}-{brand}-{density}");
                let row = keyed(&ui, &key);
                let surface = ui.tree.style(row).unwrap().background;
                assert_eq!(surface, Color::from_srgb8(base, base, base, 255), "{key}");
                let [button, hover, active] = ui.tree.children(row) else {
                    panic!("{key}")
                };
                assert_eq!(ui.tree.bounds(*button).unwrap().height, height, "{key}");
                let button_radius = match density {
                    "compact" => 0.,
                    "nova" => 10.,
                    "comfortable" => 16.,
                    _ => unreachable!(),
                };
                assert_eq!(
                    ui.tree.style(*button).unwrap().corners.top_left,
                    button_radius,
                    "{key}"
                );
                assert_eq!(ui.tree.bounds(*hover).unwrap().width, radius, "{key}");
                let fill = ui.tree.style(*button).unwrap().background;
                assert_eq!(*primary.get_or_insert(fill), fill, "{key}");
                let ink = ui
                    .tree
                    .style(ui.tree.children(*button)[0])
                    .unwrap()
                    .text_color;
                for id in [button, hover, active] {
                    let tone = ui.tree.style(*id).unwrap().background;
                    assert!(
                        color_contrast(ink, tone) >= minimum,
                        "{key} {ink:?} on {tone:?}"
                    );
                    assert!(color_contrast(tone, surface) >= 3., "{key}");
                }
            }
            if scheme != "high_contrast" {
                assert!(
                    !colors.contains(&primary),
                    "{scheme}/{brand} lost its accent"
                );
                colors.push(primary);
            }
        }
    }
}

#[test]
fn app_density_tiers_scale_heights_monotonically_with_identical_tree_and_focus_order() {
    let mut store = DataStore::new();
    let tier = store.path("density_tier");
    let menu_open = store.path("menu_open");
    assert!(store.set(tier, 0i64.into()));
    assert!(store.set(menu_open, true.into()));

    let mut ui = mount_registry_fixture(
        "app",
        "Fixture",
        r#"@fret(1)
import { AppTokens, light, compact, regular, comfortable } from "@fret_ui/app/themes"
import { Button, Menu, SegmentedControl, Tabs } from "@fret_ui/app/core"

extern readonly density_tier: Int
extern menu_open: Bool?

export component Fixture() {
    state tab: RowKey? = 2u64
    state mode: RowKey? = 2u64
    col(w: 440dp, h: 640dp, gap: 10dp, pad: 8dp, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body)
        @theme(apply: [light, density_tier == 0 ? compact : (density_tier == 2 ? comfortable : regular)]) {
        row(gap: 8dp) {
            Button(label: "Apply", size: .Md)
            Button(label: "Small", size: .Sm)
            Button(label: "Large", size: .Lg)
        }
        Tabs(
            selected <=> tab,
            items: [
                { id: 1u64, label: "General", content: "General body" },
                { id: 2u64, label: "Audio", content: "Audio body" },
            ],
        )
        SegmentedControl(
            selected <=> mode,
            items: [
                { id: 1u64, label: "List" },
                { id: 2u64, label: "Grid" },
            ],
        )
        SegmentedControl(
            key: "fixed_seg_tray",
            h: 48dp,
            items: [{ id: 1u64, label: "FixedSeg" }],
        )
        frame(w: .fit) @theme(apply: comfortable) {
            SegmentedControl(items: [{ id: 1u64, label: "LocalComfy" }])
        }
        Menu(
            open <=> menu_open,
            trigger_label: "Actions",
            items: [
                { id: 1u64, label: "Rename" },
                { id: 2u64, label: "Duplicate" },
            ],
        )
    }
}
"#
        .into(),
        (460.0, 640.0),
        store,
    );
    ui.pump(Duration::ZERO).unwrap();

    let find = |ui: &FretTester, role, label| {
        let [node] = Finder::Role(role)
            .and(Finder::Label(label))
            .find(&ui.snapshot())
            .try_into()
            .unwrap();
        node
    };

    let capture_ids = |ui: &FretTester| {
        (
            find(ui, SemanticsRole::Button, "Apply"),
            find(ui, SemanticsRole::Button, "Small"),
            find(ui, SemanticsRole::Button, "Large"),
            find(ui, SemanticsRole::Tab, "Audio"),
            find(ui, SemanticsRole::RadioButton, "Grid"),
            keyed(ui, "fixed_seg_tray"),
            find(ui, SemanticsRole::RadioButton, "LocalComfy"),
            find(ui, SemanticsRole::MenuItem, "Rename"),
        )
    };
    let baseline_ids = capture_ids(&ui);

    // Phase 1: Cycle compact (0) -> regular (1) -> comfortable (2) -> compact (0) in place,
    // verifying identical live nodes, preserved values, exact heights, and local overrides.
    let mut tier_heights = Vec::new();
    for (
        tier_val,
        expected_md,
        expected_sm,
        expected_lg,
        expected_tab,
        expected_seg,
        expected_menu,
    ) in [
        (
            0i64, 30.0_f32, 26.0_f32, 34.0_f32, 24.0_f32, 24.0_f32, 26.0_f32,
        ),
        (
            1i64, 32.0_f32, 28.0_f32, 36.0_f32, 26.0_f32, 26.0_f32, 28.0_f32,
        ),
        (
            2i64, 36.0_f32, 32.0_f32, 40.0_f32, 30.0_f32, 30.0_f32, 32.0_f32,
        ),
    ] {
        let _ = ui.store.set(tier, tier_val.into());
        ui.pump(Duration::ZERO).unwrap();
        let ids = capture_ids(&ui);
        assert_eq!(
            ids, baseline_ids,
            "tier {tier_val}: live node IDs must not remount"
        );

        let (md_btn, sm_btn, lg_btn, audio_tab, grid_seg, fixed_tray, local_comfy, menu_item) = ids;
        // Values survive density switches intact.
        assert!(
            ui.tree
                .pseudo_state(audio_tab)
                .contains(PseudoState::SELECTED)
        );
        assert!(
            ui.tree
                .pseudo_state(grid_seg)
                .contains(PseudoState::CHECKED)
        );

        let md_h = ui.tree.bounds(md_btn).unwrap().height;
        let sm_h = ui.tree.bounds(sm_btn).unwrap().height;
        let lg_h = ui.tree.bounds(lg_btn).unwrap().height;
        let tab_h = ui.tree.bounds(audio_tab).unwrap().height;
        let seg_h = ui.tree.bounds(grid_seg).unwrap().height;
        let fixed_tray_h = ui.tree.bounds(fixed_tray).unwrap().height;
        let local_comfy_h = ui.tree.bounds(local_comfy).unwrap().height;
        let menu_h = ui.tree.bounds(menu_item).unwrap().height;

        assert_eq!(md_h, expected_md, "tier {tier_val} md button");
        assert!(
            matches!(
                ui.tree.style(sm_btn).unwrap().h,
                Some(fret_core::layout::AxisSizing::BoundedFit {
                    min: fret_core::layout::Length::Px(min_h),
                    ..
                }) if (min_h - expected_sm).abs() < 0.01
            ),
            "tier {tier_val} sm button min height should match {expected_sm}"
        );
        assert!(
            sm_h >= expected_sm,
            "tier {tier_val} sm button height {sm_h} below {expected_sm}"
        );
        assert_eq!(lg_h, expected_lg, "tier {tier_val} local size .Lg override");
        assert_eq!(
            fixed_tray_h, 48.0,
            "tier {tier_val} local root h override must be honored"
        );
        assert_eq!(
            local_comfy_h, 30.0,
            "tier {tier_val} nested @theme(apply: comfortable) override must be honored"
        );
        assert_eq!(tab_h, expected_tab, "tier {tier_val} tab");
        assert_eq!(seg_h, expected_seg, "tier {tier_val} segment");
        assert_eq!(menu_h, expected_menu, "tier {tier_val} menu item");
        tier_heights.push((md_h, sm_h, tab_h, seg_h, menu_h));
    }

    // Round-trip back to compact restores exact compact heights with zero remounting.
    let _ = ui.store.set(tier, 0i64.into());
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(capture_ids(&ui), baseline_ids);
    assert_eq!(ui.tree.bounds(baseline_ids.0).unwrap().height, 30.0);
    assert_eq!(ui.tree.bounds(baseline_ids.7).unwrap().height, 26.0);

    // Strict monotonicity across compact < regular < comfortable for every metric.
    for pair in tier_heights.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        assert!(a.0 < b.0, "md button height not monotonic: {a:?} vs {b:?}");
        assert!(a.1 < b.1, "sm button height not monotonic: {a:?} vs {b:?}");
        assert!(a.2 < b.2, "tab height not monotonic: {a:?} vs {b:?}");
        assert!(a.3 < b.3, "segment height not monotonic: {a:?} vs {b:?}");
        assert!(a.4 < b.4, "menu height not monotonic: {a:?} vs {b:?}");
    }

    // Phase 2: Close menu and verify identical keyboard Tab focus order across all 3 tiers.
    let _ = ui.store.set(menu_open, false.into());
    ui.pump(Duration::from_millis(160)).unwrap();
    let mut focus_orders = Vec::new();
    for tier_val in [0i64, 1, 2] {
        let _ = ui.store.set(tier, tier_val.into());
        ui.pump(Duration::ZERO).unwrap();
        ui.tree.set_focus(Some(baseline_ids.0));
        ui.pump(Duration::ZERO).unwrap();
        let mut order = vec![ui.tree.focused()];
        for _ in 0..7 {
            key(&mut ui, KeyCode::Tab);
            ui.pump(Duration::ZERO).unwrap();
            order.push(ui.tree.focused());
        }
        focus_orders.push(order);
    }
    assert_eq!(
        focus_orders[0], focus_orders[1],
        "compact vs regular focus order"
    );
    assert_eq!(
        focus_orders[1], focus_orders[2],
        "regular vs comfortable focus order"
    );

    // Phase 3: Reopen menu at regular density + 2x text zoom -> controls expand cleanly.
    let _ = ui.store.set(tier, 1i64.into());
    let _ = ui.store.set(menu_open, true.into());
    let zoomed = fret_core::layout::ViewportMetrics::new([460.0, 640.0]);
    ui.set_environment(fret_data::SurfaceEnvironment::new(zoomed, 1.0, 1.0).with_font_scale(2.0));
    ui.pump(Duration::ZERO).unwrap();
    let (_, _, _, audio_tab, grid_seg, _, _, menu_item) = baseline_ids;
    assert!(
        ui.tree.bounds(audio_tab).unwrap().height > 30.0,
        "2x text zoom must expand Tab height"
    );
    assert!(
        ui.tree.bounds(grid_seg).unwrap().height > 30.0,
        "2x text zoom must expand SegmentedControl height"
    );
    assert!(
        ui.tree.bounds(menu_item).unwrap().height > 32.0,
        "2x text zoom must expand Menu item height"
    );
}

#[test]
fn select_and_compound_radio_preserve_invalid_checked_and_disabled_borders_on_hover_and_press() {
    use crate::palette::registry_palette;
    use fret_core::{PointerButton, PointerId, input::PointerPhase};

    for (theme_name, palette_name, high_contrast) in [
        ("light", "light", false),
        ("dark", "dark", false),
        ("high_contrast", "high-contrast", true),
    ] {
        let source = format!(
            r#"@fret(1)
import {{
    AppTokens,
    RadioGroup,
    RadioGroupItem,
    RadioGroupRoot,
    Select,
    {theme_name},
}} from "@fret_ui/app"

export component Fixture() {{
    state quality: RowKey? = 1u64
    state legacy_choice: RowKey? = 1u64
    state compound_choice: RowKey? = 1u64
    state compound_valid_choice: RowKey? = 1u64

    col(w: 100%, pad: 12dp, gap: 10dp, bg: $AppTokens.surface.base) @theme(apply: {theme_name}) {{
        Select(
            key: "invalid_select",
            label: "Quality",
            value <=> quality,
            error: "Required",
            options: [
                {{ id: 1u64, label: "Draft" }},
                {{ id: 2u64, label: "High" }},
            ],
            w: 200dp,
        )
        RadioGroup(
            key: "legacy_invalid_rg",
            label: "Legacy invalid",
            selected <=> legacy_choice,
            aria_invalid: true,
            items: [
                {{ id: 1u64, label: "Legacy Checked" }},
                {{ id: 2u64, label: "Legacy Unchecked" }},
                {{ id: 3u64, label: "Legacy Disabled", disabled: true }},
            ],
        )
        RadioGroupRoot(
            key: "compound_invalid_rg",
            label: "Compound invalid",
            selected <=> compound_choice,
            aria_invalid: true,
        ) {{
            RadioGroupItem(value: 1u64, label: "Compound Checked")
            RadioGroupItem(value: 2u64, label: "Compound Unchecked")
            RadioGroupItem(value: 3u64, label: "Compound Disabled", disabled: true)
        }}
        RadioGroupRoot(
            key: "compound_valid_rg",
            label: "Compound valid",
            selected <=> compound_valid_choice,
        ) {{
            RadioGroupItem(value: 1u64, label: "Valid Checked")
            RadioGroupItem(value: 2u64, label: "Valid Unchecked")
        }}
    }}
}}
"#
        );
        let mut ui =
            mount_registry_fixture("app", "Fixture", source, (420.0, 720.0), DataStore::new());
        if high_contrast {
            let mut env = fret_data::SurfaceEnvironment::new(ui.viewport(), 1.0, 1.0);
            env.high_contrast = true;
            ui.set_environment(env);
        }
        ui.pump(Duration::ZERO).unwrap();
        let palette = registry_palette("app", palette_name);
        let danger = palette("$status.danger");
        let disabled_border = palette("$text.disabled");
        let hover_bg = palette("$surface.hover");
        let pressed_bg = palette("$surface.pressed");

        let center_of = |ui: &FretTester, node| {
            let b = ui.tree.visual_bounds(node).unwrap();
            [b.x + b.width * 0.5, b.y + b.height * 0.5]
        };

        // 1. Legacy & Compound invalid RadioGroup items: checked/unchecked keep danger border
        //    through hover & press while painting their respective hover/pressed bg; disabled keeps disabled border.
        let checked_hover_bg = palette("$accent.selection-hover");
        let checked_pressed_bg = palette("$accent.selection-active");
        for (label, expected_border, interactive, is_checked) in [
            ("Legacy Checked", danger, true, true),
            ("Legacy Unchecked", danger, true, false),
            ("Legacy Disabled", disabled_border, false, false),
            ("Compound Checked", danger, true, true),
            ("Compound Unchecked", danger, true, false),
            ("Compound Disabled", disabled_border, false, false),
        ] {
            let [option] = Finder::Role(SemanticsRole::RadioButton)
                .and(Finder::Label(label))
                .find(&ui.snapshot())
                .try_into()
                .unwrap();
            let ind = ui.tree.find_by_key(option, "radio_indicator").unwrap();
            assert_eq!(
                ui.tree.style(ind).unwrap().border_color,
                expected_border,
                "{theme_name}/{label}: resting border"
            );
            if interactive {
                let p = center_of(&ui, option);
                ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, p));
                ui.pump(Duration::from_millis(150)).unwrap();
                assert!(
                    ui.tree.pseudo_state(option).contains(PseudoState::HOVERED),
                    "{theme_name}/{label}: expected option HOVERED"
                );
                let s_hov = ui.tree.style(ind).unwrap();
                assert_eq!(
                    s_hov.border_color, expected_border,
                    "{theme_name}/{label}: hover border"
                );
                assert_eq!(
                    s_hov.background,
                    if is_checked {
                        checked_hover_bg
                    } else {
                        hover_bg
                    },
                    "{theme_name}/{label}: hover bg"
                );
                ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, p));
                ui.pump(Duration::ZERO).unwrap();
                let s_pr = ui.tree.style(ind).unwrap();
                assert_eq!(
                    s_pr.border_color, expected_border,
                    "{theme_name}/{label}: pressed border"
                );
                assert_eq!(
                    s_pr.background,
                    if is_checked {
                        checked_pressed_bg
                    } else {
                        pressed_bg
                    },
                    "{theme_name}/{label}: pressed bg"
                );
                ui.dispatch(
                    PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [-1.0, -1.0]),
                );
                ui.pump(Duration::from_millis(150)).unwrap();
            }
        }

        // 2. Valid checked Compound RadioGroupItem preserves checked border priority on hover/press & HC.
        let [valid_checked] = Finder::Role(SemanticsRole::RadioButton)
            .and(Finder::Label("Valid Checked"))
            .find(&ui.snapshot())
            .try_into()
            .unwrap();
        let ind = ui
            .tree
            .find_by_key(valid_checked, "radio_indicator")
            .unwrap();
        let p = center_of(&ui, valid_checked);
        ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, p));
        ui.pump(Duration::ZERO).unwrap();
        ui.pump(Duration::from_millis(150)).unwrap();
        assert_eq!(
            ui.tree.style(ind).unwrap().border_color,
            palette("$accent.selection-hover"),
            "{theme_name}: valid checked compound radio hover border"
        );
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, p));
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(
            ui.tree.style(ind).unwrap().border_color,
            palette("$accent.selection-active"),
            "{theme_name}: valid checked compound radio pressed border"
        );
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [-1.0, -1.0]));
        ui.pump(Duration::from_millis(150)).unwrap();

        // 3. Invalid Select: hover & press keep danger border while updating bg.
        let [select_trigger] = Finder::Role(SemanticsRole::ComboBox)
            .and(Finder::Label("Quality"))
            .find(&ui.snapshot())
            .try_into()
            .unwrap();
        assert_eq!(
            ui.tree.style(select_trigger).unwrap().border_color,
            danger,
            "{theme_name}: invalid Select resting border"
        );
        let pt = center_of(&ui, select_trigger);
        ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, pt));
        ui.pump(Duration::ZERO).unwrap();
        ui.pump(Duration::from_millis(150)).unwrap();
        let hov = ui.tree.style(select_trigger).unwrap();
        assert_eq!(
            hov.border_color, danger,
            "{theme_name}: invalid Select hover border"
        );
        assert_eq!(
            hov.background, hover_bg,
            "{theme_name}: invalid Select hover bg"
        );
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
        ui.pump(Duration::ZERO).unwrap();
        let pr = ui.tree.style(select_trigger).unwrap();
        assert_eq!(
            pr.border_color, danger,
            "{theme_name}: invalid Select pressed border"
        );
        assert_eq!(
            pr.background, pressed_bg,
            "{theme_name}: invalid Select pressed bg"
        );
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [-1.0, -1.0]));
        ui.pump(Duration::from_millis(150)).unwrap();
    }
}

#[test]
fn studio_bridge_and_legacy_custom_dark_themes_preserve_tab_active_contrast_and_polarity() {
    use crate::craft_harness::{color_contrast, composite_over};

    let luma = |c: fret_render::Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;

    // 1. Studio bridge themes (`studio_app_light`, `studio_app_dark`, `studio_app_slate_dark`):
    //    active pill must be brighter than tray AND maintain >= 4.5:1 text contrast.
    for bridge_theme in [
        "studio_app_light",
        "studio_app_dark",
        "studio_app_slate_dark",
    ] {
        let source = format!(
            r#"@fret(1)
import {{ AppTokens, SegmentedControl, Tabs }} from "@fret_ui/app"
import {{ {bridge_theme} }} from "@fret_ui/studio/themes"

export component Fixture() {{
    state tab: RowKey? = 1u64
    state seg: RowKey? = 1u64
    col(w: 100%, pad: 12dp, gap: 12dp, bg: $AppTokens.surface.base) @theme(apply: {bridge_theme}) {{
        frame(key: "tray_probe", size: 1dp, bg: $AppTokens.surface.tab_tray)
        Tabs(
            selected <=> tab,
            items: [
                {{ id: 1u64, label: "Overview", content: "Body" }},
                {{ id: 2u64, label: "Settings", content: "More" }},
            ],
        )
        SegmentedControl(
            selected <=> seg,
            items: [
                {{ id: 1u64, label: "Preview" }},
                {{ id: 2u64, label: "Inspect" }},
            ],
        )
    }}
}}
"#
        );
        let mut ui = mount_registry_fixture(
            "studio",
            "Fixture",
            source,
            (440.0, 260.0),
            DataStore::new(),
        );
        ui.pump(Duration::ZERO).unwrap();
        let tray_bg = ui.tree.style(keyed(&ui, "tray_probe")).unwrap().background;
        for (role, selected_label, unselected_label, pill_key) in [
            (SemanticsRole::Tab, "Overview", "Settings", "tab_selection"),
            (
                SemanticsRole::RadioButton,
                "Preview",
                "Inspect",
                "segment_selection",
            ),
        ] {
            let [node] = Finder::Role(role)
                .and(Finder::Label(selected_label))
                .find(&ui.snapshot())
                .try_into()
                .unwrap();
            let [unsel] = Finder::Role(role)
                .and(Finder::Label(unselected_label))
                .find(&ui.snapshot())
                .try_into()
                .unwrap();
            let pill = ui.tree.find_by_key(node, pill_key).unwrap();
            let sel_bg = composite_over(ui.tree.style(pill).unwrap().background, tray_bg);
            let fg = ui.tree.style(node).unwrap().text_color;
            let unsel_fg = ui.tree.style(unsel).unwrap().text_color;
            assert!(
                luma(sel_bg) > luma(tray_bg) + 0.008,
                "{bridge_theme}/{selected_label}: selected pill must be brighter than tray (sel={sel_bg:?}, tray={tray_bg:?})"
            );
            assert!(
                color_contrast(fg, sel_bg) >= 4.5,
                "{bridge_theme}/{selected_label}: selected text contrast {:.2}:1 < 4.5",
                color_contrast(fg, sel_bg)
            );
            assert!(
                color_contrast(unsel_fg, tray_bg) >= 4.5,
                "{bridge_theme}/{unselected_label}: unselected text contrast on tray {:.2}:1 < 4.5 (fg={unsel_fg:?}, tray={tray_bg:?})",
                color_contrast(unsel_fg, tray_bg)
            );
        }
    }

    // 2. Legacy custom dark theme that overrides ONLY surface.raised/elevated/text.primary
    //    (without overriding surface.tab_active): must inherit dark surface.raised, NEVER white!
    let legacy_source = r#"@fret(1)
import { AppTokens, SegmentedControl, Tabs } from "@fret_ui/app"

theme legacy_dark for AppTokens {
    surface {
        base = #101014
        raised = #26262E
        elevated = #1A1A20
    }
    text {
        primary = #F4F4F8
        secondary = #B8B8C4
    }
    border {
        default = #3A3A46
    }
}

export component Fixture() {
    state tab: RowKey? = 1u64
    state seg: RowKey? = 1u64
    col(w: 100%, pad: 12dp, gap: 12dp, bg: $AppTokens.surface.base) @theme(apply: legacy_dark) {
        frame(key: "raised_probe", size: 1dp, bg: $AppTokens.surface.raised)
        frame(key: "tray_probe", size: 1dp, bg: $AppTokens.surface.tab_tray)
        Tabs(
            selected <=> tab,
            items: [
                { id: 1u64, label: "Overview", content: "Body" },
                { id: 2u64, label: "Settings", content: "More" },
            ],
        )
        SegmentedControl(
            selected <=> seg,
            items: [
                { id: 1u64, label: "Preview" },
                { id: 2u64, label: "Inspect" },
            ],
        )
    }
}
"#
    .to_owned();
    let mut ui = mount_registry_fixture(
        "app",
        "Fixture",
        legacy_source,
        (440.0, 260.0),
        DataStore::new(),
    );
    ui.pump(Duration::ZERO).unwrap();
    let expected_raised = ui
        .tree
        .style(keyed(&ui, "raised_probe"))
        .unwrap()
        .background;
    let tray_bg = ui.tree.style(keyed(&ui, "tray_probe")).unwrap().background;
    for (role, label, pill_key) in [
        (SemanticsRole::Tab, "Overview", "tab_selection"),
        (SemanticsRole::RadioButton, "Preview", "segment_selection"),
    ] {
        let [node] = Finder::Role(role)
            .and(Finder::Label(label))
            .find(&ui.snapshot())
            .try_into()
            .unwrap();
        let pill = ui.tree.find_by_key(node, pill_key).unwrap();
        let sel_bg = ui.tree.style(pill).unwrap().background;
        let fg = ui.tree.style(node).unwrap().text_color;
        assert_eq!(
            sel_bg, expected_raised,
            "legacy custom dark theme/{label}: tab_active must inherit custom surface.raised, never hardcoded white"
        );
        assert!(luma(sel_bg) > luma(tray_bg));
        assert!(
            color_contrast(fg, sel_bg) >= 4.5,
            "legacy custom dark theme/{label}: text contrast {:.2}:1 < 4.5",
            color_contrast(fg, sel_bg)
        );
    }
}

#[test]
fn app_nested_axes_keep_high_contrast_selectors_and_palette() {
    use crate::craft_harness::{SceneBuilder, color_contrast};
    let source = r##"@fret(1)
import "@fret_ui/app"
export component Scene() {
    col(size: 100%) @theme(apply: high_contrast) {
        col @theme(apply: radius_soft) {
            frame(key: "radius", size: 6dp, bg: #000000) { when .high_contrast { bg: #FFFFFF } }
            col @theme(apply: accent_blue) {
                frame(key: "accent", size: 6dp, bg: #000000) { when .high_contrast { bg: #FFFFFF } }
                Button(label: "Continue")
            }
        }
        frame(key: "scheme", size: 6dp, bg: #000000) @theme(apply: light) { when .high_contrast { bg: #FFFFFF } }
    }
}"##;
    let ui = SceneBuilder::new(source, [280, 200]).mount();
    for name in ["radius", "accent"] {
        assert_eq!(
            ui.tree.style(keyed(&ui, name)).unwrap().background,
            fret_render::Color::WHITE
        );
    }
    assert_eq!(
        ui.tree.style(keyed(&ui, "scheme")).unwrap().background,
        fret_render::Color::BLACK
    );
    let button = keyed(&ui, "button");
    let style = ui.tree.style(button).unwrap();
    assert_eq!(style.corners.top_left, 16.);
    assert!(
        color_contrast(
            ui.tree.node_foreground(ui.tree.children(button)[0]),
            style.background
        ) >= 7.
    );
}
