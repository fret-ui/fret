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

import { light } from "@fret_ui/app/themes/light.fret"

import { DataGrid } from "@fret_ui/app/components/data_grid.fret"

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

import { Select, ChoiceItem } from "@fret_ui/app/components/select.fret"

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

import { AppTokens, dark } from "@fret_ui/app/core.fret"
import { Carousel } from "@fret_ui/app/components/carousel.fret"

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

import { AppTokens } from "@fret_ui/app/themes/light.fret"
import { Pagination } from "@fret_ui/app/components/pagination.fret"

extern readonly count: Int

extern readonly show_pages: Bool

export component Fixture() {
    state current: Int = 6
    col(w: 560px, h: 180px, bg: $AppTokens.surface.base) {
        Pagination(page <=> current, page_count: count, show_pages: show_pages)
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
    let previous = ui.tree.parent(previous).unwrap();
    let page_buttons = ui.tree.parent(page_one).unwrap();
    let next = ui.tree.parent(next).unwrap();
    assert_eq!(
        ui.tree.children(nav),
        &[previous, page_buttons, next, status]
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
    assert_eq!(ui.tree.children(nav), &[previous, status, next]);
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

import {{ dark }} from "@fret_ui/app/themes/dark.fret"
import {{ Select }} from "@fret_ui/app/components/select.fret"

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
